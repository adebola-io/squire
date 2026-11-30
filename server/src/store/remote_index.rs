//! The controller's index of every paired computer (plan 041, section 3): one
//! row per conversation, thread, and routine, so one window reads every
//! computer's sidebar, connections, and routines lists at local speed. The SQL
//! lives here; which computer is read when is decided by
//! [`crate::remote::index`].
//!
//! A row's `summary` is the computer's own JSON, kept as it arrived. The
//! ordering columns are parsed from it once, at the write, so a page is a
//! plain index read.
use crate::routines::types::RoutineTab;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

/// A computer whose answers carry the change feed.
pub const CHANGES: &str = "changes";
/// A computer from before the feed: its lists are read in full instead.
pub const LIST: &str = "list";

/// What the index knows about one paired computer.
#[derive(Clone, Debug)]
pub struct Device {
    pub device_id: String,
    pub mode: String,
    pub cursor: Option<i64>,
    pub boot_id: Option<String>,
    pub online: bool,
    pub synced_at: Option<i64>,
    pub error: Option<String>,
}

/// One indexed conversation: the summary, and the columns it is ordered and
/// searched by.
#[derive(Clone, Debug)]
pub struct ConversationRow {
    pub device: String,
    pub id: i64,
    pub rev: i64,
    pub pinned_at: i64,
    pub updated_at: i64,
    pub title: String,
    pub preview: Option<String>,
    pub summary: String,
}

/// One indexed thread.
#[derive(Clone, Debug)]
pub struct ThreadRow {
    pub device: String,
    pub id: String,
    pub rev: i64,
    pub last_activity_at: i64,
    pub title: String,
    pub client: String,
    /// When the computer's own working estimate runs out, if it has one.
    pub working_until: Option<i64>,
    pub summary: String,
}

/// One indexed routine.
#[derive(Clone, Debug)]
pub struct RoutineRow {
    pub device: String,
    pub id: i64,
    pub rev: i64,
    pub state: String,
    pub name: String,
    pub summary: String,
    pub next_fire_at: Option<i64>,
    pub updated_at: i64,
}

/// A position in the conversation index, in exactly the order the index
/// reads: pinned rows first, then newest `updated_at`, then computer and id.
#[derive(Clone, Debug)]
pub struct Cursor {
    pub pinned_at: i64,
    pub updated_at: i64,
    pub device: String,
    pub id: i64,
}

impl Cursor {
    pub fn after(row: &ConversationRow) -> Self {
        Self {
            pinned_at: row.pinned_at,
            updated_at: row.updated_at,
            device: row.device.clone(),
            id: row.id,
        }
    }
}

const DEVICE_COLUMNS: &str = "device_id,mode,cursor,boot_id,online,synced_at,error";
const CONVERSATION_COLUMNS: &str =
    "device_id,conversation_id,rev,pinned_at,updated_at,title,preview,summary";
const CONVERSATION_ORDER: &str =
    "ORDER BY pinned_at DESC, updated_at DESC, device_id DESC, conversation_id DESC";
const THREAD_COLUMNS: &str =
    "device_id,thread_id,rev,last_activity_at,title,client,working_until,summary";
const THREAD_ORDER: &str = "ORDER BY last_activity_at DESC, device_id DESC, thread_id DESC";
const ROUTINE_COLUMNS: &str = "device_id,routine_id,rev,state,name,summary,next_fire_at,updated_at";
const ROUTINE_ORDER: &str = "ORDER BY updated_at DESC, device_id DESC, routine_id DESC";

