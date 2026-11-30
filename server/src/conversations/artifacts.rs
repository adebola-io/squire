//! Conversation-owned detached calls. A job is a call with detached_at set.
use super::*;
use crate::{connections, tools::ProducedResult};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationJob {
    pub id: String,
    pub action: String,
    pub label: String,
    pub plugin_id: Option<String>,
    pub state: String,
    pub started_at: String,
    pub finished_at: Option<String>,
}

/// Running detached calls, oldest first. No extra job row or payload exists.
pub fn list(db: &Connection, id: &str) -> Result<Vec<ConversationJob>> {
    let sql = concat!(
        "SELECT c.public_id, COALESCE(c.action,c.tool), c.label, c.plugin_id, ",
        "c.status, c.started_at, c.finished_at FROM calls c ",
        "WHERE c.conversation_id=?1 AND c.detached_at IS NOT NULL ",
        "AND c.status='running' AND c.boot_id=(SELECT value FROM meta WHERE key='current_boot') ",
        "ORDER BY c.started_at"
    );
    let rows = db
        .prepare(sql)?
        .query_map([id], |r| {
            Ok(ConversationJob {
                id: r.get(0)?,
                action: r.get(1)?,
                label: r.get(2)?,
                plugin_id: r.get(3)?,
                state: r.get(4)?,
                started_at: timestamp(r.get(5)?),
                finished_at: time_column(r, 6)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Detach an existing call without copying its payload. The eventual final
/// result is written to this same row; foreground_text preserves the status
/// message returned to the model when the action was promoted.
pub fn promote(state: &AppState, conversation: &str, id: &str) -> Result<()> {
    let boot_id = state.boot_id.to_string();
    store_write!(state, [conversation, id], |db| {
        let changed = db.execute(
            "UPDATE calls SET detached_at=?3, status='running', boot_id=?4 \
             WHERE public_id=?1 AND conversation_id=?2 AND detached_at IS NULL",
            params![id, conversation, now(), boot_id],
        )?;
        expect_one(changed, "call")?;
        touch(db, conversation)?;
        Ok(())
    })
}

pub fn finish(
    state: &AppState,
    conversation: &str,
    id: &str,
    produced: ProducedResult,
    cancelled: bool,
) -> Result<ProducedResult> {
    let prepared = connections::prepare_result(state, id, produced.result, &produced.attachments);
    crate::tools::recorder::clean_staging(&produced.attachments);
    let mut prepared = prepared?;
    let blobs = state.store.blobs.clone();
    store_write!(state, [conversation, id], |db| {
        let payload: i64 = db.query_row(
            "SELECT payload_id FROM calls \
             WHERE public_id=?1 AND conversation_id=?2 AND detached_at IS NOT NULL",
            params![id, conversation],
            |r| r.get(0),
        )?;
        connections::persist_result(db, &blobs, payload, &mut prepared)?;
        let error = connections::result_error(&prepared.result);
        let status = if cancelled {
            "cancelled"
        } else if error.is_some() {
            "error"
        } else {
            "completed"
        };
        db.execute(
            "UPDATE calls SET status=?3,error=?4,finished_at=?5, \
             duration_ms=MAX(0,?5-started_at),attachment_count=?6 \
             WHERE public_id=?1 AND conversation_id=?2",
            params![
                id,
                conversation,
                status,
                error,
                now(),
                prepared.attachments.len() as i64
            ],
        )?;
        touch(db, conversation)?;
        Ok(())
    })?;
    recorded(state, conversation, id)
}

pub fn recorded(state: &AppState, conversation: &str, id: &str) -> Result<ProducedResult> {
    let blobs = state.store.blobs.clone();
    store_read!(state, [conversation, id], |db| {
        let sql = concat!(
            "SELECT c.payload_id, p.result_json, c.status='running' AND ",
            "c.boot_id IS NOT (SELECT value FROM meta WHERE key='current_boot') ",
            "FROM calls c JOIN payloads p ON p.id=c.payload_id ",
            "WHERE c.public_id=?1 AND c.conversation_id=?2 AND c.detached_at IS NOT NULL"
        );
        let (payload, json, stale): (i64, Option<String>, bool) = db
            .query_row(sql, params![id, conversation], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or(StoreError::NotFound)?;
        let result = if stale {
            connections::error_result(OUTCOME_UNKNOWN)
        } else {
            serde_json::from_str(&json.context("Job has no recorded result")?)?
        };
        let hashes = db
            .prepare("SELECT blob_hash FROM result_attachments WHERE payload_id=?1 ORDER BY idx")?
            .query_map([payload], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let replay = hashes
            .into_iter()
            .map(|hash| {
                Ok(crate::tools::AttachmentSlot {
                    staging: None,
                    bytes: Some(std::fs::read(blobs.path(&hash)?)?),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(ProducedResult {
            result,
            attachments: replay,
        })
    })
}

/// The label a detached call shows, such as a shell command's summary.
pub fn label(state: &AppState, conversation: &str, id: &str) -> Result<String> {
    store_read!(state, [conversation, id], |db| {
        Ok(db
            .query_row(
                "SELECT label FROM calls WHERE public_id=?1 AND conversation_id=?2",
                params![id, conversation],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?)
    })
}

pub fn state(state: &AppState, conversation: &str, id: &str) -> Result<String> {
    store_read!(state, [conversation, id], |db| {
        Ok(db
            .query_row(
                concat!(
                    "SELECT CASE WHEN status='running' AND boot_id IS NOT ",
                    "(SELECT value FROM meta WHERE key='current_boot') ",
                    "THEN 'interrupted' ELSE status END ",
                    "FROM calls WHERE public_id=?1 AND conversation_id=?2 AND detached_at IS NOT NULL"
                ),
                params![id, conversation],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?)
    })
}
