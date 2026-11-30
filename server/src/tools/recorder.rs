//! The single persistence coordinator for calls, regardless of owner.
use crate::{
    connections,
    conversations::{self, ToolCallRecord},
    state::AppState,
    tools::ProducedResult,
};
use anyhow::Result;

pub(crate) enum CallRecorder<'a> {
    Thread {
        id: &'a str,
        thread: &'a str,
        pending: Option<&'a connections::PendingStart>,
    },
    Conversation {
        conversation: &'a str,
        call: &'a ToolCallRecord,
    },
}

impl CallRecorder<'_> {
    pub fn start(&self, state: &AppState) -> Result<()> {
        match self {
            Self::Thread {
                thread, pending, ..
            } => connections::insert_start(state, thread, pending.expect("prepared call start")),
            Self::Conversation { call, .. } => conversations::start_tool_call(state, &call.id),
        }
    }

    /// One result validation and attachment snapshot path for both owners.
    pub fn finish(
        &self,
        state: &AppState,
        produced: ProducedResult,
        duration_ms: i64,
    ) -> Result<connections::PreparedResult> {
        let id = match self {
            Self::Thread { id, .. } => *id,
            Self::Conversation { call, .. } => &call.id,
        };
        let prepared =
            connections::prepare_result(state, id, produced.result, &produced.attachments);
        clean_staging(&produced.attachments);
        let prepared = prepared?;
        match self {
            Self::Thread { .. } => connections::finish_prepared(state, id, prepared),
            Self::Conversation { conversation, call } => {
                let prepared =
                    conversations::finish_prepared_tool_call(state, id, prepared, duration_ms)?;
                conversations::events::tool_finished(state, conversation, call);
                Ok(prepared)
            }
        }
    }
}

pub(crate) fn clean_staging(slots: &[crate::tools::AttachmentSlot]) {
    for slot in slots {
        if let Some(directory) = &slot.staging {
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}
