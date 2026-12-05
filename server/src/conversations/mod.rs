//! Conversation domain operations on the unified local store.
use crate::{
    providers::types::{ContentPart, Message, ModelRef, Role, Usage},
    state::AppState,
    util::{
        escape_attribute, format_timestamp as timestamp, markup_attribute, now_ms as now,
        unescape_markup,
    },
};
use anyhow::{bail, Context, Result};
use rusqlite::{params, types::Type, Connection, OptionalExtension, Row};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
pub const PROMPT_VERSION: i64 = 3;
pub const OUTCOME_UNKNOWN: &str = "Outcome unknown: Squire stopped while this was running.";

macro_rules! store_read {
    ($state:ident, [$($arg:ident),*], |$db:ident| $body:block) => {{
        $(let $arg = $arg.to_string();)*
        $state.store.read_blocking(move |$db| { $(let $arg = $arg.as_str();)* $body })
    }};
}
macro_rules! store_write {
    ($state:ident, [$($arg:ident),*], |$db:ident| $body:block) => {{
        $(let $arg = $arg.to_string();)*
        $state.store.write_blocking(move |$db| { $(let $arg = $arg.as_str();)* $body })
    }};
}
pub(crate) mod artifacts;
pub mod events;
pub mod http;
pub mod remember;

/// Errors callers need to tell apart (mapped to HTTP statuses).
#[derive(Debug, PartialEq, Eq)]
pub enum StoreError {
    NotFound,
    /// The Conversation already has an active execution.
    Busy,
    EditBlocked,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound => write!(f, "conversation_not_found"),
            StoreError::Busy => write!(f, "conversation_busy"),
            StoreError::EditBlocked => write!(
                f,
                "This message cannot be edited because it was compacted into an earlier \
                 epoch. Branch from here instead."
            ),
        }
    }
}

impl std::error::Error for StoreError {}

/// A stored value this build does not understand.
#[derive(Debug)]
struct CorruptValue {
    column: &'static str,
    value: String,
}

impl std::fmt::Display for CorruptValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unrecognized stored {}: {:?}", self.column, self.value)
    }
}

impl std::error::Error for CorruptValue {}

fn corrupt(index: usize, column: &'static str, value: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        index,
        Type::Text,
        Box::new(CorruptValue {
            column,
            value: value.into(),
        }),
    )
}

crate::text_enum! {
    pub enum ConversationKind {
        Chat = "chat",
        TempBranch = "temp_branch",
    }
}

crate::text_enum! {
    pub enum ExecutionStatus {
        Idle = "idle",
        Running = "running",
        Stopped = "stopped",
        Error = "error",
        Interrupted = "interrupted",
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: String,
    pub kind: ConversationKind,
    pub rev: i64,
    pub active_epoch_start_seq: i64,
    pub last_seq: i64,
    pub title: String,
    pub title_source: String,
    pub created_at: String,
    pub updated_at: String,
    pub pinned_at: Option<String>,
    pub current_model: Option<ModelRef>,
    pub execution_status: ExecutionStatus,
    pub execution_started_at: Option<String>,
    pub execution_error: Option<String>,
    /// `error` after a failed context summary, which a retry redoes.
    #[serde(skip)]
    pub compaction_status: Option<String>,
    /// The latest sidebar-worthy Message's text on one line.
    pub preview: Option<String>,
    /// Search-only: the title with match markers, when the title matched.
    pub title_highlight: Option<String>,
    /// Search-only: the most recent matching message with match markers.
    pub match_excerpt: Option<String>,
    pub last_seen_seq: i64,
    pub unread: bool,
    pub branched_from_conversation: Option<String>,
    pub branched_from_message: Option<String>,
    /// For an ACP Conversation, whether it can take another turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_continuable: Option<bool>,
    /// Routine that owns this conversation, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_id: Option<String>,
    /// Live name of the owning routine, if it still exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_name: Option<String>,
    /// Conversation mode of the owning routine (`ongoing` or `separate`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_mode: Option<crate::routines::types::ConversationMode>,
    /// True when this conversation was created by a routine that was later deleted.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub routine_deleted: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredMessage {
    pub id: String,
    /// Client idempotency key for sent Messages; null for model output.
    pub client_message_id: Option<String>,
    pub epoch_id: Option<String>,
    pub seq: Option<i64>,
    pub role: Role,
    pub created_at: String,
    /// When work on this request began. Unlike created_at, resets on edits.
    pub response_started_at: Option<String>,
    pub model: Option<ModelRef>,
    /// Text and reasoning. Tool calls live in the shared `calls` table.
    pub parts: Vec<ContentPart>,
    pub usage: Option<Usage>,
    pub status: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallRecord>,
    pub attachments: Vec<remember::MessageAttachment>,
    pub editable: bool,
    pub has_reasoning: bool,
    /// A user Message sent while Squire worked that joined the run in
    /// progress instead of starting one: it belongs to that run's turn.
    pub joined_run: bool,
    /// A hidden message that opened a routine run (`source = 'trigger'`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub routine_wake: bool,
    /// Parsed header, instruction, and events from a routine opening message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routine_wake_info: Option<RoutineWakeInfo>,
    /// Background jobs whose results opened this turn: a hidden Squire
    /// message (`source = 'runtime'`) written when they finished.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub finished_jobs: Vec<FinishedJob>,
}

/// One event line displayed inside a routine run's opening bubble.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineWakeEvent {
    pub event_type: String,
    pub subject: Option<String>,
    pub occurred_at: String,
    /// The subject's title, when the plugin gave one.
    pub summary: Option<String>,
}

/// Structured display data parsed from a routine run's opening message (`source = 'trigger'`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineWakeInfo {
    pub routine_name: String,
    pub run_id: String,
    pub fired: String,
    pub instruction: String,
    pub read_only: bool,
    pub events: Vec<RoutineWakeEvent>,
}

/// A background job named by a job wake message.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishedJob {
    pub id: String,
    pub label: String,
    /// `completed` or `error`.
    pub status: String,
}

/// A finished background job and what its result tells the model.
#[derive(Clone, Debug)]
pub struct JobNotice {
    pub job: FinishedJob,
    pub result: String,
    pub attachments: usize,
    /// Routine run that started this job, if any; wakes reopen that run.
    pub run: Option<crate::routines::types::RunContext>,
}

crate::text_enum! {
    /// Lifecycle of one durable ToolCall.
    pub enum ToolCallStatus {
        Pending = "pending",
        Running = "running",
        Completed = "completed",
        Error = "error",
        Skipped = "skipped",
        Interrupted = "interrupted",
        Cancelled = "cancelled",
        Rejected = "rejected",
    }
}

/// The single durable record of one tool call, a child of the assistant
/// Message that requested it. Owns arguments, result, status and timing;
/// provider-facing tool-call and tool-result parts are synthesized from it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallRecord {
    pub id: String,
    pub message_id: String,
    pub call_id: String,
    pub tool: String,
    pub label: String,
    pub plugin_id: Option<String>,
    pub action: Option<String>,
    pub command: Option<String>,
    pub args: Value,
    pub result: Option<Value>,
    pub status: ToolCallStatus,
    pub mutative: bool,
    pub error: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
}

/// A tool call requested by a completed assistant response.
#[derive(Clone)]
pub struct NewToolCall {
    pub call_id: String,
    pub tool: String,
    pub label: String,
    pub plugin_id: Option<String>,
    pub action: Option<String>,
    pub args: Value,
    pub mutative: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub conversation: Conversation,
    pub messages: Vec<StoredMessage>,
    /// User Messages waiting to join model context, in queue order.
    pub queued: Vec<StoredMessage>,
    pub jobs: Vec<artifacts::ConversationJob>,
    pub next_before: Option<i64>,
    pub revision: i64,
}

/// What the model sees for the active Epoch.
#[derive(Clone)]
pub struct ActiveContext {
    pub last_seq: i64,
    pub system_prompt: String,
    pub messages: Vec<Message>,
    /// Metadata-derived base64 bytes of inline images kept in `messages`.
    inline_image_bytes: usize,
    /// Number of inline image slots kept in `messages`.
    inline_image_count: usize,
}

impl ActiveContext {
    fn needs_image_recut(&self, added_bytes: usize, added_count: usize) -> bool {
        self.inline_image_bytes.saturating_add(added_bytes) > INLINE_IMAGE_TRIGGER_BYTES
            && self.inline_image_count.saturating_add(added_count) > 1
    }
}

/// Sizing-only projection of an active epoch. Kept distinct from
/// [`ActiveContext`] because its image parts carry empty placeholder URLs and
/// must never be sent to a model provider.
pub(crate) struct ContextEstimate {
    pub system_prompt: String,
    pub messages: Vec<Message>,
}

/// Hysteresis bounds on inline image base64 bytes carried in an active epoch.
/// When accumulated inline images pass `INLINE_IMAGE_TRIGGER_BYTES`, the oldest
/// images are batch-omitted until kept bytes drop to `INLINE_IMAGE_TARGET_BYTES`.
/// Batch-dropping keeps the prefix — and provider prompt caches — stable across
/// turns between cuts while bounding request upload size on every model step.
const INLINE_IMAGE_TRIGGER_BYTES: usize = 6 * 1024 * 1024;
const INLINE_IMAGE_TARGET_BYTES: usize = 2 * 1024 * 1024;

pub(super) const OMITTED_IMAGE_NOTE: &str =
    "earlier image omitted from inline context to keep requests fast; do not describe its contents from memory — re-open it if needed";

fn base64_encoded_len(raw_bytes: usize) -> usize {
    base64::encoded_len(raw_bytes, true).unwrap_or(usize::MAX)
}

/// Chronological cut index: images at `0..cut` are omitted, `cut..` are kept.
/// Never drops the newest image so a single oversized attachment still reaches
/// the model.
fn hysteresis_image_cut(sizes: &[usize], trigger: usize, target: usize) -> usize {
    let mut cut = 0usize;
    let mut kept = 0usize;
    for (index, &size) in sizes.iter().enumerate() {
        kept = kept.saturating_add(size);
        if kept <= trigger {
            continue;
        }
        while kept > target && cut < index {
            kept = kept.saturating_sub(sizes[cut]);
            cut += 1;
        }
    }
    cut
}

/// User Messages that just joined the transcript, with the native options
/// to use from now on: those sent with the latest of them.
pub struct Consumed {
    pub messages: Vec<StoredMessage>,
    pub native_options: Value,
}

/// A started turn: earlier queued Messages (if any) then the new one.
pub struct Turn {
    pub earlier: Vec<StoredMessage>,
    pub message: StoredMessage,
}

pub(crate) fn is_inline_image(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
}

