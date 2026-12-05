//! History mutations and blob references, committed with durable revisions.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageAttachment {
    pub index: usize,
    pub mime_type: String,
    pub name: String,
    pub bytes: usize,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub hash: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentInput {
    pub name: String,
    pub mime_type: String,
    pub data: String,
    pub width: Option<i64>,
    pub height: Option<i64>,
}

#[derive(Clone)]
pub struct NewAttachment {
    pub name: String,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub width: Option<i64>,
    pub height: Option<i64>,
}

pub fn decode_attachments(inputs: Vec<AttachmentInput>) -> Result<Vec<NewAttachment>> {
    anyhow::ensure!(inputs.len() <= 16, "At most 16 attachments are allowed");
    let mut total = 0;
    inputs
        .into_iter()
        .map(|input| {
            anyhow::ensure!(
                !input.name.trim().is_empty()
                    && input.name.len() <= 255
                    && !input.name.chars().any(char::is_control),
                "Invalid attachment name"
            );
            anyhow::ensure!(
                crate::connections::valid_mime_type(&input.mime_type),
                "Invalid attachment MIME type"
            );
            anyhow::ensure!(input.data.len() <= 22_369_624, "Attachment exceeds 16 MiB");
            let data = STANDARD
                .decode(input.data)
                .context("Invalid attachment base64")?;
            total += data.len();
            anyhow::ensure!(
                data.len() <= 16 * 1024 * 1024 && total <= 32 * 1024 * 1024,
                "Attachments exceed byte limit"
            );
            let dimensions = match (input.width, input.height) {
                (Some(w), Some(h))
                    if input.mime_type.starts_with("image/")
                        && (1..=100_000).contains(&w)
                        && (1..=100_000).contains(&h) =>
                {
                    (Some(w), Some(h))
                }
                (None, None) => (None, None),
                _ => anyhow::bail!("Invalid image dimensions"),
            };
            Ok(NewAttachment {
                name: input.name,
                mime_type: input.mime_type,
                data,
                width: dimensions.0,
                height: dimensions.1,
            })
        })
        .collect()
}

