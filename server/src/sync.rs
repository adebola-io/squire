//! The change feed: what a controller polls to keep its index of this
//! computer's conversations, threads, and routines current (plan 041, §2). It is
//! a shared route, so a paired controller reaches it through the tunnel.
use crate::{
    connections::{self, ThreadSummary},
    conversations::{self, Conversation},
    routines::{store as routines_store, types::RoutineRecord},
    state::AppState,
    store::changes,
    util::json_error,
};
use anyhow::Result;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{sync::broadcast, time::Instant};

/// Announced by every answer, so a feed and an index can recognise each other.
const PROTOCOL: u8 = 1;
/// The entity kinds a controller indexes. Every other kind in the log is for
/// this computer's own windows.
const SYNC_KINDS: [&str; 3] = ["conversation", "thread", "routine"];
const MAX_WAIT_SECONDS: i64 = 25;
/// The log is the only source of truth, so check it periodically even when
/// a write announces nothing. Announced changes still wake the feed immediately.
const POLL_INTERVAL: Duration = Duration::from_secs(5);
/// One burst of events is one reading, made just after the first of them.
const EVENT_DELAY: Duration = Duration::from_millis(200);
/// Events that can mean a summary changed. Reasoning deltas and the rest of a
/// run's stream are left to the poll.
const WAKE_TYPES: [&str; 13] = [
    "model.started",
    "model.finished",
    "execution.started",
    "execution.finished",
    "conversation.updated",
    "message.appended",
    "queue.updated",
    "tool.started",
    "tool.finished",
    "compaction.updated",
    "transcript.replaced",
    "activity",
    "routine.updated",
];

#[derive(Deserialize)]
pub struct ChangesQuery {
    /// The `nextSince` this client last applied. Absent asks only for an
    /// anchor: where the log is now.
    since: Option<i64>,
    /// Seconds to wait for a change when there is none yet.
    wait: Option<i64>,
}

/// The answer to a request without `since`: where to start following.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Anchor {
    protocol: u8,
    boot_id: String,
    latest: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Feed {
    protocol: u8,
    boot_id: String,
    latest: i64,
    next_since: i64,
    has_more: bool,
    changes: Vec<ChangeEntry>,
    conversations: HashMap<String, Conversation>,
    threads: HashMap<String, ThreadSummary>,
    routines: HashMap<String, RoutineRecord>,
}

/// One change, named by the id a controller stores. `deleted` is the entity's
/// state now, not the row's: an entity that is gone, or that the sidebar no
/// longer lists, is deleted whatever the row said.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangeEntry {
    seq: i64,
    kind: String,
    id: String,
    rev: i64,
    deleted: bool,
}