/// Whether an inline image has a complete container.
///
/// Tool results can contain truncated files. Providers reject those and fail
/// the whole request, and Squire replays history images every turn. Check the
/// container end marker before inlining so one bad image cannot poison a
/// Conversation.
pub(crate) fn valid_inline_image(mime: &str, data: &[u8]) -> bool {
    match mime {
        "image/png" => {
            const IEND: &[u8] = b"\0\0\0\0IEND\xaeB`\x82";
            data.starts_with(b"\x89PNG\r\n\x1a\n")
                && data.windows(IEND.len()).any(|chunk| chunk == IEND)
        }
        "image/jpeg" => {
            data.starts_with(&[0xFF, 0xD8])
                && data
                    .windows(2)
                    .any(|pair| pair[0] == 0xFF && pair[1] == 0xD9)
        }
        "image/gif" => {
            (data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"))
                && data
                    .iter()
                    .rposition(|byte| !matches!(byte, 0 | b'\n' | b'\r'))
                    .is_some_and(|index| data[index] == 0x3B)
        }
        "image/webp" => {
            data.len() >= 12
                && data.starts_with(b"RIFF")
                && &data[8..12] == b"WEBP"
                && (u32::from_le_bytes(data[4..8].try_into().expect("WebP size")) as usize)
                    .checked_add(8)
                    .is_some_and(|size| size <= data.len())
        }
        _ => false,
    }
}

pub(crate) fn is_text_like(mime: &str) -> bool {
    mime.starts_with("text/") || matches!(mime, "application/json" | "application/xml")
}
fn time_column(row: &Row, col: usize) -> rusqlite::Result<Option<String>> {
    Ok(row.get::<_, Option<i64>>(col)?.map(timestamp))
}
fn id_column(row: &Row, col: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, i64>(col)?.to_string())
}
fn model_column(row: &Row, profile: usize, model: usize) -> rusqlite::Result<Option<ModelRef>> {
    match (
        row.get::<_, Option<String>>(profile)?,
        row.get::<_, Option<String>>(model)?,
    ) {
        (Some(profile_id), Some(model_id)) => Ok(Some(ModelRef {
            profile_id,
            model_id,
        })),
        (None, None) => Ok(None),
        _ => Err(corrupt(profile, "model reference", "half-set")),
    }
}
fn profile_id(db: &Connection, model: &ModelRef) -> Result<i64> {
    Ok(db.query_row(
        "SELECT id FROM provider_profiles WHERE public_id=?1",
        [&model.profile_id],
        |r| r.get(0),
    )?)
}
pub(crate) fn plain_text(parts: &[ContentPart]) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            ContentPart::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
// Recognize complete HTML tags anywhere in assistant output, including after
// Markdown prose. Literal less-than signs and unfinished tags remain text.
fn html_tag_end(input: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    if bytes.starts_with(b"<!--") {
        return input.find("-->").map(|end| end + 3);
    }
    let mut index = 1;
    if bytes.get(index) == Some(&b'/') {
        index += 1;
    }
    if !bytes.get(index)?.is_ascii_alphabetic() {
        return None;
    }
    while bytes
        .get(index)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'-')
    {
        index += 1;
    }
    if !matches!(
        bytes.get(index)?,
        b'>' | b'/' | b' ' | b'\n' | b'\r' | b'\t'
    ) {
        return None;
    }
    let mut quote = None;
    for (offset, &byte) in bytes.iter().enumerate().skip(index) {
        if let Some(delimiter) = quote {
            if byte == delimiter {
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'>' {
            return Some(offset + 1);
        }
    }
    None
}

fn assistant_preview_text(text: &str) -> String {
    let mut visible = String::new();
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find('<') {
        let start = cursor + offset;
        visible.push_str(&text[cursor..start]);
        if let Some(length) = html_tag_end(&text[start..]) {
            visible.push(' ');
            cursor = start + length;
        } else {
            visible.push('<');
            cursor = start + 1;
        }
    }
    visible.push_str(&text[cursor..]);
    visible
}

fn preview(text: &str, role: &str) -> Option<String> {
    let visible = if role == "assistant" {
        assistant_preview_text(text)
    } else {
        text.to_owned()
    };
    let line = visible.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then(|| line.chars().take(100).collect())
}

fn text_parts(text: &str) -> Result<String> {
    Ok(serde_json::to_string(&vec![ContentPart::Text {
        text: text.into(),
    }])?)
}
fn options_json(options: &Value) -> Result<Option<String>> {
    Ok((!options.is_null())
        .then(|| serde_json::to_string(options))
        .transpose()?)
}
fn expect_one(changed: usize, what: &str) -> Result<()> {
    anyhow::ensure!(changed == 1, "Expected one {what}, updated {changed}");
    Ok(())
}
/// Called inside the transaction that changed the object.
pub(crate) fn touch(db: &rusqlite::Transaction<'_>, id: &str) -> Result<i64> {
    let rev = db.query_row(
        "UPDATE conversations SET rev=rev+1 WHERE id=?1 RETURNING rev",
        [id],
        |r| r.get(0),
    )?;
    crate::store::changes::append(db, "conversation", id.parse()?, rev, false, now())?;
    Ok(rev)
}
const CONVERSATION_COLUMNS: &str = concat!(
    "c.id, c.title, c.title_source, c.created_at, c.updated_at, ",
    "p.public_id, c.model_id, ",
    "CASE WHEN c.exec_status='running' AND c.boot_id IS NOT ",
    "(SELECT value FROM meta WHERE key='current_boot') ",
    "THEN 'interrupted' ELSE c.exec_status END, ",
    "c.exec_started_at, c.exec_error, ",
    "COALESCE((SELECT q.text FROM queued_messages q ",
    "WHERE q.conversation_id=c.id AND TRIM(q.text)!='' ",
    "ORDER BY q.position DESC LIMIT 1), ",
    "(SELECT m.text FROM messages m WHERE m.conversation_id=c.id ",
    "AND m.visibility='visible' AND TRIM(m.text)!='' ",
    "ORDER BY m.seq DESC LIMIT 1)), ",
    "c.last_seen_seq, c.unread, c.parent_conversation_id, ",
    "(SELECT pm.id FROM messages pm ",
    "WHERE pm.conversation_id = c.parent_conversation_id AND pm.seq = c.parent_seq), ",
    "c.rev, c.active_epoch_start_seq, c.last_seq, ",
    "CASE WHEN EXISTS (SELECT 1 FROM queued_messages q ",
    "WHERE q.conversation_id=c.id AND TRIM(q.text)!='') ",
    "THEN 'user' ELSE (SELECT m.role FROM messages m ",
    "WHERE m.conversation_id=c.id AND m.visibility='visible' ",
    "AND TRIM(m.text)!='' ORDER BY m.seq DESC LIMIT 1) END, ",
    "c.pinned_at, c.compaction_status, c.kind, ",
    "c.routine_id, r.name, r.conversation_mode, c.routine_deleted",
);
fn conversation_from_row(r: &Row) -> rusqlite::Result<Conversation> {
    let status: String = r.get(7)?;
    let kind_raw: String = r.get(21)?;
    let kind =
        ConversationKind::parse(&kind_raw).ok_or_else(|| corrupt(21, "kind", kind_raw.clone()))?;
    let pinned_at = match r.get::<_, i64>(19)? {
        0 => None,
        ms => Some(timestamp(ms)),
    };
    let routine_mode = match r.get::<_, Option<String>>(24)? {
        Some(raw) => Some(
            crate::routines::types::ConversationMode::parse(&raw)
                .ok_or_else(|| corrupt(24, "conversation_mode", raw))?,
        ),
        None => None,
    };
    Ok(Conversation {
        id: id_column(r, 0)?,
        kind,
        title: r.get(1)?,
        title_source: r.get(2)?,
        created_at: timestamp(r.get(3)?),
        updated_at: timestamp(r.get(4)?),
        pinned_at,
        current_model: model_column(r, 5, 6)?,
        execution_status: ExecutionStatus::parse(&status)
            .ok_or_else(|| corrupt(7, "exec_status", status.clone()))?,
        execution_started_at: time_column(r, 8)?,
        execution_error: r
            .get::<_, Option<String>>(9)?
            .or_else(|| (status == "interrupted").then(|| OUTCOME_UNKNOWN.into())),
        compaction_status: r.get(20)?,
        preview: match (
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<String>>(18)?,
        ) {
            (Some(text), Some(role)) => preview(&text, &role),
            _ => None,
        },
        last_seen_seq: r.get(11)?,
        unread: r.get(12)?,
        branched_from_conversation: r.get::<_, Option<i64>>(13)?.map(|n| n.to_string()),
        branched_from_message: r.get::<_, Option<i64>>(14)?.map(|n| n.to_string()),
        rev: r.get(15)?,
        active_epoch_start_seq: r.get(16)?,
        last_seq: r.get(17)?,
        title_highlight: None,
        match_excerpt: None,
        acp_continuable: None,
        routine_id: r.get::<_, Option<i64>>(22)?.map(|n| n.to_string()),
        routine_name: r.get(23)?,
        routine_mode,
        routine_deleted: r.get(25)?,
    })
}
pub(crate) fn get_conversation(db: &Connection, id: &str) -> Result<Option<Conversation>> {
    let sql = format!(
        "SELECT {CONVERSATION_COLUMNS} \
         FROM conversations c \
         LEFT JOIN provider_profiles p ON p.id = c.model_profile_id \
         LEFT JOIN routines r ON r.id = c.routine_id \
         WHERE c.id = ?1"
    );
    let row = db.query_row(&sql, [id], conversation_from_row).optional()?;
    Ok(row)
}
/// The `kind` column of a conversation that still exists. Only chats are
/// listed, so a caller that mirrors the sidebar has to tell them apart.
pub(crate) fn conversation_kind(db: &Connection, id: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT kind FROM conversations WHERE id=?1", [id], |r| {
            r.get(0)
        })
        .optional()?)
}
fn next_seq(db: &Connection, id: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT last_seq+1 FROM conversations WHERE id=?1",
        [id],
        |r| r.get(0),
    )?)
}
fn active_epoch(db: &Connection, id: &str) -> Result<String> {
    let sql = concat!(
        "SELECT e.id ",
        "FROM epochs e ",
        "JOIN conversations c ON c.id = e.conversation_id ",
        "AND c.active_epoch_start_seq = e.start_seq ",
        "WHERE c.id = ?1",
    );
    let epoch = db.query_row(sql, [id], |r| id_column(r, 0))?;
    Ok(epoch)
}
const MESSAGE_COLUMN_COUNT: usize = 17;
const MESSAGE_COLUMNS: &str = concat!(
    "m.id, ",
    "(SELECT e.id FROM epochs e ",
    "WHERE e.conversation_id = m.conversation_id AND e.start_seq <= m.seq ",
    "ORDER BY e.start_seq DESC LIMIT 1), ",
    "m.seq, m.role, m.created_at, p.public_id, m.model_id, m.text, ",
    "m.response_started_at, m.has_reasoning, ",
    "mc.input_tokens, mc.output_tokens, mc.cache_read_tokens, mc.cache_write_tokens, ",
    "m.joined_run, m.client_message_id, m.source",
);
fn message_from_row(r: &Row) -> rusqlite::Result<StoredMessage> {
    let role: String = r.get(3)?;
    let text: String = r.get(7)?;
    let source: String = r.get(16)?;
    let finished_jobs = if source == "runtime" {
        finished_jobs_in(&text)
    } else {
        vec![]
    };
    Ok(StoredMessage {
        id: id_column(r, 0)?,
        client_message_id: r.get(15)?,
        epoch_id: r.get::<_, Option<i64>>(1)?.map(|n| n.to_string()),
        seq: r.get(2)?,
        role: Role::parse(&role).ok_or_else(|| corrupt(3, "role", role))?,
        created_at: timestamp(r.get(4)?),
        response_started_at: time_column(r, 8)?,
        model: model_column(r, 5, 6)?,
        parts: if text.is_empty() {
            vec![]
        } else {
            vec![ContentPart::Text { text }]
        },
        usage: r
            .get::<_, Option<u64>>(10)?
            .map(|input| {
                Ok::<_, rusqlite::Error>(Usage {
                    input,
                    output: r.get::<_, Option<u64>>(11)?.unwrap_or(0),
                    cached_read: r.get::<_, Option<u64>>(12)?.unwrap_or(0),
                    cached_write: r.get::<_, Option<u64>>(13)?.unwrap_or(0),
                })
            })
            .transpose()?,
        status: "complete".into(),
        tool_calls: vec![],
        attachments: vec![],
        editable: false,
        has_reasoning: r.get(9)?,
        joined_run: r.get(14)?,
        routine_wake: source == "trigger",
        // Filled in by `hydrate_routine_wakes` where the UI reads messages.
        routine_wake_info: None,
        finished_jobs,
    })
}
const TOOL_CALL_COLUMN_COUNT: usize = 14;
const TOOL_CALL_COLUMNS: &str = concat!(
    "t.public_id, t.message_id, t.provider_call_id, t.tool, t.label, ",
    // A promoted call ended, for the model, when it received the promotion
    // notice. The job's own outcome is reported through the jobs list.
    "CASE WHEN t.detached_at IS NOT NULL AND t.foreground_text IS NOT NULL THEN 'completed' ",
    "WHEN t.status='running' AND t.boot_id IS NOT ",
    "(SELECT value FROM meta WHERE key='current_boot') THEN 'interrupted' ",
    "WHEN t.status='pending' AND t.boot_id IS NOT ",
    "(SELECT value FROM meta WHERE key='current_boot') THEN 'skipped' ",
    "ELSE t.status END, ",
    "t.mutative, ",
    "CASE WHEN t.detached_at IS NOT NULL AND t.foreground_text IS NOT NULL THEN NULL ",
    "ELSE t.error END, t.started_at, t.finished_at, t.duration_ms, t.plugin_id, t.action, t.command",
);
fn tool_call_from_row(r: &Row) -> rusqlite::Result<ToolCallRecord> {
    let status: String = r.get(5)?;
    Ok(ToolCallRecord {
        id: r.get(0)?,
        message_id: id_column(r, 1)?,
        call_id: r.get(2)?,
        tool: r.get(3)?,
        label: r.get(4)?,
        status: ToolCallStatus::parse(&status)
            .ok_or_else(|| corrupt(5, "tool status", status.clone()))?,
        mutative: r.get(6)?,
        error: r
            .get::<_, Option<String>>(7)?
            .or_else(|| match status.as_str() {
                "interrupted" => Some(OUTCOME_UNKNOWN.into()),
                "skipped" => Some("Not run: Squire stopped before this call started.".into()),
                _ => None,
            }),
        started_at: time_column(r, 8)?,
        finished_at: time_column(r, 9)?,
        duration_ms: r.get(10)?,
        plugin_id: r.get(11)?,
        action: r.get(12)?,
        command: r.get(13)?,
        args: Value::Null,
        result: None,
    })
}
/// Whether a call's result rides along even in a transcript without
/// payloads: a created routine's card in the chat needs the routine it made.
fn result_in_transcript(call: &ToolCallRecord) -> bool {
    call.tool == "create_routine" && call.status == ToolCallStatus::Completed
}
fn calls_for_message(db: &Connection, mid: &str, payload: bool) -> Result<Vec<ToolCallRecord>> {
    let mut calls = db
        .prepare(&format!(
            "SELECT {TOOL_CALL_COLUMNS} FROM calls t WHERE t.message_id=?1 ORDER BY t.ordinal"
        ))?
        .query_map([mid], tool_call_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for call in &mut calls {
        if payload || result_in_transcript(call) {
            hydrate_call(db, call)?;
        }
    }
    Ok(calls)
}
fn hydrate_call(db: &Connection, call: &mut ToolCallRecord) -> Result<()> {
    let sql = concat!(
        "SELECT p.args_json, p.result_json ",
        "FROM payloads p ",
        "JOIN calls t ON t.payload_id = p.id ",
        "WHERE t.public_id = ?1",
    );
    let (args, result): (String, Option<String>) =
        db.query_row(sql, [&call.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    call.args = serde_json::from_str(&args)?;
    call.result = result.map(|s| serde_json::from_str(&s)).transpose()?;
    Ok(())
}
fn get_message(db: &Connection, id: &str) -> Result<StoredMessage> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} \
         FROM messages m \
         LEFT JOIN provider_profiles p ON p.id = m.model_profile_id \
         LEFT JOIN model_calls mc ON mc.id = m.model_call_id \
         WHERE m.id = ?1"
    );
    let mut message = db.query_row(&sql, [id], message_from_row)?;
    message.attachments = remember::attachments(db, id, false)?;
    message.tool_calls = calls_for_message(db, id, false)?;
    hydrate_routine_wakes(std::slice::from_mut(&mut message));
    Ok(message)
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePage {
    pub messages: Vec<StoredMessage>,
    pub next_before: Option<i64>,
}
fn message_query_sql(extra_columns: &str, extra_joins: &str, where_clause: &str) -> String {
    format!(
        "SELECT {MESSAGE_COLUMNS}{extra_columns} \
         FROM messages m \
         LEFT JOIN provider_profiles p ON p.id = m.model_profile_id \
         LEFT JOIN model_calls mc ON mc.id = m.model_call_id \
         {extra_joins} \
         WHERE {where_clause}"
    )
}
fn message_page_sql(extra: &str) -> String {
    message_query_sql("", "", extra)
}

/// Turns per transcript page: the newest ones on open, then this many more
/// each time the reader asks for earlier messages. Enough that a chat opens
/// on a good stretch of recent context before "Show earlier messages".
const PAGE_TURNS: usize = 5;

/// Where the `turns`-th newest turn before `upper` begins: the first of the
/// user Messages that open it (a drained queue opens a turn with several).
/// `None` when there are no more turns than that, so the page reaches the
/// start of the transcript.
///
/// A page is whole turns, never a count of Messages: one agent run can be
/// dozens of assistant steps, and a Message count would cut a turn off from
/// the prompt it answers. A user Message that joined a run in progress is
/// part of that run's turn, not the start of another, so it never opens one.
fn turn_floor(
    db: &Connection,
    id: &str,
    upper: i64,
    turns: usize,
    shown: &str,
) -> Result<Option<i64>> {
    let mut stmt = db.prepare_cached(&format!(
        "SELECT seq, role, joined_run, source = 'trigger' FROM messages m \
         WHERE m.conversation_id = ?1 AND {shown} AND m.seq < ?2 \
         ORDER BY m.seq DESC"
    ))?;
    let mut rows = stmt.query(params![id, upper])?;
    let mut found = 0;
    // The earliest opener (user message or task wake) of the run being read, newest first.
    let mut opening: Option<i64> = None;
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        let role: String = row.get(1)?;
        let joined: bool = row.get(2)?;
        let routine_wake: bool = row.get(3)?;
        if (role == "user" && !joined) || routine_wake {
            opening = Some(seq);
            continue;
        }
        if role == "user" {
            // Inside the run it joined: read on to where that run began.
            continue;
        }
        // An older non-opener Message closes the run: `opening` starts a turn,
        // and there is more transcript before it.
        if let Some(start) = opening.take() {
            found += 1;
            if found == turns {
                return Ok(Some(start));
            }
        }
    }
    Ok(None)
}