pub(super) fn insert_attachments(
    db: &Connection,
    blobs: &crate::store::blobs::BlobStore,
    message: &str,
    queued: bool,
    attachments: &[NewAttachment],
) -> Result<()> {
    anyhow::ensure!(attachments.len() <= 16, "Too many attachments");
    let mut total = 0;
    for (index, a) in attachments.iter().enumerate() {
        total += a.data.len();
        anyhow::ensure!(
            a.data.len() <= 16 * 1024 * 1024 && total <= 32 * 1024 * 1024,
            "Attachments exceed byte limit"
        );
        let hash = blobs.put_in(db, &a.data, &a.mime_type, now())?;
        let message_ref = if queued { None } else { Some(message) };
        let queued_ref = if queued { Some(message) } else { None };
        let index = index as i64;
        let byte_len = a.data.len() as i64;
        let insert_sql = concat!(
            "INSERT INTO message_attachments(",
            "message_id, queued_id, idx, name, mime_type, bytes, width, height, blob_hash",
            ") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        );
        db.execute(
            insert_sql,
            params![
                message_ref,
                queued_ref,
                index,
                a.name,
                a.mime_type,
                byte_len,
                a.width,
                a.height,
                hash
            ],
        )?;
    }
    if !queued {
        db.execute(
            "UPDATE messages SET attachment_count=?2 WHERE id=?1",
            params![message, attachments.len() as i64],
        )?;
    }
    Ok(())
}
pub(super) fn attachment_from_row(r: &Row, offset: usize) -> rusqlite::Result<MessageAttachment> {
    let index: i64 = r.get(offset)?;
    let bytes: i64 = r.get(offset + 3)?;
    Ok(MessageAttachment {
        index: index as usize,
        mime_type: r.get(offset + 1)?,
        name: r.get(offset + 2)?,
        bytes: bytes as usize,
        width: r.get(offset + 4)?,
        height: r.get(offset + 5)?,
        hash: r.get(offset + 6)?,
    })
}

pub(super) fn attachments(
    db: &Connection,
    id: &str,
    queued: bool,
) -> Result<Vec<MessageAttachment>> {
    let key = if queued { "queued_id" } else { "message_id" };
    let sql = format!(
        "SELECT idx, mime_type, name, bytes, width, height, blob_hash \
         FROM message_attachments \
         WHERE {key} = ?1 \
         ORDER BY idx"
    );
    let rows = db
        .prepare(&sql)?
        .query_map([id], |r| attachment_from_row(r, 0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
pub fn attachment(
    state: &AppState,
    id: &str,
    mid: &str,
    index: usize,
) -> Result<(String, Vec<u8>)> {
    let blobs = state.store.blobs.clone();
    store_read!(state, [id, mid], |db| {
        let sql = concat!(
            "SELECT a.mime_type, a.blob_hash ",
            "FROM message_attachments a ",
            "JOIN messages m ON m.id = a.message_id ",
            "WHERE m.conversation_id = ?1 AND m.id = ?2 AND a.idx = ?3",
        );
        let index = index as i64;
        let (mime, hash): (String, String) = db
            .query_row(sql, params![id, mid, index], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
            .ok_or(StoreError::NotFound)?;
        Ok((mime, std::fs::read(blobs.path(&hash)?)?))
    })
}
/// Maximum UTF-8 bytes read for a text-like attachment (100,000 Unicode chars
/// is at most 400,000 bytes; +4 lets us detect truncation without loading multi-MB files).
const MAX_TEXT_ATTACHMENT_READ_BYTES: u64 = 400_004;

fn read_bounded(path: &std::path::Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf)?;
    Ok(buf)
}

pub(super) fn context_parts(
    blobs: &crate::store::blobs::BlobStore,
    message: &StoredMessage,
    vision: bool,
    inline_images: InlineImages,
    image_ordinal: &mut usize,
    image_cut: usize,
) -> Result<Vec<ContentPart>> {
    let mut parts = vec![];
    for a in &message.attachments {
        // Repairing a missing cache copy here is intentional: older messages
        // and manually deleted copies acquire usable paths without DB writes.
        // Sizing calls skip filesystem stats while keeping the same note length.
        let path_note = match inline_images {
            InlineImages::Load => {
                blobs.materialized_path_note(&a.hash, &a.name, &a.mime_type, a.bytes as u64)
            }
            InlineImages::Placeholder => blobs.path_note(&a.hash, &a.name, &a.mime_type),
        };
        let inline_image = is_inline_image(&a.mime_type);
        let kind = if inline_image { "image" } else { "file" };
        let caption = format!(
            "[attached {kind}: {}, {}, {} bytes, id {}{}]",
            a.name, a.mime_type, a.bytes, a.hash, path_note
        );
        if inline_image && vision {
            let keep = *image_ordinal >= image_cut;
            *image_ordinal += 1;
            if !keep {
                parts.push(ContentPart::Text {
                    text: format!("{caption}; {OMITTED_IMAGE_NOTE}"),
                });
                continue;
            }
            match inline_images {
                InlineImages::Placeholder => {
                    parts.push(ContentPart::Text { text: caption });
                    parts.push(ContentPart::Image { url: String::new() });
                }
                InlineImages::Load => match blobs
                    .path(&a.hash)
                    .and_then(|path| Ok(std::fs::read(path)?))
                {
                    Ok(data) => {
                        parts.push(ContentPart::Text { text: caption });
                        parts.push(ContentPart::Image {
                            url: format!("data:{};base64,{}", a.mime_type, STANDARD.encode(data)),
                        });
                    }
                    Err(error) => {
                        tracing::warn!(%error, hash = %a.hash, "Could not read attachment blob");
                        parts.push(ContentPart::Text { text: caption });
                    }
                },
            }
            continue;
        }
        let text = is_text_like(&a.mime_type)
            .then(|| {
                blobs
                    .path(&a.hash)
                    .and_then(|path| Ok(read_bounded(&path, MAX_TEXT_ATTACHMENT_READ_BYTES)?))
                    .inspect_err(|error| {
                        tracing::warn!(%error, hash = %a.hash, "Could not read attachment blob");
                    })
                    .ok()
            })
            .flatten()
            .and_then(|bytes| {
                // If the bounded read cut inside a multi-byte UTF-8 sequence,
                // trim to the last valid UTF-8 boundary so we still inline cleanly.
                let valid = match std::str::from_utf8(&bytes) {
                    Ok(s) => Some(s),
                    Err(err) if err.error_len().is_none() => {
                        std::str::from_utf8(&bytes[..err.valid_up_to()]).ok()
                    }
                    Err(_) => None,
                };
                valid.map(|s| {
                    let mut chars = s.chars();
                    let mut excerpt: String = chars.by_ref().take(100_000).collect();
                    if chars.next().is_some() || (a.bytes as u64) > MAX_TEXT_ATTACHMENT_READ_BYTES {
                        excerpt.push_str("\n[attachment truncated after 100,000 characters]");
                    }
                    excerpt
                })
            });
        parts.push(ContentPart::Text {
            text: match text {
                Some(text) => format!("{caption}\n{text}"),
                None => format!("{}; contents not inlined", caption),
            },
        });
    }
    Ok(parts)
}
pub fn seen(state: &AppState, id: &str, through: Option<i64>) -> Result<Conversation> {
    store_write!(state, [id], |db| {
        let latest = next_seq(db, id)? - 1;
        let seq = through.unwrap_or(latest).clamp(0, latest);
        expect_one(
            db.execute(
                "UPDATE conversations SET last_seen_seq=MAX(last_seen_seq,?2) WHERE id=?1",
                params![id, seq],
            )?,
            "conversation",
        )?;
        touch(db, id)?;
        get_conversation(db, id)?.ok_or_else(|| StoreError::NotFound.into())
    })
}
pub fn search(
    state: &AppState,
    query: &str,
    limit: usize,
    after: Option<&ListCursor>,
) -> Result<Vec<Conversation>> {
    let (pinned, at, id) = after
        .map(|c| {
            let pinned = match &c.pinned_at {
                Some(ts) => chrono::DateTime::parse_from_rfc3339(ts)?.timestamp_millis(),
                None => 0,
            };
            Ok::<_, anyhow::Error>((
                pinned,
                chrono::DateTime::parse_from_rfc3339(&c.updated_at)?.timestamp_millis(),
                c.id.parse::<i64>()?,
            ))
        })
        .transpose()?
        .unwrap_or((i64::MAX, i64::MAX, i64::MAX));
    let terms = query
        .split_whitespace()
        .take(32)
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ");
    state.store.read_blocking(move |db| {
        let filter = if terms.is_empty() {
            String::new()
        } else {
            concat!(
                " AND c.id IN (",
                "SELECT rowid FROM conversations_fts WHERE conversations_fts MATCH ?5 ",
                "UNION ",
                "SELECT m.conversation_id FROM messages_fts ",
                "JOIN messages m ON m.id = messages_fts.rowid ",
                "WHERE messages_fts MATCH ?5",
                ")",
            )
            .to_string()
        };
        let sql = format!(
            "SELECT {CONVERSATION_COLUMNS} \
             FROM conversations c \
             LEFT JOIN provider_profiles p ON p.id = c.model_profile_id \
             LEFT JOIN routines r ON r.id = c.routine_id \
             WHERE c.kind = 'chat' AND (c.pinned_at, c.updated_at, c.id) < (?1, ?2, ?3){filter} \
             ORDER BY c.pinned_at DESC, c.updated_at DESC, c.id DESC LIMIT ?4"
        );
        let mut stmt = db.prepare(&sql)?;
        let page_size = limit.clamp(1, 200) as i64;
        let mut rows = if terms.is_empty() {
            stmt.query(params![pinned, at, id, page_size])?
        } else {
            stmt.query(params![pinned, at, id, page_size, terms])?
        };
        let mut result = vec![];
        while let Some(row) = rows.next()? {
            result.push(conversation_from_row(row)?);
        }
        if !terms.is_empty() {
            for c in &mut result {
                let title_sql = concat!(
                    "SELECT highlight(conversations_fts, 0, char(1), char(2)) ",
                    "FROM conversations_fts ",
                    "WHERE rowid = ?1 AND conversations_fts MATCH ?2",
                );
                c.title_highlight = db
                    .query_row(title_sql, params![c.id, terms], |r| r.get(0))
                    .optional()?;
                let excerpt_sql = concat!(
                    "SELECT snippet(messages_fts, 0, char(1), char(2), '…', 24) ",
                    "FROM messages_fts ",
                    "JOIN messages m ON m.id = messages_fts.rowid ",
                    "WHERE m.conversation_id = ?1 AND messages_fts MATCH ?2 ",
                    "ORDER BY m.seq DESC LIMIT 1",
                );
                c.match_excerpt = db
                    .query_row(excerpt_sql, params![c.id, terms], |r| r.get(0))
                    .optional()?;
            }
        }
        Ok(result)
    })
}
pub(super) fn editability(db: &Connection, id: &str, messages: &mut [StoredMessage]) -> Result<()> {
    // ACP agents keep their own history, so earlier turns cannot be rewritten.
    if crate::acp::store::is_acp_conversation_in(db, id)? {
        for m in messages {
            m.editable = false;
        }
        return Ok(());
    }
    // Any complete user message in the active epoch can be edited, even after actions that
    // changed files or data: editing rewrites the transcript, not what those actions did.
    let start: i64 = db.query_row(
        "SELECT active_epoch_start_seq FROM conversations WHERE id=?1",
        [id],
        |r| r.get(0),
    )?;
    for m in messages {
        m.editable =
            m.role == Role::User && m.status == "complete" && m.seq.is_some_and(|s| s >= start);
    }
    Ok(())
}
pub fn edit(
    state: &AppState,
    id: &str,
    mid: &str,
    text: &str,
    model: &ModelRef,
) -> Result<StoredMessage> {
    let boot_id = state.boot_id.to_string();
    let model = model.clone();
    store_write!(state, [id, mid, text], |db| {
        let c = get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
        if c.execution_status == ExecutionStatus::Running {
            return Err(StoreError::Busy.into());
        }
        let mut m = get_message(db, mid)?;
        let owned = db
            .prepare("SELECT 1 FROM messages WHERE id=?1 AND conversation_id=?2")?
            .exists(params![mid, id])?;
        if !owned {
            return Err(StoreError::NotFound.into());
        }
        editability(db, id, std::slice::from_mut(&mut m))?;
        if !m.editable {
            return Err(StoreError::EditBlocked.into());
        }
        db.execute(
            "DELETE FROM messages WHERE conversation_id=?1 AND seq>?2",
            params![id, m.seq],
        )?;
        // The rerun may use another model than the first attempt; the message and the chat
        // record the one it runs on.
        let profile = profile_id(db, &model)?;
        db.execute(
            "UPDATE messages SET text=?2,response_started_at=?3,model_profile_id=?4,model_id=?5 \
             WHERE id=?1",
            params![mid, text, now(), profile, model.model_id],
        )?;
        db.execute(
            "UPDATE message_payloads SET parts_json=?2 WHERE message_id=?1",
            params![mid, text_parts(text)?],
        )?;
        let update_sql = concat!(
            "UPDATE conversations ",
            "SET last_seq = ?2, ",
            "last_assistant_seq = COALESCE(",
            "(SELECT seq FROM messages ",
            "WHERE conversation_id = ?1 AND role = 'assistant' ",
            "ORDER BY seq DESC LIMIT 1), 0), ",
            "last_seen_seq = MIN(last_seen_seq, ?2), ",
            "exec_status = 'running', exec_error = NULL, boot_id=?4, ",
            "exec_started_at = ?3, updated_at = ?3, ",
            "model_profile_id = ?5, model_id = ?6 ",
            "WHERE id = ?1",
        );
        let seq = m.seq;
        let stamped = now();
        db.execute(
            update_sql,
            params![id, seq, stamped, boot_id, profile, model.model_id],
        )?;
        refresh_preview(db, id)?;
        touch(db, id)?;
        get_message(db, mid)
    })
}
pub fn branch(state: &AppState, id: &str, mid: &str) -> Result<Conversation> {
    store_write!(state, [id, mid], |db| {
        let c = get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
        if c.execution_status == ExecutionStatus::Running {
            return Err(StoreError::Busy.into());
        }
        let cut: i64 = db
            .query_row(
                "SELECT seq FROM messages WHERE id=?1 AND conversation_id=?2",
                params![mid, id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        // A branch copies the raw messages, so it takes the summaries above them too: the epoch
        // holding the cut message, and the ones before it. Without them the branch would hold the
        // whole conversation verbatim and have to summarize it again, which costs a second pass
        // over messages the parent already summarized and fails outright once that history is
        // larger than the model's window.
        let inherited_start: i64 = db
            .query_row(
                "SELECT COALESCE(MAX(start_seq),1) FROM epochs WHERE conversation_id=?1 AND start_seq<=?2",
                params![id, cut],
                |r| r.get(0),
            )?;
        let branch_sql = concat!(
            "INSERT INTO conversations(",
            "title, title_source, created_at, updated_at, prompt_id, ",
            "model_profile_id, model_id, parent_conversation_id, parent_seq, ",
            "last_seq, last_assistant_seq, last_seen_seq, active_epoch_start_seq",
            ") SELECT title, title_source, ?2, ?2, prompt_id, ",
            "model_profile_id, model_id, id, ?3, ?3, 0, ?3, ?4 ",
            "FROM conversations WHERE id = ?1",
        );
        let stamped = now();
        db.execute(branch_sql, params![id, stamped, cut, inherited_start])?;
        let branch = db.last_insert_rowid().to_string();
        // Copy inherited epochs, keeping the branch's active epoch open even if
        // the cut sits inside an older epoch that the parent later closed.
        let copied_epochs = db.execute(
            concat!(
                "INSERT INTO epochs(",
                "conversation_id, ordinal, start_seq, created_at, closed_at, summary, ",
                "summary_model_call_id",
                ") SELECT ?1, ordinal, start_seq, created_at, ",
                "CASE WHEN start_seq = ?3 THEN NULL ELSE closed_at END, summary, ",
                "summary_model_call_id ",
                "FROM epochs WHERE conversation_id=?2 AND start_seq<=?3 ORDER BY ordinal",
            ),
            params![branch, id, inherited_start],
        )?;
        if copied_epochs == 0 {
            db.execute(
                "INSERT INTO epochs(conversation_id,ordinal,start_seq,created_at) VALUES (?1,1,1,?2)",
                params![branch, stamped],
            )?;
        }
        let old_messages = db
            .prepare("SELECT id FROM messages WHERE conversation_id=?1 AND seq<=?2 ORDER BY seq")?
            .query_map(params![id, cut], |r| id_column(r, 0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for old in old_messages {
            let message_sql = concat!(
                "INSERT INTO messages(",
                "conversation_id, seq, role, source, visibility, created_at, ",
                "response_started_at, model_profile_id, model_id, model_call_id, text, ",
                "reasoning_ms, has_reasoning, attachment_count, tool_call_count",
                ") SELECT ?2, seq, role, source, visibility, created_at, ",
                "response_started_at, model_profile_id, model_id, model_call_id, text, ",
                "reasoning_ms, has_reasoning, attachment_count, tool_call_count ",
                "FROM messages WHERE id = ?1",
            );
            db.execute(message_sql, params![old, branch])?;
            let new = db.last_insert_rowid();
            let payload_sql = concat!(
                "INSERT INTO message_payloads ",
                "SELECT ?2, parts_json, native_options_json ",
                "FROM message_payloads WHERE message_id = ?1",
            );
            db.execute(payload_sql, params![old, new])?;
            let attachment_sql = concat!(
                "INSERT INTO message_attachments(",
                "message_id, idx, name, mime_type, bytes, width, height, blob_hash",
                ") SELECT ?2, idx, name, mime_type, bytes, width, height, blob_hash ",
                "FROM message_attachments WHERE message_id = ?1",
            );
            db.execute(attachment_sql, params![old, new])?;
            let calls = db
                .prepare("SELECT id,payload_id FROM calls WHERE message_id=?1 ORDER BY ordinal")?
                .query_map([&old], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (call, payload) in calls {
                let new_payload = crate::store::blobs::copy_payload(db, payload)?;
                let call_sql = concat!(
                    "INSERT INTO calls(",
                    "public_id, conversation_id, message_id, ordinal, provider_call_id, source, tool, plugin_id, action, ",
                    "label, mutative, status, error, started_at, detached_at, finished_at, ",
                    "duration_ms, command, cwd, metadata, attachment_count, payload_id, boot_id, foreground_text",
                    ") SELECT ?5, ?2, ?3, ordinal, provider_call_id, source, tool, plugin_id, action, ",
                    "label, mutative, CASE WHEN detached_at IS NOT NULL THEN 'completed' ELSE status END, ",
                    "error, started_at, detached_at, finished_at, ",
                    "duration_ms, command, cwd, metadata, attachment_count, ?4, boot_id, foreground_text ",
                    "FROM calls WHERE id = ?1",
                );
                db.execute(
                    call_sql,
                    params![
                        call,
                        branch,
                        new,
                        new_payload,
                        crate::connections::random_id()
                    ],
                )?;
            }
        }
        let assistant_sql = concat!(
            "UPDATE conversations ",
            "SET last_assistant_seq = COALESCE(",
            "(SELECT seq FROM messages ",
            "WHERE conversation_id = ?1 AND role = 'assistant' ",
            "ORDER BY seq DESC LIMIT 1), 0) ",
            "WHERE id = ?1",
        );
        db.execute(assistant_sql, [&branch])?;
        refresh_preview(db, &branch)?;
        touch(db, &branch)?;
        get_conversation(db, &branch)?.context("created branch")
    })
}
#[derive(Clone)]
pub struct PreparedCompaction {
    pub epoch_id: String,
    pub expected_seq: i64,
    pub cut_seq: i64,
    pub summary: String,
    pub model: ModelRef,
    pub model_call_id: i64,
}
pub(crate) fn finish_branch_compaction(
    state: &AppState,
    id: &str,
    prepared: &PreparedCompaction,
) -> Result<()> {
    let prepared = prepared.clone();
    store_write!(state, [id], |db| {
        commit_compaction(db, id, &prepared)?;
        db.execute("UPDATE conversations SET exec_status='idle',exec_error=NULL,exec_started_at=NULL WHERE id=?1",[id])?;
        touch(db, id)?;
        Ok(())
    })
}
pub(super) fn commit_compaction(db: &Connection, id: &str, p: &PreparedCompaction) -> Result<()> {
    anyhow::ensure!(
        active_epoch(db, id)? == p.epoch_id && next_seq(db, id)? - 1 == p.expected_seq,
        "Conversation changed while model switch was pending"
    );
    let ordinal: i64 = db.query_row(
        "SELECT ordinal FROM epochs WHERE id=?1",
        [&p.epoch_id],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE epochs SET closed_at=?2 WHERE id=?1",
        params![p.epoch_id, now()],
    )?;
    let epoch_sql = concat!(
        "INSERT INTO epochs(",
        "conversation_id, ordinal, start_seq, created_at, summary, summary_model_call_id",
        ") VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    );
    let next_ordinal = ordinal + 1;
    let next_start = p.cut_seq + 1;
    db.execute(
        epoch_sql,
        params![
            id,
            next_ordinal,
            next_start,
            now(),
            p.summary,
            p.model_call_id
        ],
    )?;
    db.execute(
        "UPDATE conversations SET active_epoch_start_seq=?2 WHERE id=?1",
        params![id, p.cut_seq + 1],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn branch_inherits_epochs_reopens_active_epoch_and_preserves_call_command() {
        let (_dir, state) = crate::state::test_state();
        let model = ModelRef {
            profile_id: "test-profile".into(),
            model_id: "test-model".into(),
        };
        // Seed a provider profile so conversation/message foreign keys succeed.
        state
            .store
            .write_blocking(|db| {
                let ts = now();
                db.execute(
                    "INSERT INTO provider_profiles(public_id,kind,display_name,base_url,created_at) \
                     VALUES ('test-profile','responses','Test','https://example.invalid',?1)",
                    [ts],
                )?;
                Ok(())
            })
            .unwrap();

        let FirstTurn::Started {
            conversation_id: conv_id,
            ..
        } = create_with_first_turn(
            &state,
            "first question",
            &model,
            &Value::Null,
            &[],
            None,
            "sys prompt",
        )
        .unwrap()
        else {
            panic!("expected new conversation");
        };
        let mc1 = record_model_call(
            &state,
            &conv_id,
            &model,
            "chat",
            "completed",
            None,
            None,
            now(),
        )
        .unwrap();
        let m2 = append_assistant(
            &state,
            &conv_id,
            &model,
            &[ContentPart::Text {
                text: "first answer".into(),
            }],
            None,
            &[NewToolCall {
                call_id: "tc1".into(),
                tool: "shell".into(),
                label: "Check files".into(),
                plugin_id: None,
                action: None,
                args: json!({ "command": "ls -la", "summary": "Check files", "cwd": "/tmp" }),
                mutative: true,
            }],
            mc1,
        )
        .unwrap();
        // Compact after m2 (cut_seq = 2 -> epoch 2 starts at seq 3).
        let mc_comp = record_model_call(
            &state,
            &conv_id,
            &model,
            "compaction",
            "completed",
            None,
            None,
            now(),
        )
        .unwrap();
        let epoch1_id = state
            .store
            .read_blocking({
                let cid = conv_id.clone();
                move |db| active_epoch(db, &cid)
            })
            .unwrap();
        finish_branch_compaction(
            &state,
            &conv_id,
            &PreparedCompaction {
                epoch_id: epoch1_id,
                expected_seq: 2,
                cut_seq: 2,
                summary: "Summary of turn 1".into(),
                model: model.clone(),
                model_call_id: mc_comp,
            },
        )
        .unwrap();
        let turn2 = begin_turn(
            &state,
            &conv_id,
            "second question",
            &model,
            &Value::Null,
            || Ok("sys prompt".into()),
        )
        .unwrap();
        let m3 = turn2.message;
        set_execution(&state, &conv_id, ExecutionStatus::Idle, None).unwrap();

        // 1. Branch in the active compacted epoch (at m3, seq 3).
        let branch_active = branch(&state, &conv_id, &m3.id).unwrap();
        assert_eq!(branch_active.active_epoch_start_seq, 3);
        let ctx = active_context(&state, &branch_active.id).unwrap();
        assert!(
            ctx.messages.iter().any(|m| m.role == Role::System
                && m.parts.iter().any(
                    |p| matches!(p, ContentPart::Text { text } if text == "Summary of turn 1")
                )),
            "branch in epoch 2 should inherit epoch 2 summary"
        );
        // Copied shell call preserves command and cwd.
        let copied_cmd: (Option<String>, Option<String>) = state
            .store
            .read_blocking({
                let bid = branch_active.id.clone();
                move |db| {
                    Ok(db.query_row(
                        "SELECT command, cwd FROM calls WHERE conversation_id = ?1",
                        [bid],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?)
                }
            })
            .unwrap();
        assert_eq!(copied_cmd.0.as_deref(), Some("ls -la"));
        assert_eq!(copied_cmd.1.as_deref(), Some("/tmp"));

        // 2. Branch inside the older closed epoch (at m2, seq 2) — its active epoch must have closed_at = NULL.
        let branch_older = branch(&state, &conv_id, &m2.id).unwrap();
        assert_eq!(branch_older.active_epoch_start_seq, 1);
        let older_closed: Option<i64> = state
            .store
            .read_blocking({
                let bid = branch_older.id.clone();
                move |db| {
                    Ok(db.query_row(
                        "SELECT closed_at FROM epochs WHERE conversation_id = ?1 AND start_seq = 1",
                        [bid],
                        |r| r.get(0),
                    )?)
                }
            })
            .unwrap();
        assert!(
            older_closed.is_none(),
            "branch's active epoch must not inherit parent's closed_at"
        );
    }
}