/// A page and the summaries it names, read together.
struct Reading {
    latest: i64,
    page: changes::Page,
    conversations: HashMap<String, Conversation>,
    threads: HashMap<String, ThreadSummary>,
    routines: HashMap<String, RoutineRecord>,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub async fn changes(State(state): State<AppState>, Query(query): Query<ChangesQuery>) -> Response {
    match answer(&state, &query).await {
        Ok(response) => response,
        Err(error) => feed_error(error),
    }
}

async fn answer(state: &AppState, query: &ChangesQuery) -> Result<Response> {
    let Some(since) = query.since else {
        let latest = state.store.read(changes::latest).await?;
        let anchor = Anchor {
            protocol: PROTOCOL,
            boot_id: state.boot_id.to_string(),
            latest,
        };
        return Ok(Json(anchor).into_response());
    };
    if since < 0 {
        return Ok(json_error(StatusCode::BAD_REQUEST, "invalid change cursor"));
    }

    let wait = Duration::from_secs(query.wait.unwrap_or(0).clamp(0, MAX_WAIT_SECONDS) as u64);
    // Subscribed before the first read, so a change made between that read and
    // the wait cannot pass unnoticed.
    let events = (!wait.is_zero()).then(|| state.desktop_events.subscribe());
    let mut reading = read(state, since).await?;
    if let Some(events) = events {
        // Anything past the cursor is worth answering at once, even when it is
        // a kind this feed does not carry: the cursor then moves past it.
        if reading.latest <= since {
            reading = wait_for_change(state, since, events, wait).await?;
        }
    }
    Ok(Json(feed(state, reading)).into_response())
}

/// One page with the summaries it names, all on one read transaction.
async fn read(state: &AppState, since: i64) -> Result<Reading> {
    state
        .store
        .read(move |db| {
            let tx = db.unchecked_transaction()?;
            let page = changes::since_kinds(&tx, since, &SYNC_KINDS)?;
            let latest = changes::latest(&tx)?;
            let (conversations, threads, routines) = summaries(&tx, &page.changes)?;
            tx.commit()?;
            Ok(Reading {
                latest,
                page,
                conversations,
                threads,
                routines,
            })
        })
        .await
}

/// The current summary of every entity the page names, read once each. The
/// latest change to an entity wins, because what is read is the entity itself
/// rather than any one change to it.
fn summaries(
    db: &rusqlite::Connection,
    page: &[changes::Change],
) -> Result<(
    HashMap<String, Conversation>,
    HashMap<String, ThreadSummary>,
    HashMap<String, RoutineRecord>,
)> {
    let mut entities: Vec<(&str, &str)> = Vec::new();
    for change in page {
        let Some(id) = change.public_id.as_deref() else {
            continue;
        };
        let entity = (change.entity_kind.as_str(), id);
        if !entities.contains(&entity) {
            entities.push(entity);
        }
    }
    let as_of = now();
    let mut conversations = HashMap::new();
    let mut threads = HashMap::new();
    let mut routines = HashMap::new();
    for (kind, id) in entities {
        match kind {
            // Only chats are listed, so any other kind counts as gone.
            "conversation" => {
                let listed = conversations::conversation_kind(db, id)?.as_deref() == Some("chat");
                if listed {
                    if let Some(conversation) = conversations::get_conversation(db, id)? {
                        conversations.insert(id.to_owned(), conversation);
                    }
                }
            }
            "thread" => {
                if let Some(thread) = connections::thread_summary_by_public_id(db, id, as_of)? {
                    threads.insert(id.to_owned(), thread);
                }
            }
            "routine" => {
                if let Ok(routine_id) = id.parse::<i64>() {
                    if let Some(routine) = routines_store::load_routine_in(db, routine_id, false)? {
                        routines.insert(id.to_owned(), routine);
                    }
                }
            }
            _ => {}
        }
    }
    Ok((conversations, threads, routines))
}

/// Waits for the log to pass `since`, polling periodically and shortly
/// after any event that can change a summary. At the deadline it reads once
/// more and answers, which may still be nothing. No database lock is held
/// between reads.
async fn wait_for_change(
    state: &AppState,
    since: i64,
    mut events: broadcast::Receiver<Arc<str>>,
    wait: Duration,
) -> Result<Reading> {
    let deadline = Instant::now() + wait;
    let mut next_poll = Instant::now() + POLL_INTERVAL.min(wait);
    let mut listening = true;
    loop {
        if state.shutdown.is_cancelled() {
            return read(state, since).await;
        }
        tokio::select! {
            _ = state.shutdown.cancelled() => return read(state, since).await,
            _ = tokio::time::sleep_until(next_poll.min(deadline)) => {}
            received = events.recv(), if listening => match received {
                // An event only makes the reading sooner; it is never the answer.
                Ok(event) => {
                    if !wakes_feed(&event) {
                        continue;
                    }
                    tokio::select! {
                        _ = state.shutdown.cancelled() => return read(state, since).await,
                        _ = tokio::time::sleep_until((Instant::now() + EVENT_DELAY).min(deadline)) => {}
                    }
                }
                // Changes may have been dropped, so read at once.
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    listening = false;
                    continue;
                }
            },
        }
        let reading = read(state, since).await?;
        if reading.latest > since {
            return Ok(reading);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(reading);
        }
        next_poll = now + POLL_INTERVAL;
    }
}

/// Only an event's `type` is read: every reasoning delta of a run passes
/// through here while a controller waits, and the rest of it is skipped
/// without being built.
#[derive(Deserialize)]
struct EventType<'a> {
    #[serde(rename = "type", borrow)]
    kind: &'a str,
}

fn wakes_feed(event: &str) -> bool {
    serde_json::from_str::<EventType>(event).is_ok_and(|event| WAKE_TYPES.contains(&event.kind))
}

/// Only top-level index events should be kept on the controller; nested
/// objects containing a `remote.*` type belong to the originating computer.
pub(crate) fn is_index_event(event: &str) -> bool {
    serde_json::from_str::<EventType>(event).is_ok_and(|event| event.kind.starts_with("remote."))
}

fn feed(state: &AppState, reading: Reading) -> Feed {
    let Reading {
        latest,
        page,
        conversations,
        threads,
        routines,
    } = reading;
    let entries = page
        .changes
        .iter()
        .map(|change| {
            let id = change
                .public_id
                .clone()
                .unwrap_or_else(|| change.entity_id.to_string());
            let (kind, present) = match change.entity_kind.as_str() {
                "conversation" => ("conversation".to_string(), conversations.contains_key(&id)),
                "thread" => ("thread".to_string(), threads.contains_key(&id)),
                "routine" => ("routine".to_string(), routines.contains_key(&id)),
                other => (other.to_string(), false),
            };
            ChangeEntry {
                seq: change.seq,
                kind,
                id,
                rev: change.rev,
                deleted: change.deleted || !present,
            }
        })
        .collect();
    // Rows of the other kinds sit between this feed's changes, so a page that
    // has caught up reports the head of the log, not its own last row. A
    // cursor that stopped on that row would be asked for again for ever.
    let next_since = if page.has_more {
        page.next_since
    } else {
        latest
    };
    Feed {
        protocol: PROTOCOL,
        boot_id: state.boot_id.to_string(),
        latest,
        next_since,
        has_more: page.has_more,
        changes: entries,
        conversations,
        threads,
        routines,
    }
}