fn page_in(db: &Connection, id: &str, before: Option<i64>, turns: usize) -> Result<MessagePage> {
    // Hidden wake messages (`source = 'trigger'` for routine runs and
    // `source = 'runtime'` for finished background jobs) anchor the turns they
    // open in every conversation.
    let shown = "(m.visibility = 'visible' OR m.source IN ('trigger', 'runtime'))";
    let sql = message_page_sql(&format!(
        "m.conversation_id = ?1 AND {shown} AND m.seq >= ?2 AND m.seq < ?3 ORDER BY m.seq"
    ));
    let upper = before.unwrap_or(i64::MAX);
    let floor = turn_floor(db, id, upper, turns, shown)?;
    let mut messages = db
        .prepare_cached(&sql)?
        .query_map(
            params![id, floor.unwrap_or(i64::MIN), upper],
            message_from_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    hydrate_routine_wakes(&mut messages);
    // A floor is only returned when older Messages exist before it.
    let next_before = floor;
    if !messages.is_empty() {
        let ids: Vec<i64> = messages
            .iter()
            .map(|m| m.id.parse())
            .collect::<std::result::Result<_, _>>()?;
        let placeholders = vec!["?"; ids.len()].join(",");
        let calls_sql = format!(
            "SELECT {TOOL_CALL_COLUMNS} \
             FROM calls t \
             WHERE t.message_id IN ({placeholders}) \
             ORDER BY t.message_id, t.ordinal"
        );
        let calls = db
            .prepare(&calls_sql)?
            .query_map(rusqlite::params_from_iter(&ids), tool_call_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let attachment_sql = format!(
            "SELECT message_id, idx, mime_type, name, bytes, width, height, blob_hash \
             FROM message_attachments \
             WHERE message_id IN ({placeholders}) \
             ORDER BY message_id, idx"
        );
        let attachments = db
            .prepare(&attachment_sql)?
            .query_map(rusqlite::params_from_iter(&ids), |r| {
                let mid: i64 = r.get(0)?;
                Ok((mid.to_string(), remember::attachment_from_row(r, 1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let positions: std::collections::HashMap<String, usize> = messages
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.clone(), i))
            .collect();
        for call in calls {
            if let Some(i) = positions.get(&call.message_id) {
                messages[*i].tool_calls.push(call);
            }
        }
        for (mid, a) in attachments {
            if let Some(i) = positions.get(&mid) {
                messages[*i].attachments.push(a);
            }
        }
    }
    remember::editability(db, id, &mut messages)?;
    Ok(MessagePage {
        messages,
        next_before,
    })
}
pub fn page(state: &AppState, id: &str, before: Option<i64>) -> Result<MessagePage> {
    store_read!(state, [id], |db| {
        let tx = db.unchecked_transaction()?;
        let page = page_in(&tx, id, before, PAGE_TURNS)?;
        tx.commit()?;
        Ok(page)
    })
}
pub fn snapshot(state: &AppState, id: &str) -> Result<Option<Snapshot>> {
    let loaded = store_read!(state, [id], |db| {
        let tx = db.unchecked_transaction()?;
        let Some(conversation) = get_conversation(&tx, id)? else {
            return Ok(None);
        };
        let acp_stored = crate::acp::store::get_session_in(&tx, id)?;
        let page = page_in(&tx, id, None, PAGE_TURNS)?;
        let revision = conversation.rev;
        let snapshot = Snapshot {
            conversation,
            messages: page.messages,
            next_before: page.next_before,
            queued: queued_messages(&tx, id)?,
            jobs: artifacts::list(&tx, id)?,
            revision,
        };
        tx.commit()?;
        Ok(Some((snapshot, acp_stored)))
    })?;
    Ok(loaded.map(|(mut snapshot, acp_stored)| {
        mark_acp(state, &mut snapshot.conversation, acp_stored);
        snapshot
    }))
}
/// Sets `acp_continuable` on an ACP Conversation from its stored agent session.
fn mark_acp(
    state: &AppState,
    conversation: &mut Conversation,
    stored: Option<crate::acp::store::StoredAcpSession>,
) {
    let is_acp = conversation
        .current_model
        .as_ref()
        .is_some_and(|model| state.agent.is_acp_profile(&model.profile_id));
    if is_acp {
        conversation.acp_continuable =
            Some(state.acp.continuable(&conversation.id, stored.as_ref()));
    }
}
pub fn get(state: &AppState, id: &str) -> Result<Option<Conversation>> {
    let loaded = store_read!(state, [id], |db| {
        let Some(conversation) = get_conversation(db, id)? else {
            return Ok(None);
        };
        let acp_stored = crate::acp::store::get_session_in(db, id)?;
        Ok(Some((conversation, acp_stored)))
    })?;
    Ok(loaded.map(|(mut conversation, acp_stored)| {
        mark_acp(state, &mut conversation, acp_stored);
        conversation
    }))
}
pub(crate) fn insert_conversation_row(db: &Connection) -> Result<String> {
    let ts = now();
    db.execute(
        "INSERT INTO conversations(title,created_at,updated_at) VALUES ('New Chat',?1,?1)",
        [ts],
    )?;
    let id = db.last_insert_rowid().to_string();
    db.execute(
        "INSERT INTO epochs(conversation_id,ordinal,start_seq,created_at) VALUES (?1,1,1,?2)",
        params![id, ts],
    )?;
    Ok(id)
}

/// Inserts a hidden user-role wake message (`source = 'trigger'`,
/// `visibility = 'hidden'`) reusing `next_seq` and updating `last_seq`.
pub(crate) fn insert_hidden_wake_message_in(
    db: &Connection,
    id: &str,
    text: &str,
    parts: &str,
    created_at: i64,
) -> Result<i64> {
    let seq = next_seq(db, id)?;
    db.execute(
        "INSERT INTO messages(conversation_id, seq, role, source, visibility, created_at, \
                              response_started_at, text, has_reasoning) \
         VALUES (?1, ?2, 'user', 'trigger', 'hidden', ?3, ?3, ?4, 0)",
        params![id, seq, created_at, text],
    )?;
    let mid = db.last_insert_rowid();
    db.execute(
        "INSERT INTO message_payloads(message_id, parts_json) VALUES (?1, ?2)",
        params![mid, parts],
    )?;
    db.execute(
        "UPDATE conversations SET last_seq = ?2 WHERE id = ?1",
        params![id, seq],
    )?;
    Ok(mid)
}

pub fn create(state: &AppState) -> Result<Conversation> {
    store_write!(state, [], |db| {
        let id = insert_conversation_row(db)?;
        touch(db, &id)?;
        get_conversation(db, &id)?.context("created conversation")
    })
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListCursor {
    pub pinned_at: Option<String>,
    pub updated_at: String,
    pub id: String,
}
impl ListCursor {
    pub fn after(c: &Conversation) -> Self {
        Self {
            pinned_at: c.pinned_at.clone(),
            updated_at: c.updated_at.clone(),
            id: c.id.clone(),
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        let mut parts = s.split('|');
        let first = parts.next()?;
        let second = parts.next()?;
        let (pinned_at, updated_at, id) = match parts.next() {
            Some(id) => {
                if parts.next().is_some() {
                    return None;
                }
                chrono::DateTime::parse_from_rfc3339(first).ok()?;
                (Some(first.into()), second, id)
            }
            None => (None, first, second),
        };
        chrono::DateTime::parse_from_rfc3339(updated_at).ok()?;
        id.parse::<i64>().ok()?;
        Some(Self {
            pinned_at,
            updated_at: updated_at.into(),
            id: id.into(),
        })
    }
    pub fn encode(&self) -> String {
        match &self.pinned_at {
            Some(pinned_at) => format!("{pinned_at}|{}|{}", self.updated_at, self.id),
            None => format!("{}|{}", self.updated_at, self.id),
        }
    }
}
pub fn list(
    state: &AppState,
    limit: usize,
    after: Option<&ListCursor>,
) -> Result<Vec<Conversation>> {
    remember::search(state, "", limit, after)
}
/// Snapshot all chat IDs before destructive iteration (no page limit).
pub fn all_ids(state: &AppState) -> Result<Vec<String>> {
    state.store.read_blocking(|db| {
        let mut stmt = db.prepare("SELECT id FROM conversations ORDER BY id")?;
        let ids = stmt.query_map([], |row| Ok(row.get::<_, i64>(0)?.to_string()))?;
        Ok(ids.collect::<rusqlite::Result<Vec<_>>>()?)
    })
}

pub fn message(state: &AppState, id: &str, mid: &str) -> Result<Option<StoredMessage>> {
    store_read!(state, [id, mid], |db| {
        if !db
            .prepare("SELECT 1 FROM messages WHERE id=?1 AND conversation_id=?2")?
            .exists(params![mid, id])?
        {
            return Ok(None);
        }
        let mut m = get_message(db, mid)?;
        remember::editability(db, id, std::slice::from_mut(&mut m))?;
        Ok(Some(m))
    })
}

/// The Conversation owning the Message or queued Message with this client key, if any.
pub fn conversation_by_client_id(
    state: &AppState,
    client_message_id: &str,
) -> Result<Option<String>> {
    store_read!(state, [client_message_id], |db| {
        let id: Option<i64> = db
            .query_row(
                "SELECT conversation_id FROM messages \
                 WHERE client_message_id=?1 AND visibility='visible' \
                 UNION ALL SELECT conversation_id FROM queued_messages \
                 WHERE client_message_id=?1 LIMIT 1",
                [client_message_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(id.map(|id| id.to_string()))
    })
}

/// The stored or queued Message carrying a client idempotency key, if any.
pub fn find_by_client_id(
    state: &AppState,
    id: &str,
    client_message_id: &str,
) -> Result<Option<StoredMessage>> {
    store_read!(state, [id, client_message_id], |db| {
        let sql = message_page_sql(
            "m.conversation_id=?1 AND m.client_message_id=?2 AND m.visibility='visible' \
             ORDER BY m.seq DESC LIMIT 1",
        );
        let stored = db
            .prepare_cached(&sql)?
            .query_row(params![id, client_message_id], message_from_row)
            .optional()?;
        if stored.is_some() {
            return Ok(stored);
        }
        Ok(queued_messages(db, id)?
            .into_iter()
            .find(|message| message.client_message_id.as_deref() == Some(client_message_id)))
    })
}
fn load_tool_call(state: &AppState, id: &str, hydrate: bool) -> Result<Option<ToolCallRecord>> {
    store_read!(state, [id], |db| {
        let mut call = db
            .query_row(
                &format!("SELECT {TOOL_CALL_COLUMNS} FROM calls t WHERE t.public_id=?1"),
                [id],
                tool_call_from_row,
            )
            .optional()?;
        if let Some(call) = call
            .as_mut()
            .filter(|call| hydrate || result_in_transcript(call))
        {
            hydrate_call(db, call)?;
        }
        Ok(call)
    })
}
pub fn tool_call(state: &AppState, id: &str) -> Result<Option<ToolCallRecord>> {
    load_tool_call(state, id, true)
}
pub fn tool_call_header(state: &AppState, id: &str) -> Result<Option<ToolCallRecord>> {
    load_tool_call(state, id, false)
}
fn latest_running_call_in(db: &Connection, id: &str) -> Result<Option<ToolCallRecord>> {
    let sql = format!(
        "SELECT {TOOL_CALL_COLUMNS} \
         FROM calls t \
         WHERE t.conversation_id = ?1 AND t.status = 'running' \
           AND t.message_id IS NOT NULL AND t.detached_at IS NULL \
           AND t.boot_id=(SELECT value FROM meta WHERE key='current_boot') \
         ORDER BY t.started_at DESC LIMIT 1"
    );
    Ok(db.query_row(&sql, [id], tool_call_from_row).optional()?)
}
pub fn latest_running_call(state: &AppState, id: &str) -> Result<Option<ToolCallRecord>> {
    store_read!(state, [id], |db| { latest_running_call_in(db, id) })
}
pub fn queued(state: &AppState, id: &str) -> Result<Vec<StoredMessage>> {
    store_read!(state, [id], |db| { queued_messages(db, id) })
}
pub fn jobs(state: &AppState, id: &str) -> Result<Vec<artifacts::ConversationJob>> {
    store_read!(state, [id], |db| { artifacts::list(db, id) })
}
pub fn rename(state: &AppState, id: &str, title: &str) -> Result<Conversation> {
    store_write!(state, [id, title], |db| {
        expect_one(
            db.execute(
                "UPDATE conversations SET title=?2,title_source='user',updated_at=?3 WHERE id=?1",
                params![id, title, now()],
            )?,
            "conversation",
        )?;
        touch(db, id)?;
        get_conversation(db, id)?.ok_or_else(|| StoreError::NotFound.into())
    })
}
pub fn set_pinned(state: &AppState, id: &str, pinned: bool) -> Result<Conversation> {
    store_write!(state, [id], |db| {
        let changed = db.execute(
            "UPDATE conversations SET pinned_at=\
             CASE WHEN ?2=0 THEN 0 WHEN pinned_at=0 THEN ?3 ELSE pinned_at END WHERE id=?1",
            params![id, i64::from(pinned), now()],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound.into());
        }
        touch(db, id)?;
        get_conversation(db, id)?.ok_or_else(|| StoreError::NotFound.into())
    })
}
/// The first visible user message and the title seen when generation began.
#[derive(Clone)]
pub(crate) struct TitleSnapshot {
    pub title: String,
    pub first_message_id: i64,
    pub first_message: String,
    pub first_message_length: i64,
}

/// Only untitled chat conversations are eligible for initial title generation.
pub(crate) fn title_snapshot(
    state: &AppState,
    id: &str,
    max_chars: usize,
) -> Result<Option<TitleSnapshot>> {
    store_read!(state, [id], |db| {
        Ok(db
            .query_row(
                "SELECT c.title, m.id, substr(m.text,1,?2), length(m.text) \
                 FROM conversations c JOIN messages m ON m.id = ( \
                   SELECT first_user.id FROM messages first_user \
                   WHERE first_user.conversation_id=c.id AND first_user.role='user' \
                   AND first_user.source='user' AND first_user.visibility='visible' \
                   AND trim(first_user.text) != '' ORDER BY first_user.seq ASC LIMIT 1 \
                 ) WHERE c.id=?1 AND c.kind='chat' AND c.title_source='none' AND c.routine_id IS NULL",
                params![id, max_chars as i64],
                |r| {
                    Ok(TitleSnapshot {
                        title: r.get(0)?,
                        first_message_id: r.get(1)?,
                        first_message: r.get(2)?,
                        first_message_length: r.get(3)?,
                    })
                },
            )
            .optional()?)
    })
}

/// First generated title wins. In-flight results cannot overwrite a manual
/// rename or a first message that was edited while generation was running.
pub(crate) fn set_auto_title(
    state: &AppState,
    id: &str,
    snapshot: &TitleSnapshot,
    title: &str,
) -> Result<bool> {
    let snapshot = snapshot.clone();
    store_write!(state, [id, title], |db| {
        let changed = db.execute(
            "UPDATE conversations SET title=?2,title_source='auto' \
             WHERE id=?1 AND title_source='none' AND title=?3 \
             AND EXISTS (SELECT 1 FROM messages m WHERE m.id=?4 \
             AND m.conversation_id=?1 AND m.role='user' AND m.source='user' \
             AND m.visibility='visible' AND substr(m.text,1,?5)=?6 \
             AND length(m.text)=?7)",
            params![
                id,
                title,
                snapshot.title,
                snapshot.first_message_id,
                snapshot.first_message.chars().count() as i64,
                snapshot.first_message,
                snapshot.first_message_length
            ],
        )? == 1;
        if changed {
            touch(db, id)?;
        }
        Ok(changed)
    })
}
pub fn delete(state: &AppState, id: &str) -> Result<bool> {
    store_write!(state, [id], |db| {
        let Some(c) = get_conversation(db, id)? else {
            return Ok(false);
        };
        db.execute("DELETE FROM conversations WHERE id=?1", [id])?;
        crate::store::changes::append(db, "conversation", id.parse()?, c.rev + 1, true, now())?;
        Ok(true)
    })
}
#[allow(clippy::too_many_arguments)]
fn insert_message(
    db: &Connection,
    id: &str,
    role: &str,
    text: &str,
    parts: &str,
    options: Option<&str>,
    profile: Option<i64>,
    model: Option<&str>,
) -> Result<String> {
    let seq = next_seq(db, id)?;
    let now = now();
    let has_reasoning = serde_json::from_str::<Vec<ContentPart>>(parts)?
        .iter()
        .any(|p| matches!(p, ContentPart::Reasoning { text: Some(text), .. } if !text.is_empty()));
    let source = if role == "user" { "user" } else { "model" };
    let response_started = if role == "user" { Some(now) } else { None };
    let insert_sql = concat!(
        "INSERT INTO messages(conversation_id, seq, role, source, created_at, ",
        "response_started_at, model_profile_id, model_id, text, has_reasoning) ",
        "VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    );
    db.execute(
        insert_sql,
        params![
            id,
            seq,
            role,
            source,
            now,
            response_started,
            profile,
            model,
            text,
            has_reasoning
        ],
    )?;
    let mid = db.last_insert_rowid().to_string();
    db.execute(
        "INSERT INTO message_payloads(message_id,parts_json,native_options_json) VALUES (?1,?2,?3)",
        params![mid, parts, options],
    )?;
    // `updated_at` is the sidebar's sort key and moves only when a turn
    // finishes, so appending never reorders the history while work is running.
    let update_sql = concat!(
        "UPDATE conversations ",
        "SET last_seq = ?2, ",
        "last_assistant_seq = CASE WHEN ?3 = 'assistant' THEN ?2 ELSE last_assistant_seq END ",
        "WHERE id = ?1",
    );
    db.execute(update_sql, params![id, seq, role])?;
    Ok(mid)
}
pub fn begin_turn(
    state: &AppState,
    id: &str,
    text: &str,
    model: &ModelRef,
    options: &Value,
    prompt: impl FnOnce() -> Result<String>,
) -> Result<Turn> {
    begin_turn_with_compaction(state, id, text, model, options, &[], None, None, prompt)
}
#[allow(clippy::too_many_arguments)]
pub fn begin_turn_with_compaction(
    state: &AppState,
    id: &str,
    text: &str,
    model: &ModelRef,
    options: &Value,
    attachments: &[remember::NewAttachment],
    compaction: Option<&remember::PreparedCompaction>,
    client_message_id: Option<&str>,
    prompt: impl FnOnce() -> Result<String>,
) -> Result<Turn> {
    let prompt = prompt()?;
    let model = model.clone();
    let options = options.clone();
    let attachments = attachments.to_vec();
    let compaction = compaction.cloned();
    let client_message_id = client_message_id.map(str::to_owned);
    let blobs = state.store.blobs.clone();
    let boot_id = state.boot_id.to_string();
    store_write!(state, [id, text], |db| {
        begin_turn_in(
            db,
            id,
            text,
            &model,
            &options,
            &attachments,
            compaction.as_ref(),
            client_message_id.as_deref(),
            &prompt,
            &blobs,
            &boot_id,
        )
    })
}

/// Begin a new chat and store its first message in one writer transaction.
/// The idempotency lookup is inside that transaction, so concurrent creates
/// with the same client key cannot create orphan conversations.
pub enum FirstTurn {
    Existing(String),
    Started {
        conversation_id: String,
        turn: Box<Turn>,
    },
}

pub fn create_with_first_turn(
    state: &AppState,
    text: &str,
    model: &ModelRef,
    options: &Value,
    attachments: &[remember::NewAttachment],
    client_message_id: Option<&str>,
    prompt: &str,
) -> Result<FirstTurn> {
    let text = text.trim().to_owned();
    let model = model.clone();
    let options = options.clone();
    let attachments = attachments.to_vec();
    let client_message_id = client_message_id.map(str::to_owned);
    let prompt = prompt.to_owned();
    let blobs = state.store.blobs.clone();
    let boot_id = state.boot_id.to_string();
    state.store.write_blocking(move |db| {
        if let Some(client_message_id) = client_message_id.as_deref() {
            let existing: Option<i64> = db
                .query_row(
                    "SELECT conversation_id FROM messages WHERE client_message_id=?1 \
                     UNION ALL SELECT conversation_id FROM queued_messages \
                     WHERE client_message_id=?1 LIMIT 1",
                    [client_message_id],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(id) = existing {
                return Ok(FirstTurn::Existing(id.to_string()));
            }
        }
        let id = insert_conversation_row(db)?;
        let turn = begin_turn_in(
            db,
            &id,
            &text,
            &model,
            &options,
            &attachments,
            None,
            client_message_id.as_deref(),
            &prompt,
            &blobs,
            &boot_id,
        )?;
        Ok(FirstTurn::Started {
            conversation_id: id,
            turn: Box::new(turn),
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn begin_turn_in(
    db: &rusqlite::Transaction<'_>,
    id: &str,
    text: &str,
    model: &ModelRef,
    options: &Value,
    attachments: &[remember::NewAttachment],
    compaction: Option<&remember::PreparedCompaction>,
    client_message_id: Option<&str>,
    prompt: &str,
    blobs: &crate::store::blobs::BlobStore,
    boot_id: &str,
) -> Result<Turn> {
    let c = get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
    if c.execution_status == ExecutionStatus::Running {
        return Err(StoreError::Busy.into());
    }
    let hash = format!("{:x}", Sha256::digest(prompt.as_bytes()));
    db.execute(
        "INSERT OR IGNORE INTO prompts(hash,version,text) VALUES (?1,?2,?3)",
        params![hash, PROMPT_VERSION, prompt],
    )?;
    let prompt_sql = concat!(
        "UPDATE conversations ",
        "SET prompt_id = COALESCE(prompt_id, ",
        "(SELECT id FROM prompts WHERE hash = ?2)) ",
        "WHERE id = ?1",
    );
    db.execute(prompt_sql, params![id, hash])?;
    if let Some(c) = compaction {
        remember::commit_compaction(db, id, c)?;
    }
    // Left over from before this run: they open its turn with the new one.
    let earlier = consume_in(db, id, false)?.messages;
    let profile = profile_id(db, model)?;
    let mid = insert_message(
        db,
        id,
        "user",
        text,
        &text_parts(text)?,
        options_json(options)?.as_deref(),
        None,
        None,
    )?;
    if let Some(client_message_id) = client_message_id {
        db.execute(
            "UPDATE messages SET client_message_id=?2 WHERE id=?1",
            params![mid, client_message_id],
        )?;
    }
    remember::insert_attachments(db, blobs, &mid, false, attachments)?;
    // A message the user sends moves the chat to the top of the sidebar.
    let model_sql = concat!(
        "UPDATE conversations ",
        "SET model_profile_id = ?2, model_id = ?3, ",
        "exec_status = 'running', exec_started_at = ?4, exec_error = NULL, boot_id=?5, ",
        "updated_at = ?4 ",
        "WHERE id = ?1",
    );
    db.execute(
        model_sql,
        params![id, profile, model.model_id, now(), boot_id],
    )?;
    touch(db, id)?;
    Ok(Turn {
        earlier,
        message: get_message(db, &mid)?,
    })
}
fn queued_messages(db: &Connection, id: &str) -> Result<Vec<StoredMessage>> {
    let sql = concat!(
        "SELECT id, created_at, text, client_message_id ",
        "FROM queued_messages ",
        "WHERE conversation_id = ?1 ",
        "ORDER BY position",
    );
    let mut queued = db
        .prepare(sql)?
        .query_map([id], |r| {
            let qid: i64 = r.get(0)?;
            let created: i64 = r.get(1)?;
            let text: String = r.get(2)?;
            Ok(StoredMessage {
                id: format!("q{qid}"),
                client_message_id: r.get(3)?,
                epoch_id: None,
                seq: None,
                role: Role::User,
                created_at: timestamp(created),
                response_started_at: None,
                model: None,
                parts: vec![ContentPart::Text { text }],
                usage: None,
                status: "queued".into(),
                tool_calls: vec![],
                attachments: vec![],
                editable: false,
                has_reasoning: false,
                joined_run: false,
                routine_wake: false,
                routine_wake_info: None,
                finished_jobs: vec![],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for m in &mut queued {
        m.attachments = remember::attachments(db, m.id.trim_start_matches('q'), true)?;
    }
    Ok(queued)
}
pub fn enqueue(state: &AppState, id: &str, text: &str, options: &Value) -> Result<StoredMessage> {
    enqueue_with_attachments(state, id, text, options, &[], None)
}
pub fn enqueue_with_attachments(
    state: &AppState,
    id: &str,
    text: &str,
    options: &Value,
    attachments: &[remember::NewAttachment],
    client_message_id: Option<&str>,
) -> Result<StoredMessage> {
    let options = options_json(options)?;
    let attachments = attachments.to_vec();
    let client_message_id = client_message_id.map(str::to_owned);
    let blobs = state.store.blobs.clone();
    store_write!(state, [id, text], |db| {
        get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
        let insert_sql = concat!(
            "INSERT INTO queued_messages(",
            "conversation_id, position, created_at, text, native_options_json",
            ") VALUES (?1, ",
            "(SELECT COALESCE(MAX(position), 0) + 1 FROM queued_messages WHERE conversation_id = ?1), ",
            "?2, ?3, ?4)",
        );
        db.execute(insert_sql, params![id, now(), text, options])?;
        let qid = db.last_insert_rowid().to_string();
        if let Some(client_message_id) = client_message_id.as_deref() {
            db.execute(
                "UPDATE queued_messages SET client_message_id=?2 WHERE id=?1",
                params![qid, client_message_id],
            )?;
        }
        remember::insert_attachments(db, &blobs, &qid, true, &attachments)?;
        // Sending during a run moves the chat up now, not when its turn comes.
        db.execute(
            "UPDATE conversations SET queued_count=queued_count+1, updated_at=?2 WHERE id=?1",
            params![id, now()],
        )?;
        touch(db, id)?;
        queued_messages(db, id)?.pop().context("queued message")
    })
}
pub fn edit_queued(state: &AppState, id: &str, mid: &str, text: &str) -> Result<StoredMessage> {
    store_write!(state, [id, mid, text], |db| {
        let changed = db.execute(
            "UPDATE queued_messages SET text=?3 WHERE id=?2 AND conversation_id=?1",
            params![id, mid.trim_start_matches('q'), text],
        )?;
        if changed != 1 {
            return Err(StoreError::NotFound.into());
        }
        refresh_preview(db, id)?;
        touch(db, id)?;
        queued_messages(db, id)?
            .into_iter()
            .find(|m| m.id == mid)
            .ok_or_else(|| StoreError::NotFound.into())
    })
}
fn refresh_preview(db: &Connection, id: &str) -> rusqlite::Result<()> {
    // Queue count is a transactional watermark. Preview itself is a read-side
    // projection: no stale text to repair when the formatter changes.
    db.execute(
        "UPDATE conversations SET queued_count = \
         (SELECT COUNT(*) FROM queued_messages WHERE conversation_id=?1) WHERE id=?1",
        [id],
    )?;
    Ok(())
}
pub fn delete_queued(state: &AppState, id: &str, mid: &str) -> Result<()> {
    store_write!(state, [id, mid], |db| {
        let changed = db.execute(
            "DELETE FROM queued_messages WHERE id=?2 AND conversation_id=?1",
            params![id, mid.trim_start_matches('q')],
        )?;
        if changed != 1 {
            return Err(StoreError::NotFound.into());
        }
        refresh_preview(db, id)?;
        touch(db, id)?;
        Ok(())
    })
}
pub fn has_queued(state: &AppState, id: &str) -> Result<bool> {
    store_read!(state, [id], |db| {
        Ok(db.query_row(
            "SELECT queued_count>0 FROM conversations WHERE id=?1",
            [id],
            |r| r.get(0),
        )?)
    })
}
/// Moves the queue into the transcript. `joined` marks Messages taken in by
/// a run already in progress; a queue that starts a run of its own opens
/// that run's turn instead.
fn consume_in(db: &Connection, id: &str, joined: bool) -> Result<Consumed> {
    let queued = queued_messages(db, id)?;
    let mut messages = vec![];
    let mut native_options = Value::Null;
    for q in queued {
        let qid = q.id.trim_start_matches('q');
        let options: Option<String> = db.query_row(
            "SELECT native_options_json FROM queued_messages WHERE id=?1",
            [qid],
            |r| r.get(0),
        )?;
        native_options = options
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or(Value::Null);
        let text = plain_text(&q.parts);
        let mid = insert_message(
            db,
            id,
            "user",
            &text,
            &text_parts(&text)?,
            options.as_deref(),
            None,
            None,
        )?;
        if joined {
            db.execute("UPDATE messages SET joined_run=1 WHERE id=?1", [&mid])?;
        }
        db.execute(
            "UPDATE messages SET client_message_id=(SELECT client_message_id \
             FROM queued_messages WHERE id=?1) WHERE id=?2",
            params![qid, mid],
        )?;
        db.execute(
            "UPDATE message_attachments SET message_id=?2,queued_id=NULL WHERE queued_id=?1",
            params![qid, mid],
        )?;
        db.execute("DELETE FROM queued_messages WHERE id=?1", [qid])?;
        messages.push(get_message(db, &mid)?);
    }
    refresh_preview(db, id)?;
    Ok(Consumed {
        messages,
        native_options,
    })
}
pub fn commit_compaction(
    state: &AppState,
    id: &str,
    compaction: &remember::PreparedCompaction,
) -> Result<()> {
    let compaction = compaction.clone();
    store_write!(state, [id], |db| {
        remember::commit_compaction(db, id, &compaction)?;
        touch(db, id)?;
        Ok(())
    })
}
/// The queue joining the run in progress, at a tool boundary, optionally
/// closing the current epoch atomically in the same write transaction.
pub fn consume_queue_with_compaction(
    state: &AppState,
    id: &str,
    compaction: Option<&remember::PreparedCompaction>,
) -> Result<(Consumed, bool)> {
    let compaction = compaction.cloned();
    store_write!(state, [id], |db| {
        if queued_messages(db, id)?.is_empty() {
            return Ok((
                Consumed {
                    messages: vec![],
                    native_options: Value::Null,
                },
                false,
            ));
        }
        let compacted = if let Some(comp) = compaction.as_ref() {
            remember::commit_compaction(db, id, comp)?;
            true
        } else {
            false
        };
        let c = consume_in(db, id, true)?;
        if !c.messages.is_empty() || compacted {
            touch(db, id)?;
        }
        Ok((c, compacted))
    })
}
pub fn begin_from_queue_with_compaction(
    state: &AppState,
    id: &str,
    compaction: Option<&remember::PreparedCompaction>,
) -> Result<Option<(Consumed, bool)>> {
    let boot_id = state.boot_id.to_string();
    let compaction = compaction.cloned();
    store_write!(state, [id], |db| {
        let c = get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
        if c.execution_status == ExecutionStatus::Running {
            return Err(StoreError::Busy.into());
        }
        if queued_messages(db, id)?.is_empty() {
            return Ok(None);
        }
        let compacted = if let Some(comp) = compaction.as_ref() {
            remember::commit_compaction(db, id, comp)?;
            true
        } else {
            false
        };
        let consumed = consume_in(db, id, false)?;
        // Starting on a queued message is the user's message being taken up.
        let update_sql = concat!(
            "UPDATE conversations ",
            "SET exec_status = 'running', exec_started_at = ?2, exec_error = NULL, boot_id=?3, ",
            "updated_at = ?2 ",
            "WHERE id = ?1",
        );
        db.execute(update_sql, params![id, now(), boot_id])?;
        touch(db, id)?;
        Ok(Some((consumed, compacted)))
    })
}
pub fn append_assistant(
    state: &AppState,
    id: &str,
    model: &ModelRef,
    parts: &[ContentPart],
    usage: Option<Usage>,
    calls: &[NewToolCall],
    call: i64,
) -> Result<StoredMessage> {
    anyhow::ensure!(
        !parts.iter().any(|p| matches!(
            p,
            ContentPart::ToolCall { .. } | ContentPart::ToolResult { .. }
        )),
        "Tool calls must be separate records"
    );
    let parts = parts.to_vec();
    let calls = calls.to_vec();
    let model = model.clone();
    let boot_id = state.boot_id.to_string();
    store_write!(state, [id], |db| {
        let profile = profile_id(db, &model)?;
        let mid = insert_message(
            db,
            id,
            "assistant",
            &plain_text(&parts),
            &serde_json::to_string(&parts)?,
            None,
            Some(profile),
            Some(&model.model_id),
        )?;
        db.execute(
            "UPDATE messages SET model_call_id=?2,tool_call_count=?3 WHERE id=?1",
            params![mid, call, calls.len() as i64],
        )?;
        for (ordinal, c) in calls.iter().enumerate() {
            db.execute(
                "INSERT INTO payloads(args_json) VALUES (?1)",
                [serde_json::to_string(&c.args)?],
            )?;
            let payload = db.last_insert_rowid();
            let command = c.args.get("command").and_then(Value::as_str);
            let cwd = c.args.get("cwd").and_then(Value::as_str);
            let insert_sql = concat!(
                "INSERT INTO calls(public_id,conversation_id,message_id,ordinal,provider_call_id,source,tool, ",
                "label, mutative, status, payload_id, plugin_id, action, command, cwd, boot_id) ",
                "VALUES (?12,?1,?2,?3,?4,'agent',?5,?6,?7,'pending',?8,?9,?10,?13,?14,?11)",
            );
            let ordinal = ordinal as i64;
            db.execute(
                insert_sql,
                params![
                    id,
                    mid,
                    ordinal,
                    c.call_id,
                    c.tool,
                    c.label,
                    c.mutative,
                    payload,
                    c.plugin_id,
                    c.action,
                    boot_id,
                    crate::connections::random_id(),
                    command,
                    cwd,
                ],
            )?;
        }
        touch(db, id)?;
        let mut m = get_message(db, &mid)?;
        m.tool_calls = calls_for_message(db, &mid, true)?;
        m.usage = usage;
        Ok(m)
    })
}
#[allow(clippy::too_many_arguments)]
pub fn record_model_call(
    state: &AppState,
    id: &str,
    model: &ModelRef,
    purpose: &str,
    status: &str,
    usage: Option<Usage>,
    error: Option<&str>,
    started: i64,
) -> Result<i64> {
    let cost = cost_micros(state, model, usage);
    let model = model.clone();
    let error = error.map(str::to_owned);
    store_write!(state, [id, purpose, status], |db| {
        let profile = profile_id(db, &model)?;
        db.execute(
            "INSERT INTO model_calls(conversation_id, purpose, profile_id, model_id, status, \
             started_at, finished_at, input_tokens, output_tokens, cache_read_tokens, \
             cache_write_tokens, reasoning_tokens, error, cost_micros) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,NULL,?12,?13)",
            params![
                id,
                purpose,
                profile,
                model.model_id,
                status,
                started,
                now(),
                usage.map(|u| u.input as i64),
                usage.map(|u| u.output as i64),
                usage.map(|u| u.cached_read as i64),
                usage.map(|u| u.cached_write as i64),
                error,
                cost,
            ],
        )?;
        Ok(db.last_insert_rowid())
    })
}
fn cost_micros(state: &AppState, model: &ModelRef, usage: Option<Usage>) -> Option<i64> {
    if crate::providers::builtin::subscription_billed(&model.profile_id) {
        return None;
    }
    usage
        .and_then(|usage| state.agent.metadata(model).ok()?.estimated_cost_usd(usage))
        .map(|usd| (usd * 1_000_000.0).round() as i64)
}
/// Settles a model call recorded before its outcome was known. An ACP turn
/// records one up front because its tool steps reference it while the agent
/// is still working.
pub fn finish_model_call(
    state: &AppState,
    id: &str,
    call: i64,
    model: &ModelRef,
    status: &str,
    usage: Option<Usage>,
    error: Option<&str>,
) -> Result<()> {
    let cost = cost_micros(state, model, usage);
    let error = error.map(str::to_owned);
    store_write!(state, [id, status], |db| {
        let update_sql = concat!(
            "UPDATE model_calls SET status=?2, finished_at=?3, input_tokens=?4, output_tokens=?5, ",
            "cache_read_tokens=?6, cache_write_tokens=?7, error=?8, cost_micros=?9 ",
            "WHERE id=?1 AND conversation_id=?10",
        );
        db.execute(
            update_sql,
            params![
                call,
                status,
                now(),
                usage.map(|u| u.input as i64),
                usage.map(|u| u.output as i64),
                usage.map(|u| u.cached_read as i64),
                usage.map(|u| u.cached_write as i64),
                error,
                cost,
                id
            ],
        )?;
        Ok(())
    })
}
pub fn largest_request(state: &AppState, model: &ModelRef) -> Result<u64> {
    let model = model.clone();
    state.store.read_blocking(move |db| {
        let profile: Option<i64> = db
            .query_row(
                "SELECT id FROM provider_profiles WHERE public_id = ?1",
                [&model.profile_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(profile) = profile else {
            // Unknown profiles (tests, deleted profiles) have served nothing.
            return Ok(0);
        };
        let sql = concat!(
            "SELECT COALESCE(MAX(input_tokens + output_tokens), 0) ",
            "FROM model_calls ",
            "WHERE profile_id = ?1 AND model_id = ?2",
        );
        let total: i64 = db.query_row(sql, params![profile, model.model_id], |r| r.get(0))?;
        Ok(total.max(0) as u64)
    })
}
/// Record a conversation-owned parallel action that has no assistant tool
/// call/message. It is still a real call from its first instant.
pub(crate) fn insert_detached_call_start(
    state: &AppState,
    conversation: &str,
    pending: &crate::connections::PendingStart,
) -> Result<()> {
    let pending = pending.clone();
    let boot_id = state.boot_id.to_string();
    store_write!(state, [conversation], |db| {
        get_conversation(db, conversation)?.ok_or(StoreError::NotFound)?;
        db.execute(
            "INSERT INTO payloads(args_json) VALUES (?1)",
            [&pending.args_json],
        )?;
        let payload = db.last_insert_rowid();
        db.execute(
            "INSERT INTO calls(public_id,conversation_id,source,tool,plugin_id,action,label,mutative,\
             status,boot_id,started_at,command,cwd,metadata,payload_id,parent_public_id) \
             VALUES (?1,?2,?3,?4,?14,?15,?5,?12,'running',?6,?7,?8,?9,?10,?11,?13)",
            params![
                pending.id,
                conversation,
                pending.source,
                pending.tool,
                pending.description,
                boot_id,
                pending.started_at,
                pending.command,
                pending.cwd,
                pending.metadata,
                payload,
                pending.mutative,
                pending.parent,
                pending.plugin_id,
                pending.action,
            ],
        )?;
        touch(db, conversation)?;
        Ok(())
    })
}

pub fn start_tool_call(state: &AppState, call: &str) -> Result<()> {
    let boot_id = state.boot_id.to_string();
    store_write!(state, [call], |db| {
        let sql = concat!(
            "UPDATE calls ",
            "SET status = 'running', started_at = ?2, boot_id=?3 ",
            "WHERE public_id = ?1 AND status = 'pending' AND boot_id=?3 ",
            "RETURNING conversation_id",
        );
        let id: String = db.query_row(sql, params![call, now(), boot_id], |r| id_column(r, 0))?;
        touch(db, &id)?;
        Ok(())
    })
}
pub fn finish_tool_call(
    state: &AppState,
    call: &str,
    status: ToolCallStatus,
    result: Option<&Value>,
    error: Option<&str>,
    duration: Option<i64>,
) -> Result<()> {
    let result = result.cloned();
    let error = error.map(str::to_owned);
    store_write!(state, [call], |db| {
        let sql = concat!(
            "UPDATE calls ",
            "SET status = ?2, error = ?3, finished_at = ?4, duration_ms = ?5 ",
            "WHERE public_id = ?1 AND status IN ('pending', 'running') ",
            "RETURNING conversation_id, payload_id",
        );
        let status_text = status.as_str();
        let finished = now();
        let (id, payload): (String, i64) = db.query_row(
            sql,
            params![call, status_text, error, finished, duration],
            |r| Ok((id_column(r, 0)?, r.get(1)?)),
        )?;
        db.execute(
            "UPDATE payloads SET result_json=?2,model_text=?3 WHERE id=?1",
            params![
                payload,
                result.as_ref().map(serde_json::to_string).transpose()?,
                result.as_ref().map(crate::agent::tools::render_for_model)
            ],
        )?;
        touch(db, &id)?;
        Ok(())
    })
}
pub fn set_compaction_status(state: &AppState, id: &str, status: Option<&str>) -> Result<()> {
    let status = status.map(str::to_owned);
    store_write!(state, [id], |db| {
        let affected = db.execute(
            "UPDATE conversations SET compaction_status = ?2 WHERE id = ?1",
            params![id, status],
        )?;
        expect_one(affected, "conversation")?;
        touch(db, id)?;
        Ok(())
    })
}

/// Marks unfinished tool calls left by a crash as `interrupted` (outcome unknown).
pub(crate) fn interrupt_stale_calls_in(db: &Connection, id: &str) -> Result<()> {
    db.execute(
        "UPDATE calls SET status = 'interrupted', error = COALESCE(error, ?2) \
         WHERE conversation_id = ?1 AND status IN ('pending', 'running')",
        params![id, OUTCOME_UNKNOWN],
    )?;
    Ok(())
}

/// Starts an execution checkpoint on `model`, clearing any earlier error.
pub(crate) fn ensure_prompt_in(
    db: &rusqlite::Transaction<'_>,
    id: &str,
    prompt: &str,
) -> Result<()> {
    let hash = format!("{:x}", Sha256::digest(prompt.as_bytes()));
    db.execute(
        "INSERT OR IGNORE INTO prompts(hash,version,text) VALUES (?1,?2,?3)",
        params![hash, PROMPT_VERSION, prompt],
    )?;
    db.execute(
        "UPDATE conversations \
         SET prompt_id = COALESCE(prompt_id, (SELECT id FROM prompts WHERE hash = ?2)) \
         WHERE id = ?1",
        params![id, hash],
    )?;
    Ok(())
}

pub(crate) fn mark_running_in(
    db: &rusqlite::Transaction<'_>,
    id: &str,
    model: &ModelRef,
    boot_id: &str,
) -> Result<()> {
    let profile = profile_id(db, model)?;
    db.execute(
        "UPDATE conversations \
         SET model_profile_id = ?2, model_id = ?3, exec_status = 'running', \
             exec_started_at = ?4, exec_error = NULL, compaction_status = NULL, boot_id = ?5 \
         WHERE id = ?1",
        params![id, profile, model.model_id, now(), boot_id],
    )?;
    touch(db, id).map(|_| ())
}

/// Resumes a conversation after `error`, `interrupted`, or a failed context
/// summary. A blocked task is unblocked and gets an open run.
pub fn begin_retry(state: &AppState, id: &str, model: &ModelRef) -> Result<()> {
    let model = model.clone();
    let boot_id = state.boot_id.to_string();
    store_write!(state, [id], |db| {
        let c = get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
        if c.execution_status == ExecutionStatus::Running {
            return Err(StoreError::Busy.into());
        }
        interrupt_stale_calls_in(db, id)?;
        mark_running_in(db, id, &model, &boot_id)?;
        Ok(())
    })
}

const JOB_OPEN: &str = "<squire_job ";
const JOB_CLOSE: &str = "</squire_job>";

pub(crate) fn job_wake_text(notices: &[JobNotice]) -> String {
    let mut text = String::from(
        "Squire, not the user: background jobs from earlier in this conversation have \
         finished. Continue from their results and tell the user what came of them.\n",
    );
    for notice in notices {
        let job = &notice.job;
        text.push_str(&format!(
            "\n{JOB_OPEN}id=\"{}\" label=\"{}\" status=\"{}\">\n",
            escape_attribute(&job.id),
            escape_attribute(&job.label),
            escape_attribute(&job.status),
        ));
        // The result cannot close its own block.
        text.push_str(&notice.result.replace(JOB_CLOSE, "<\\/squire_job>"));
        if notice.attachments > 0 {
            text.push_str(&format!(
                "\n(The result has {} attachment(s); call check_job with this id to receive them.)",
                notice.attachments
            ));
        }
        text.push('\n');
        text.push_str(JOB_CLOSE);
        text.push('\n');
    }
    text
}

fn finished_jobs_in(text: &str) -> Vec<FinishedJob> {
    let mut depth = 0usize;
    let mut jobs = vec![];
    for line in text.lines() {
        if depth == 0 {
            if let Some(header) = line.strip_prefix(JOB_OPEN) {
                depth = 1;
                if let (Some(id), Some(label), Some(status)) = (
                    markup_attribute(header, "id"),
                    markup_attribute(header, "label"),
                    markup_attribute(header, "status"),
                ) {
                    jobs.push(FinishedJob { id, label, status });
                }
            }
        } else if line == JOB_CLOSE {
            depth = 0;
        }
    }
    jobs
}

const ROUTINE_OPEN: &str = "<squire_routine ";

/// What fired a routine run, from its opening message's `fired` attribute
/// without the trailing time.
pub(crate) fn routine_wake_fired(text: &str) -> Option<String> {
    let header = text.lines().next()?.strip_prefix(ROUTINE_OPEN)?;
    let fired = markup_attribute(header, "fired")?;
    Some(match fired.rsplit_once(" · ") {
        Some((what, _)) => what.trim().to_owned(),
        None => fired,
    })
}

/// The bubble's data, read from the opening message itself: it records what
/// the run saw, including the instruction as it was then, and outlives the
/// routine and its run records.
fn routine_wake_from_text(text: &str) -> Option<RoutineWakeInfo> {
    let header = text.lines().next()?.strip_prefix(ROUTINE_OPEN)?;
    let body = text.find("<instruction>\n")? + "<instruction>\n".len();
    let end = text[body..].find("\n</instruction>")? + body;
    let events = text
        .lines()
        .filter_map(|line| line.strip_prefix("<event "))
        .map(|event| {
            Some(RoutineWakeEvent {
                event_type: markup_attribute(event, "type")?,
                subject: markup_attribute(event, "subject"),
                occurred_at: markup_attribute(event, "occurred_at")?,
                summary: markup_attribute(event, "subject_title"),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(RoutineWakeInfo {
        routine_name: markup_attribute(header, "name")?,
        run_id: markup_attribute(header, "run")?,
        fired: routine_wake_fired(text)?,
        instruction: unescape_markup(&text[body..end]),
        read_only: markup_attribute(header, "read_only")? == "true",
        events,
    })
}

fn hydrate_routine_wakes(messages: &mut [StoredMessage]) {
    for message in messages.iter_mut().filter(|m| m.routine_wake) {
        message.routine_wake_info = routine_wake_from_text(&plain_text(&message.parts));
    }
}

/// Whether Squire resumes this conversation when its background jobs
/// finish: chats only. Branches collect results themselves.
pub fn resumes_after_jobs(state: &AppState, id: &str) -> Result<bool> {
    store_read!(state, [id], |db| {
        Ok(conversation_kind(db, id)?.as_deref() == Some("chat"))
    })
}

/// Opens a turn in an idle chat for background jobs that finished after
/// the turn that started them. Branches never wake this way:
/// `None`, nothing written. The turn uses the native options of the latest
/// user Message.
pub fn begin_job_wake(
    state: &AppState,
    id: &str,
    model: &ModelRef,
    notices: &[JobNotice],
) -> Result<Option<Consumed>> {
    let model = model.clone();
    let boot_id = state.boot_id.to_string();
    let text = job_wake_text(notices);
    store_write!(state, [id], |db| {
        if conversation_kind(db, id)?.as_deref() != Some("chat") {
            return Ok(None);
        }
        let c = get_conversation(db, id)?.ok_or(StoreError::NotFound)?;
        if c.execution_status == ExecutionStatus::Running {
            return Err(StoreError::Busy.into());
        }
        if c.compaction_status.as_deref() == Some("error") {
            // The user has to retry the summary first; the results stay in
            // the jobs' calls for check_job.
            return Ok(None);
        }
        let options: Option<String> = db
            .query_row(
                "SELECT p.native_options_json FROM messages m \
                 JOIN message_payloads p ON p.message_id = m.id \
                 WHERE m.conversation_id = ?1 AND m.role = 'user' \
                 AND p.native_options_json IS NOT NULL \
                 ORDER BY m.seq DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let seq = next_seq(db, id)?;
        let ts = now();
        db.execute(
            "INSERT INTO messages(conversation_id, seq, role, source, visibility, created_at, \
                                  response_started_at, text, has_reasoning) \
             VALUES (?1, ?2, 'user', 'runtime', 'hidden', ?3, ?3, ?4, 0)",
            params![id, seq, ts, text],
        )?;
        let mid = db.last_insert_rowid().to_string();
        db.execute(
            "INSERT INTO message_payloads(message_id, parts_json, native_options_json) \
             VALUES (?1, ?2, ?3)",
            params![mid, text_parts(&text)?, options],
        )?;
        db.execute(
            "UPDATE conversations SET last_seq = ?2 WHERE id = ?1",
            params![id, seq],
        )?;
        mark_running_in(db, id, &model, &boot_id)?;
        let native_options = options
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or(Value::Null);
        Ok(Some(Consumed {
            messages: vec![get_message(db, &mid)?],
            native_options,
        }))
    })
}

pub fn set_execution(
    state: &AppState,
    id: &str,
    status: ExecutionStatus,
    error: Option<&str>,
) -> Result<()> {
    let error = error.map(str::to_owned);
    store_write!(state, [id], |db| {
        // The sidebar's sort key moves when the user sends a message (see
        // `begin_turn_in`, `enqueue_with_attachments`) and when a turn ends on
        // a final answer here; nothing in between moves it, so a chat does not
        // jump around while it works.
        let affected = db.execute(
            "UPDATE conversations SET exec_status=?2, exec_error=?3, \
             updated_at=CASE WHEN ?2='idle' THEN ?4 ELSE updated_at END WHERE id=?1",
            params![id, status.as_str(), error, now()],
        )?;
        expect_one(affected, "conversation")?;
        touch(db, id)?;
        Ok(())
    })
}
pub fn active_context(state: &AppState, id: &str) -> Result<ActiveContext> {
    active_context_for_model(state, id, None, false)
}

pub fn active_context_for_model(
    state: &AppState,
    id: &str,
    model: Option<&ModelRef>,
    vision: bool,
) -> Result<ActiveContext> {
    let model = model.cloned();
    let blobs = state.store.blobs.clone();
    store_read!(state, [id], |db| {
        let tx = db.unchecked_transaction()?;
        let ctx = load_context_in(
            &tx,
            &blobs,
            id,
            model.as_ref(),
            vision,
            0,
            UnfinishedCalls::Reject,
            InlineImages::Load,
        )?;
        tx.commit()?;
        Ok(ctx)
    })
}

/// Appends new messages since `current.last_seq`, or reloads the full active
/// epoch when appended images would push total inline image bytes past the
/// hysteresis trigger. Decides from attachment metadata before reading any
/// blobs, and returns `true` if a full reload occurred.
pub(crate) fn refresh_context(
    state: &AppState,
    id: &str,
    model: Option<&ModelRef>,
    vision: bool,
    current: &mut ActiveContext,
) -> Result<bool> {
    let model = model.cloned();
    let blobs = state.store.blobs.clone();
    let prev_seq = current.last_seq;
    let current_meta = ActiveContext {
        last_seq: current.last_seq,
        system_prompt: String::new(),
        messages: Vec::new(),
        inline_image_bytes: current.inline_image_bytes,
        inline_image_count: current.inline_image_count,
    };
    let (reloaded, next) = store_read!(state, [id], |db| {
        let tx = db.unchecked_transaction()?;
        let recut = if vision {
            let (added_bytes, added_count) = appended_image_stats(&tx, id, prev_seq)?;
            current_meta.needs_image_recut(added_bytes, added_count)
        } else {
            false
        };
        let after = if recut { 0 } else { prev_seq };
        let ctx = load_context_in(
            &tx,
            &blobs,
            id,
            model.as_ref(),
            vision,
            after,
            UnfinishedCalls::Reject,
            InlineImages::Load,
        )?;
        tx.commit()?;
        Ok((recut, ctx))
    })?;
    if reloaded {
        *current = next;
    } else {
        current.last_seq = next.last_seq;
        current.inline_image_bytes += next.inline_image_bytes;
        current.inline_image_count += next.inline_image_count;
        current.messages.extend(next.messages);
    }
    Ok(reloaded)
}

/// Sizing-only context for `switching::fits` and background compaction tail
/// checks. Unfinished tool calls are omitted (without failing) and kept image
/// slots emit lightweight placeholders without reading blobs from disk.
pub(crate) fn estimate_context(
    state: &AppState,
    id: &str,
    model: Option<&ModelRef>,
    vision: bool,
    after: i64,
) -> Result<ContextEstimate> {
    let model = model.cloned();
    let blobs = state.store.blobs.clone();
    let ctx = store_read!(state, [id], |db| {
        let tx = db.unchecked_transaction()?;
        let ctx = load_context_in(
            &tx,
            &blobs,
            id,
            model.as_ref(),
            vision,
            after,
            UnfinishedCalls::Omit,
            InlineImages::Placeholder,
        )?;
        tx.commit()?;
        Ok(ctx)
    })?;
    Ok(ContextEstimate {
        system_prompt: ctx.system_prompt,
        messages: ctx.messages,
    })
}

/// What context building does with a tool call that has no outcome yet.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnfinishedCalls {
    /// A model request must answer every call it shows: fail.
    Reject,
    /// A size estimate: keep the call, leave out the result it lacks.
    Omit,
}

#[derive(Clone, Copy)]
pub(super) enum InlineImages {
    /// Load, validate, and base64-encode kept images for a model request.
    Load,
    /// Emit lightweight placeholder image parts for token sizing without
    /// reading or base64-encoding blobs from disk.
    Placeholder,
}

struct ResultAttachment {
    name: String,
    mime_type: String,
    bytes: usize,
    hash: String,
}

fn appended_image_stats(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    after: i64,
) -> Result<(usize, usize)> {
    let start: i64 = tx.query_row(
        "SELECT active_epoch_start_seq FROM conversations WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?;
    let floor = start.max(after + 1);
    let sql = concat!(
        "SELECT ma.bytes FROM message_attachments ma ",
        "JOIN messages m ON m.id = ma.message_id ",
        "WHERE m.conversation_id = ?1 AND m.seq >= ?2 ",
        "AND ma.mime_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp') ",
        "UNION ALL ",
        "SELECT a.bytes FROM result_attachments a ",
        "JOIN calls t ON t.payload_id = a.payload_id ",
        "JOIN messages m ON m.id = t.message_id ",
        "WHERE m.conversation_id = ?1 AND m.seq >= ?2 ",
        "AND t.status = 'completed' AND t.detached_at IS NULL AND t.foreground_text IS NULL ",
        "AND a.mime_type IN ('image/png', 'image/jpeg', 'image/gif', 'image/webp')",
    );
    let mut stmt = tx.prepare_cached(sql)?;
    let mut rows = stmt.query(params![id, floor])?;
    let mut total_bytes = 0usize;
    let mut count = 0usize;
    while let Some(row) = rows.next()? {
        let raw: i64 = row.get(0)?;
        total_bytes = total_bytes.saturating_add(base64_encoded_len(raw.max(0) as usize));
        count += 1;
    }
    Ok((total_bytes, count))
}

#[allow(clippy::too_many_arguments)]
fn load_context_in(
    tx: &rusqlite::Transaction<'_>,
    blobs: &crate::store::blobs::BlobStore,
    id: &str,
    model: Option<&ModelRef>,
    vision: bool,
    after: i64,
    unfinished: UnfinishedCalls,
    inline_images: InlineImages,
) -> Result<ActiveContext> {
    // A task's conversation stores no prompt: every run builds the task's own
    // (`execution::task_system_prompt`), so its scheduled wakes have none to join.
    let context_sql = concat!(
        "SELECT COALESCE(p.text, ''), c.active_epoch_start_seq, c.last_seq ",
        "FROM conversations c ",
        "LEFT JOIN prompts p ON p.id = c.prompt_id ",
        "WHERE c.id = ?1",
    );
    let (system_prompt, start, last_seq): (String, i64, i64) =
        tx.query_row(context_sql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    let summary: Option<String> = tx.query_row(
        "SELECT summary FROM epochs WHERE conversation_id=?1 AND start_seq=?2",
        params![id, start],
        |r| r.get(0),
    )?;
    let floor = start.max(after + 1);
    let stored_sql = message_query_sql(
        ", mp.parts_json",
        "LEFT JOIN message_payloads mp ON mp.message_id = m.id",
        "m.conversation_id = ?1 AND m.seq >= ?2 ORDER BY m.seq",
    );
    let stored_rows = tx
        .prepare_cached(&stored_sql)?
        .query_map(params![id, floor], |r| {
            let m = message_from_row(r)?;
            let parts_json: Option<String> = r.get(MESSAGE_COLUMN_COUNT)?;
            Ok((m, parts_json))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stored = Vec::with_capacity(stored_rows.len());
    for (mut m, parts_json) in stored_rows {
        let parts_json = parts_json.with_context(|| format!("Message {} has no payload", m.id))?;
        m.parts = serde_json::from_str(&parts_json)?;
        stored.push(m);
    }

    struct BatchedCall {
        record: ToolCallRecord,
        args_json: Option<String>,
        foreground: Option<String>,
        model_text: Option<String>,
    }
    let mut attachments_by_msg: std::collections::HashMap<
        String,
        Vec<remember::MessageAttachment>,
    > = std::collections::HashMap::new();
    let mut calls_by_msg: std::collections::HashMap<String, Vec<BatchedCall>> =
        std::collections::HashMap::new();
    let mut result_attachments_by_call: std::collections::HashMap<String, Vec<ResultAttachment>> =
        std::collections::HashMap::new();

    if !stored.is_empty() {
        let attachment_sql = concat!(
            "SELECT ma.message_id, ma.idx, ma.mime_type, ma.name, ma.bytes, ",
            "ma.width, ma.height, ma.blob_hash ",
            "FROM message_attachments ma ",
            "JOIN messages m ON m.id = ma.message_id ",
            "WHERE m.conversation_id = ?1 AND m.seq >= ?2 ",
            "ORDER BY ma.message_id, ma.idx",
        );
        let mut stmt = tx.prepare_cached(attachment_sql)?;
        let rows = stmt.query_map(params![id, floor], |r| {
            let mid = id_column(r, 0)?;
            Ok((mid, remember::attachment_from_row(r, 1)?))
        })?;
        for row in rows {
            let (mid, attachment) = row?;
            attachments_by_msg.entry(mid).or_default().push(attachment);
        }

        let calls_sql = format!(
            "SELECT {TOOL_CALL_COLUMNS}, p.args_json, t.foreground_text, p.model_text \
             FROM calls t \
             JOIN messages m ON m.id = t.message_id \
             LEFT JOIN payloads p ON p.id = t.payload_id \
             WHERE m.conversation_id = ?1 AND m.seq >= ?2 \
             ORDER BY t.message_id, t.ordinal"
        );
        let mut stmt = tx.prepare_cached(&calls_sql)?;
        let rows = stmt.query_map(params![id, floor], |r| {
            let record = tool_call_from_row(r)?;
            let args_json: Option<String> = r.get(TOOL_CALL_COLUMN_COUNT)?;
            let foreground: Option<String> = r.get(TOOL_CALL_COLUMN_COUNT + 1)?;
            let model_text: Option<String> = r.get(TOOL_CALL_COLUMN_COUNT + 2)?;
            Ok(BatchedCall {
                record,
                args_json,
                foreground,
                model_text,
            })
        })?;
        for row in rows {
            let entry = row?;
            calls_by_msg
                .entry(entry.record.message_id.clone())
                .or_default()
                .push(entry);
        }

        let blob_sql = concat!(
            "SELECT t.public_id, a.name, a.mime_type, a.bytes, a.blob_hash ",
            "FROM result_attachments a ",
            "JOIN calls t ON t.payload_id = a.payload_id ",
            "JOIN messages m ON m.id = t.message_id ",
            "WHERE m.conversation_id = ?1 AND m.seq >= ?2 ",
            "AND t.status = 'completed' AND t.detached_at IS NULL AND t.foreground_text IS NULL ",
            "ORDER BY t.id, a.idx",
        );
        let mut stmt = tx.prepare_cached(blob_sql)?;
        let rows = stmt.query_map(params![id, floor], |r| {
            let bytes: i64 = r.get(3)?;
            Ok((
                r.get::<_, String>(0)?,
                ResultAttachment {
                    name: r.get(1)?,
                    mime_type: r.get(2)?,
                    bytes: bytes.max(0) as usize,
                    hash: r.get(4)?,
                },
            ))
        })?;
        for row in rows {
            let (call_id, attachment) = row?;
            result_attachments_by_call
                .entry(call_id)
                .or_default()
                .push(attachment);
        }
    }

    let mut messages = vec![];
    if let Some(summary) = summary.filter(|_| after == 0) {
        messages.push(Message::text(Role::System, summary));
    }
    // Two-pass assembly so inline images are budgeted with hysteresis
    // before reading/base64-encoding older images that are batch-omitted.
    struct LoadedCall {
        record: ToolCallRecord,
        content: String,
        is_error: bool,
        result_attachments: Vec<ResultAttachment>,
    }
    struct LoadedMessage {
        message: StoredMessage,
        calls: Vec<LoadedCall>,
    }
    let mut loaded = Vec::with_capacity(stored.len());
    for mut m in stored {
        m.attachments = attachments_by_msg.remove(&m.id).unwrap_or_default();
        if model.is_some_and(|target| m.model.as_ref().is_some_and(|source| source != target)) {
            m.parts.retain(|p| {
                !matches!(p, ContentPart::Reasoning { opaque, .. } if !opaque.is_null())
                    && !matches!(p, ContentPart::ProviderState { .. })
            });
        }
        let calls = calls_by_msg.remove(&m.id).unwrap_or_default();
        let mut loaded_calls = Vec::with_capacity(calls.len());
        for BatchedCall {
            record: mut c,
            args_json,
            foreground,
            model_text,
        } in calls
        {
            let args_json =
                args_json.with_context(|| format!("Tool call {} has no payload", c.id))?;
            c.args = serde_json::from_str(&args_json)?;
            // The model consumed the promotion notification, not the
            // eventual detached result. Keep that transcript stable even
            // while the call runs or when it later fails.
            let (content, is_error) = if let Some(text) = foreground.as_ref() {
                (text.clone(), false)
            } else {
                match c.status {
                    ToolCallStatus::Completed => (
                        model_text.context("completed call has no model text")?,
                        false,
                    ),
                    ToolCallStatus::Pending | ToolCallStatus::Running => {
                        if unfinished == UnfinishedCalls::Reject {
                            bail!("Tool call {} has no outcome yet", c.id)
                        }
                        continue;
                    }
                    _ => (c.error.clone().context("call has no error text")?, true),
                }
            };
            let result_attachments = result_attachments_by_call.remove(&c.id).unwrap_or_default();
            loaded_calls.push(LoadedCall {
                record: c,
                content,
                is_error,
                result_attachments,
            });
        }
        loaded.push(LoadedMessage {
            message: m,
            calls: loaded_calls,
        });
    }

    let (image_cut, inline_image_bytes, inline_image_count) = if vision {
        let mut sizes = Vec::new();
        for item in &loaded {
            for a in &item.message.attachments {
                if is_inline_image(&a.mime_type) {
                    sizes.push(base64_encoded_len(a.bytes));
                }
            }
            for call in &item.calls {
                for a in &call.result_attachments {
                    if is_inline_image(&a.mime_type) {
                        sizes.push(base64_encoded_len(a.bytes));
                    }
                }
            }
        }
        // Full epoch loads (`after == 0`) apply hysteresis batch-eviction so
        // request upload size stays bounded while keeping the prefix stable
        // between cuts. Incremental appends (`after > 0`) keep all new images;
        // `refresh_context` reloads from `after == 0` once the running total
        // crosses `INLINE_IMAGE_TRIGGER_BYTES`.
        let cut = if after == 0 {
            hysteresis_image_cut(
                &sizes,
                INLINE_IMAGE_TRIGGER_BYTES,
                INLINE_IMAGE_TARGET_BYTES,
            )
        } else {
            0
        };
        let bytes = sizes[cut..].iter().copied().sum();
        let count = sizes.len() - cut;
        (cut, bytes, count)
    } else {
        (0, 0, 0)
    };

    let mut image_ordinal: usize = 0;
    for item in loaded {
        let mut m = item.message;
        m.parts.extend(remember::context_parts(
            blobs,
            &m,
            vision,
            inline_images,
            &mut image_ordinal,
            image_cut,
        )?);
        let mut images = vec![];
        for call in &item.calls {
            m.parts.push(ContentPart::ToolCall {
                id: call.record.call_id.clone(),
                name: call.record.tool.clone(),
                args: call.record.args.clone(),
            });
        }
        for call in item.calls {
            let mut content = call.content;
            for ResultAttachment {
                name,
                mime_type: mime,
                bytes,
                hash,
            } in call.result_attachments
            {
                let path_note = match inline_images {
                    InlineImages::Load => {
                        // A cache miss can write a derived file from this read
                        // transaction; the blob archive and DB are unchanged.
                        blobs.materialized_path_note(&hash, &name, &mime, bytes as u64)
                    }
                    InlineImages::Placeholder => blobs.path_note(&hash, &name, &mime),
                };
                if vision && is_inline_image(&mime) {
                    let keep = image_ordinal >= image_cut;
                    image_ordinal += 1;
                    if !keep {
                        content.push_str(&format!(
                            "\n[result attachment: {name}, {mime}, {bytes} bytes, id {hash}{path_note}; {OMITTED_IMAGE_NOTE}]"
                        ));
                        continue;
                    }
                    content.push_str(&format!(
                        "\n[result attachment: {name}, {mime}, {bytes} bytes, id {hash}{path_note}]"
                    ));
                    match inline_images {
                        InlineImages::Placeholder => {
                            images.push(Message {
                                role: Role::User,
                                parts: vec![ContentPart::Image { url: String::new() }],
                            });
                        }
                        InlineImages::Load => {
                            use base64::Engine;
                            match blobs.path(&hash).and_then(|path| Ok(std::fs::read(path)?)) {
                                Ok(data) if valid_inline_image(&mime, &data) => {
                                    images.push(Message {
                                        role: Role::User,
                                        parts: vec![ContentPart::Image {
                                            url: format!(
                                                "data:{mime};base64,{}",
                                                base64::engine::general_purpose::STANDARD
                                                    .encode(data)
                                            ),
                                        }],
                                    });
                                }
                                Ok(_) => {
                                    tracing::warn!(%hash, %mime, "Omitted invalid result image");
                                    content.push_str(&format!(
                                        "\n[image {name} omitted: not a valid {mime}]"
                                    ));
                                }
                                Err(error) => {
                                    tracing::warn!(
                                        %error,
                                        %hash,
                                        "Could not re-inject result image"
                                    );
                                }
                            }
                        }
                    }
                } else {
                    content.push_str(&format!(
                        "\n[result attachment: {name}, {mime}, {bytes} bytes, id {hash}{path_note}]"
                    ));
                }
            }
            m.parts.push(ContentPart::ToolResult {
                call_id: call.record.call_id,
                content,
                is_error: call.is_error,
            });
        }
        messages.push(Message {
            role: m.role,
            parts: m.parts,
        });
        messages.extend(images);
    }
    Ok(ActiveContext {
        system_prompt,
        messages,
        last_seq,
        inline_image_bytes,
        inline_image_count,
    })
}
pub(crate) fn finish_prepared_tool_call(
    state: &AppState,
    call: &str,
    mut prepared: crate::connections::PreparedResult,
    duration: i64,
) -> Result<crate::connections::PreparedResult> {
    let blobs = state.store.blobs.clone();
    store_write!(state, [call], |db| {
        let select_sql = concat!(
            "SELECT conversation_id, payload_id, detached_at ",
            "FROM calls WHERE public_id=?1",
        );
        let (id, payload, detached): (String, i64, Option<i64>) =
            db.query_row(select_sql, [call], |r| {
                Ok((id_column(r, 0)?, r.get(1)?, r.get(2)?))
            })?;
        if detached.is_some() {
            // This is the promotion notice consumed by the model, not the
            // eventual result of the detached action. Store it separately so
            // finishing the background call cannot race with this write.
            db.execute(
                "UPDATE calls SET foreground_text=?2 WHERE public_id=?1",
                params![
                    call,
                    crate::agent::tools::render_for_model(&prepared.result)
                ],
            )?;
            touch(db, &id)?;
            return Ok(prepared);
        }
        crate::connections::persist_result(db, &blobs, payload, &mut prepared)?;
        let error = crate::connections::result_error(&prepared.result);
        let status = if error.is_some() {
            "error"
        } else {
            "completed"
        };
        let update_sql = concat!(
            "UPDATE calls ",
            "SET status = ?2, error = ?3, finished_at = ?4, ",
            "duration_ms = ?5, attachment_count = ?6 ",
            "WHERE public_id = ?1",
        );
        let attachment_count = prepared.attachments.len() as i64;
        db.execute(
            update_sql,
            params![call, status, error, now(), duration, attachment_count],
        )?;
        touch(db, &id)?;
        Ok(prepared)
    })
}

fn active_epoch_messages(db: &Connection, id: &str, desc: bool) -> Result<Vec<StoredMessage>> {
    let dir = if desc { "DESC" } else { "ASC" };
    let sql = message_page_sql(&format!(
        "m.conversation_id = ?1 AND m.seq >= \
         (SELECT active_epoch_start_seq FROM conversations WHERE id = ?1) \
         ORDER BY m.seq {dir}"
    ));
    Ok(db
        .prepare(&sql)?
        .query_map([id], message_from_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

pub(crate) fn context_messages(state: &AppState, id: &str) -> Result<Vec<StoredMessage>> {
    store_read!(state, [id], |db| { active_epoch_messages(db, id, false) })
}

pub(crate) fn latest_user_turn(state: &AppState, id: &str) -> Result<Vec<StoredMessage>> {
    store_read!(state, [id], |db| {
        let mut trailing: Vec<StoredMessage> = active_epoch_messages(db, id, true)?
            .into_iter()
            .take_while(|m| m.role == Role::User)
            .collect();
        trailing.reverse();
        for message in &mut trailing {
            message.attachments = remember::attachments(db, &message.id, false)?;
        }
        Ok(trailing)
    })
}

/// Apply an automatically generated title if the user has not manually named
/// the conversation yet.
pub fn set_title_if_untitled(state: &AppState, id: &str, title: &str) -> Result<()> {
    let clean = title.trim();
    if clean.is_empty() {
        return Ok(());
    }
    let title = clean.chars().take(120).collect::<String>();
    store_write!(state, [id], |db| {
        let changed = db.execute(
            "UPDATE conversations SET title=?2, title_source='auto' WHERE id=?1 AND title_source='none'",
            params![id, title],
        )?;
        if changed > 0 {
            touch(db, id)?;
        }
        Ok(())
    })
}