pub fn devices(db: &Connection) -> Result<Vec<Device>> {
    let sql = format!("SELECT {DEVICE_COLUMNS} FROM remote_index_devices ORDER BY device_id");
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([], device_from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

pub fn device(db: &Connection, device: &str) -> Result<Option<Device>> {
    let sql = format!("SELECT {DEVICE_COLUMNS} FROM remote_index_devices WHERE device_id=?1");
    Ok(db.query_row(&sql, [device], device_from_row).optional()?)
}

fn device_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Device> {
    Ok(Device {
        device_id: row.get(0)?,
        mode: row.get(1)?,
        cursor: row.get(2)?,
        boot_id: row.get(3)?,
        online: row.get::<_, i64>(4)? != 0,
        synced_at: row.get(5)?,
        error: row.get(6)?,
    })
}

/// Records a successful sync: the mode this computer answers in, where its
/// change feed stands, and which boot that cursor belongs to.
pub fn save_device(
    db: &Connection,
    device: &str,
    mode: &str,
    cursor: Option<i64>,
    boot_id: Option<&str>,
    synced_at: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO remote_index_devices(device_id,mode,cursor,boot_id,online,synced_at,error) \
         VALUES(?1,?2,?3,?4,1,?5,NULL) \
         ON CONFLICT(device_id) DO UPDATE SET mode=excluded.mode, cursor=excluded.cursor, \
         boot_id=excluded.boot_id, online=1, synced_at=excluded.synced_at, error=NULL",
        params![device, mode, cursor, boot_id, synced_at],
    )?;
    Ok(())
}

/// Moves the change cursor forward after a page was applied. Answers whether
/// this computer was previously unreachable, which is worth an event.
pub fn advance(db: &Connection, device: &str, cursor: i64, synced_at: i64) -> Result<bool> {
    db.execute(
        "UPDATE remote_index_devices SET cursor=?2, synced_at=?3 WHERE device_id=?1",
        params![device, cursor, synced_at],
    )?;
    mark_online(db, device)
}

/// Marks a computer reachable, and answers whether anything changed: a
/// device list is only worth an event on a transition.
pub fn mark_online(db: &Connection, device: &str) -> Result<bool> {
    let changed = db.execute(
        "UPDATE remote_index_devices SET online=1, error=NULL \
         WHERE device_id=?1 AND (online=0 OR error IS NOT NULL)",
        [device],
    )?;
    Ok(changed > 0)
}

/// Marks a computer unreachable, keeping the sentence the person sees. The
/// mode it last answered in is left alone, so a corridor of failures does not
/// cost a full resync when it comes back.
pub fn mark_offline(db: &Connection, device: &str, error: &str) -> Result<bool> {
    let changed = db.execute(
        "INSERT INTO remote_index_devices(device_id,mode,cursor,boot_id,online,synced_at,error) \
         SELECT ?1,'changes',NULL,NULL,0,NULL,?2 \
         WHERE EXISTS (SELECT 1 FROM paired_targets WHERE device_id=?1) \
         ON CONFLICT(device_id) DO UPDATE SET online=0, error=excluded.error \
         WHERE online=1 OR error IS NOT excluded.error",
        params![device, error],
    )?;
    Ok(changed > 0)
}

/// Drops every row of a computer that is no longer paired.
pub fn forget(db: &Connection, device: &str) -> Result<()> {
    clear(db, device)?;
    db.execute(
        "DELETE FROM remote_index_devices WHERE device_id=?1",
        [device],
    )?;
    Ok(())
}

/// Replaces a computer's rows with a full reading of its lists.
pub fn replace(
    db: &Connection,
    device: &str,
    conversations: &[ConversationRow],
    threads: &[ThreadRow],
    routines: &[RoutineRow],
) -> Result<()> {
    clear(db, device)?;
    upsert_conversations(db, conversations)?;
    upsert_threads(db, threads)?;
    upsert_routines(db, routines)?;
    Ok(())
}

fn clear(db: &Connection, device: &str) -> Result<()> {
    db.execute(
        "DELETE FROM remote_conversations WHERE device_id=?1",
        [device],
    )?;
    db.execute("DELETE FROM remote_threads WHERE device_id=?1", [device])?;
    db.execute("DELETE FROM remote_routines WHERE device_id=?1", [device])?;
    Ok(())
}

pub fn upsert_conversations(db: &Connection, rows: &[ConversationRow]) -> Result<()> {
    let mut statement = db.prepare_cached(
        "INSERT INTO remote_conversations(device_id,conversation_id,rev,pinned_at,updated_at,title,preview,summary) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8) \
         ON CONFLICT(device_id,conversation_id) DO UPDATE SET rev=excluded.rev, \
         pinned_at=excluded.pinned_at, updated_at=excluded.updated_at, title=excluded.title, \
         preview=excluded.preview, summary=excluded.summary",
    )?;
    for row in rows {
        statement.execute(params![
            row.device,
            row.id,
            row.rev,
            row.pinned_at,
            row.updated_at,
            row.title,
            row.preview,
            row.summary
        ])?;
    }
    Ok(())
}

pub fn upsert_threads(db: &Connection, rows: &[ThreadRow]) -> Result<()> {
    let mut statement = db.prepare_cached(
        "INSERT INTO remote_threads(device_id,thread_id,rev,last_activity_at,title,client,working_until,summary) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8) \
         ON CONFLICT(device_id,thread_id) DO UPDATE SET rev=excluded.rev, \
         last_activity_at=excluded.last_activity_at, title=excluded.title, \
         client=excluded.client, working_until=excluded.working_until, \
         summary=excluded.summary",
    )?;
    for row in rows {
        statement.execute(params![
            row.device,
            row.id,
            row.rev,
            row.last_activity_at,
            row.title,
            row.client,
            row.working_until,
            row.summary
        ])?;
    }
    Ok(())
}

pub fn upsert_routines(db: &Connection, rows: &[RoutineRow]) -> Result<()> {
    let mut statement = db.prepare_cached(
        "INSERT INTO remote_routines(device_id,routine_id,rev,state,name,summary,next_fire_at,updated_at) \
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8) \
         ON CONFLICT(device_id,routine_id) DO UPDATE SET rev=excluded.rev, \
         state=excluded.state, name=excluded.name, summary=excluded.summary, \
         next_fire_at=excluded.next_fire_at, updated_at=excluded.updated_at",
    )?;
    for row in rows {
        statement.execute(params![
            row.device,
            row.id,
            row.rev,
            row.state,
            row.name,
            row.summary,
            row.next_fire_at,
            row.updated_at
        ])?;
    }
    Ok(())
}

pub fn delete_conversation(db: &Connection, device: &str, id: i64) -> Result<()> {
    db.execute(
        "DELETE FROM remote_conversations WHERE device_id=?1 AND conversation_id=?2",
        params![device, id],
    )?;
    Ok(())
}

pub fn delete_thread(db: &Connection, device: &str, id: &str) -> Result<()> {
    db.execute(
        "DELETE FROM remote_threads WHERE device_id=?1 AND thread_id=?2",
        params![device, id],
    )?;
    Ok(())
}

pub fn delete_routine(db: &Connection, device: &str, id: i64) -> Result<()> {
    db.execute(
        "DELETE FROM remote_routines WHERE device_id=?1 AND routine_id=?2",
        params![device, id],
    )?;
    Ok(())
}

fn rev_map<K: rusqlite::types::FromSql + Eq + std::hash::Hash>(
    db: &Connection,
    table: &str,
    col: &str,
    device: &str,
    ids: impl ExactSizeIterator<Item = rusqlite::types::Value>,
) -> Result<HashMap<K, i64>> {
    if ids.len() == 0 {
        return Ok(HashMap::new());
    }
    let placeholders = (2..2 + ids.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let sql =
        format!("SELECT {col},rev FROM {table} WHERE device_id=?1 AND {col} IN ({placeholders})");
    let mut values = vec![rusqlite::types::Value::Text(device.to_owned())];
    values.extend(ids);
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map(rusqlite::params_from_iter(values), |row| {
        Ok((row.get::<_, K>(0)?, row.get::<_, i64>(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

/// The revisions the index already holds for these conversations, so a pass
/// over a computer's newest page only writes what moved.
pub fn conversation_revs(db: &Connection, device: &str, ids: &[i64]) -> Result<HashMap<i64, i64>> {
    rev_map(
        db,
        "remote_conversations",
        "conversation_id",
        device,
        ids.iter().map(|id| rusqlite::types::Value::Integer(*id)),
    )
}

/// A computer's conversations updated after `floor` (all of them without
/// one), with their revisions: what its newest page must list if they still
/// exist.
pub fn conversations_since(
    db: &Connection,
    device: &str,
    floor: Option<i64>,
) -> Result<HashMap<i64, i64>> {
    let mut statement = db.prepare(
        "SELECT conversation_id,rev FROM remote_conversations \
         WHERE device_id=?1 AND (?2 IS NULL OR (pinned_at=0 AND updated_at>?2))",
    )?;
    let rows = statement.query_map(params![device, floor], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

/// The same for threads, by last activity.
pub fn threads_since(
    db: &Connection,
    device: &str,
    floor: Option<i64>,
) -> Result<HashMap<String, i64>> {
    let mut statement = db.prepare(
        "SELECT thread_id,rev FROM remote_threads \
         WHERE device_id=?1 AND (?2 IS NULL OR last_activity_at>?2)",
    )?;
    let rows = statement.query_map(params![device, floor], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

/// The same for threads.
pub fn thread_revs(db: &Connection, device: &str, ids: &[String]) -> Result<HashMap<String, i64>> {
    rev_map(
        db,
        "remote_threads",
        "thread_id",
        device,
        ids.iter()
            .map(|id| rusqlite::types::Value::Text(id.clone())),
    )
}

/// The revisions the index already holds for these routines.
pub fn routine_revs(db: &Connection, device: &str, ids: &[i64]) -> Result<HashMap<i64, i64>> {
    rev_map(
        db,
        "remote_routines",
        "routine_id",
        device,
        ids.iter().map(|id| rusqlite::types::Value::Integer(*id)),
    )
}

/// Every routine currently indexed for `device`, with its revision.
pub fn routines_for_device(db: &Connection, device: &str) -> Result<HashMap<i64, i64>> {
    let mut statement =
        db.prepare("SELECT routine_id,rev FROM remote_routines WHERE device_id=?1")?;
    let rows = statement.query_map([device], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
}

/// One page of every computer's conversations, newest first.
pub fn recent_conversations(
    db: &Connection,
    after: Option<&Cursor>,
    limit: i64,
) -> Result<Vec<ConversationRow>> {
    match after {
        Some(cursor) => {
            let sql = format!(
                "SELECT {CONVERSATION_COLUMNS} FROM remote_conversations \
                 WHERE (pinned_at,updated_at,device_id,conversation_id) < (?1,?2,?3,?4) \
                 {CONVERSATION_ORDER} LIMIT ?5"
            );
            let mut statement = db.prepare(&sql)?;
            let rows = statement.query_map(
                params![
                    cursor.pinned_at,
                    cursor.updated_at,
                    cursor.device,
                    cursor.id,
                    limit
                ],
                conversation_from_row,
            )?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
        None => {
            let sql = format!(
                "SELECT {CONVERSATION_COLUMNS} FROM remote_conversations \
                 {CONVERSATION_ORDER} LIMIT ?1"
            );
            let mut statement = db.prepare(&sql)?;
            let rows = statement.query_map([limit], conversation_from_row)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        }
    }
}

/// Search all paired computers in the controller's local index in one read.
/// The index is already continuously synchronized; searching it avoids waking
/// remote SSH tunnels for every keystroke in the chat palette.
pub fn search_conversations(
    db: &Connection,
    pattern: &str,
    limit: i64,
) -> Result<Vec<ConversationRow>> {
    let sql = format!(
        "SELECT {CONVERSATION_COLUMNS} FROM remote_conversations \
         WHERE (title LIKE ?1 ESCAPE '\\' OR preview LIKE ?1 ESCAPE '\\') \
         {CONVERSATION_ORDER} LIMIT ?2"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map(params![pattern, limit], conversation_from_row)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Every computer's threads, newest activity first, and how many match
/// `pattern` (blank matches all).
pub fn recent_threads(
    db: &Connection,
    pattern: Option<&str>,
    limit: i64,
) -> Result<(Vec<ThreadRow>, i64)> {
    let pattern = pattern.unwrap_or("%");
    let filter = "WHERE (title LIKE ?1 ESCAPE '\\' OR client LIKE ?1 ESCAPE '\\')";
    let total = db.query_row(
        &format!("SELECT COUNT(*) FROM remote_threads {filter}"),
        [pattern],
        |row| row.get(0),
    )?;
    let sql =
        format!("SELECT {THREAD_COLUMNS} FROM remote_threads {filter} {THREAD_ORDER} LIMIT ?2");
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map(params![pattern, limit], thread_from_row)?;
    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
}

/// Every computer's routines for `tab`, newest updated first, and how many match
/// `pattern` (blank matches all).
pub fn list_routines(
    db: &Connection,
    tab: RoutineTab,
    pattern: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<RoutineRow>, i64)> {
    let states = match tab {
        RoutineTab::Active => "('active', 'paused')",
        RoutineTab::Archived => "('archived')",
    };
    let pat = pattern.map(|p| p.to_lowercase());
    let filter = match pat.as_deref() {
        Some(_) => format!(
            "WHERE state IN {states} AND (LOWER(name) LIKE ?1 ESCAPE '\\' \
             OR LOWER(COALESCE(json_extract(summary, '$.instruction'), '')) LIKE ?1 ESCAPE '\\')"
        ),
        None => format!("WHERE state IN {states}"),
    };
    let total: i64 = match pat.as_deref() {
        Some(p) => db.query_row(
            &format!("SELECT COUNT(*) FROM remote_routines {filter}"),
            [p],
            |row| row.get(0),
        )?,
        None => db.query_row(
            &format!("SELECT COUNT(*) FROM remote_routines {filter}"),
            [],
            |row| row.get(0),
        )?,
    };
    let rows = match pat.as_deref() {
        Some(p) => {
            let sql = format!(
                "SELECT {ROUTINE_COLUMNS} FROM remote_routines {filter} {ROUTINE_ORDER} LIMIT ?2 OFFSET ?3"
            );
            let mut statement = db.prepare(&sql)?;
            let mapped = statement.query_map(params![p, limit, offset], routine_from_row)?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        }
        None => {
            let sql = format!(
                "SELECT {ROUTINE_COLUMNS} FROM remote_routines {filter} {ROUTINE_ORDER} LIMIT ?1 OFFSET ?2"
            );
            let mut statement = db.prepare(&sql)?;
            let mapped = statement.query_map(params![limit, offset], routine_from_row)?;
            mapped.collect::<rusqlite::Result<Vec<_>>>()?
        }
    };
    Ok((rows, total))
}

fn conversation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ConversationRow> {
    Ok(ConversationRow {
        device: row.get(0)?,
        id: row.get(1)?,
        rev: row.get(2)?,
        pinned_at: row.get(3)?,
        updated_at: row.get(4)?,
        title: row.get(5)?,
        preview: row.get(6)?,
        summary: row.get(7)?,
    })
}

fn thread_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ThreadRow> {
    Ok(ThreadRow {
        device: row.get(0)?,
        id: row.get(1)?,
        rev: row.get(2)?,
        last_activity_at: row.get(3)?,
        title: row.get(4)?,
        client: row.get(5)?,
        working_until: row.get(6)?,
        summary: row.get(7)?,
    })
}

fn routine_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RoutineRow> {
    Ok(RoutineRow {
        device: row.get(0)?,
        id: row.get(1)?,
        rev: row.get(2)?,
        state: row.get(3)?,
        name: row.get(4)?,
        summary: row.get(5)?,
        next_fire_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use tempfile::TempDir;

    fn sample_routine(
        device: &str,
        id: i64,
        state: &str,
        name: &str,
        instruction: &str,
        updated_at: i64,
    ) -> RoutineRow {
        let summary = serde_json::json!({
            "id": id.to_string(),
            "name": name,
            "instruction": instruction,
            "state": state,
            "rev": 1,
        })
        .to_string();
        RoutineRow {
            device: device.to_owned(),
            id,
            rev: 1,
            state: state.to_owned(),
            name: name.to_owned(),
            summary,
            next_fire_at: Some(updated_at + 60_000),
            updated_at,
        }
    }

    #[test]
    fn remote_routines_upsert_list_search_delete_and_replace() {
        let dir = TempDir::new().unwrap();
        let store = Store::open(&crate::storage::StoragePaths::from_home(
            dir.path().to_path_buf(),
        ))
        .unwrap();
        store
            .write_blocking(|db| {
                let rows = vec![
                    sample_routine(
                        "dev-a",
                        1,
                        "active",
                        "PR reviews",
                        "Review pull requests",
                        300,
                    ),
                    sample_routine(
                        "dev-a",
                        2,
                        "paused",
                        "Inbox triage",
                        "Check urgent emails",
                        200,
                    ),
                    sample_routine(
                        "dev-b",
                        1,
                        "archived",
                        "Old deploy check",
                        "Verify release",
                        400,
                    ),
                ];
                upsert_routines(db, &rows)?;

                let (active, total_active) = list_routines(db, RoutineTab::Active, None, 50, 0)?;
                assert_eq!(total_active, 2);
                assert_eq!(active.len(), 2);
                assert_eq!(active[0].id, 1);
                assert_eq!(active[1].id, 2);

                let (archived, total_archived) =
                    list_routines(db, RoutineTab::Archived, None, 50, 0)?;
                assert_eq!(total_archived, 1);
                assert_eq!(archived[0].device, "dev-b");

                // Matches instruction text without matching JSON keys like "state" or "rev".
                let (matched, count) =
                    list_routines(db, RoutineTab::Active, Some("%urgent%"), 50, 0)?;
                assert_eq!(count, 1);
                assert_eq!(matched[0].name, "Inbox triage");

                let (no_json_key_match, count_zero) =
                    list_routines(db, RoutineTab::Active, Some("%rev%"), 50, 0)?;
                // Only "PR reviews" contains "rev", not "Inbox triage".
                assert_eq!(count_zero, 1);
                assert_eq!(no_json_key_match[0].name, "PR reviews");

                delete_routine(db, "dev-a", 2)?;
                let (after_del, total_after_del) =
                    list_routines(db, RoutineTab::Active, None, 50, 0)?;
                assert_eq!(total_after_del, 1);
                assert_eq!(after_del[0].id, 1);

                // Replace clears dev-a routines and keeps dev-b routines intact.
                replace(db, "dev-a", &[], &[], &[])?;
                assert!(routines_for_device(db, "dev-a")?.is_empty());
                assert_eq!(routines_for_device(db, "dev-b")?.len(), 1);
                Ok(())
            })
            .unwrap();
    }
}