fn feed_error(error: anyhow::Error) -> Response {
    match error.downcast_ref::<changes::ExpiredCursor>() {
        // The rows the cursor points at are gone, so the client must read the
        // lists in full instead.
        Some(expired) => (
            StatusCode::GONE,
            Json(json!({ "code": "cursor_expired", "latest": expired.latest })),
        )
            .into_response(),
        None => json_error(StatusCode::INTERNAL_SERVER_ERROR, format!("{error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use rusqlite::params;
    use tempfile::TempDir;

    #[test]
    fn summaries_include_routines_and_routine_conversations() {
        let dir = TempDir::new().unwrap();
        let store = Store::open(&crate::storage::StoragePaths::from_home(
            dir.path().to_path_buf(),
        ))
        .unwrap();

        let (routine_id, conv_id) = store
            .write_blocking(|tx| {
                let now = 1_700_000_000_000i64;
                tx.execute(
                    "INSERT INTO provider_profiles(public_id, kind, display_name, base_url, created_at) \
                     VALUES ('openai', 'openai', 'OpenAI', 'https://api.openai.com/v1', ?1)",
                    [now],
                )?;
                let profile_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO routines(name, instruction, conversation_mode, read_only, state, \
                                          model_profile_id, model_id, created_at, updated_at, rev) \
                     VALUES ('Daily brief', 'Summarize inbox', 'ongoing', 1, 'active', ?1, 'gpt-5', ?2, ?2, 1)",
                    params![profile_id, now],
                )?;
                let routine_id = tx.last_insert_rowid();
                changes::append(tx, "routine", routine_id, 1, false, now)?;

                tx.execute(
                    "INSERT INTO conversations(kind, title, exec_status, created_at, updated_at, rev, routine_id) \
                     VALUES ('chat', 'Daily brief', 'idle', ?1, ?1, 1, ?2)",
                    params![now, routine_id],
                )?;
                let conv_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO messages(conversation_id, seq, role, source, text, created_at) \
                     VALUES (?1, 1, 'user', 'trigger', '<squire_routine id=\"1\" name=\"Daily brief\" fired=\"manual\"/>', ?2)",
                    params![conv_id, now],
                )?;
                changes::append(tx, "conversation", conv_id, 1, false, now)?;
                Ok((routine_id, conv_id))
            })
            .unwrap();

        let (conversations, _threads, routines) = store
            .read_blocking(|db| {
                let page = changes::since_kinds(db, 0, &SYNC_KINDS)?;
                summaries(db, &page.changes)
            })
            .unwrap();

        let routine = routines
            .get(&routine_id.to_string())
            .expect("routine in sync feed");
        assert_eq!(routine.name, "Daily brief");
        assert!(routine.read_only);

        let conv = conversations
            .get(&conv_id.to_string())
            .expect("routine conversation in sync feed");
        assert_eq!(
            conv.routine_id.as_deref(),
            Some(routine_id.to_string().as_str())
        );
        assert_eq!(conv.routine_name.as_deref(), Some("Daily brief"));
        assert_eq!(
            conv.routine_mode,
            Some(crate::routines::types::ConversationMode::Ongoing)
        );
        assert!(!conv.routine_deleted);

        // Deleting the routine marks the conversation as routine_deleted and drops the routine.
        let since = store.read_blocking(changes::latest).unwrap();
        store
            .write_blocking(move |tx| {
                let now = 1_700_000_005_000i64;
                tx.execute(
                    "UPDATE conversations SET routine_id = NULL, routine_deleted = 1, \
                                            rev = rev + 1, updated_at = ?2 WHERE id = ?1",
                    params![conv_id, now],
                )?;
                tx.execute("DELETE FROM routines WHERE id = ?1", [routine_id])?;
                changes::append(tx, "conversation", conv_id, 2, false, now)?;
                changes::append(tx, "routine", routine_id, 2, true, now)?;
                Ok(())
            })
            .unwrap();

        let (conversations, _threads, routines) = store
            .read_blocking(move |db| {
                let page = changes::since_kinds(db, since, &SYNC_KINDS)?;
                summaries(db, &page.changes)
            })
            .unwrap();
        assert!(!routines.contains_key(&routine_id.to_string()));
        let conv = conversations.get(&conv_id.to_string()).unwrap();
        assert!(conv.routine_id.is_none());
        assert!(conv.routine_deleted);
    }
}
