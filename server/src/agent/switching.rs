//! Request-local compaction for a switch to a smaller model. Nothing is
//! committed until the summary, model switch and submitted message can commit together.
use super::*;
use crate::providers::types::{ContentPart, Message, ModelEvent, ModelRequest, Role};
use anyhow::{bail, Context};
use futures_util::StreamExt;

pub(crate) fn estimate(system: &str, messages: &[Message]) -> usize {
    let mut bytes = system.len();
    let mut images = 0;
    for message in messages {
        for part in &message.parts {
            match part {
                ContentPart::Image { .. } => images += 1,
                ContentPart::Text { text } => bytes += text.len(),
                ContentPart::ToolResult { content, .. } => bytes += content.len(),
                ContentPart::ToolCall { args, name, .. } => {
                    bytes += args.to_string().len() + name.len()
                }
                ContentPart::ProviderState { data } => bytes += provider_state_bytes(data),
                // Reasoning without provider state (DeepSeek's, say) is
                // shown to the reader but never sent back to the model.
                ContentPart::Reasoning { opaque, .. } if opaque.is_null() => {}
                ContentPart::Reasoning { text, opaque } => {
                    bytes += text.as_ref().map_or(0, String::len) + opaque.to_string().len()
                }
            }
        }
    }
    bytes.div_ceil(3) + images * 2048 + messages.len() * 16
}

/// Counts only what `ProviderState` adds beyond Squire's canonical parts.
/// Rig serializes the full `AssistantMessage` (text, tool calls, reasoning,
/// and provider-native copies); counting raw JSON bytes double-counts text,
/// triple-counts tool calls, and inflates DeepSeek/Responses reasoning by >2×.
fn provider_state_bytes(data: &Value) -> usize {
    let Some(items) = data.get("content").and_then(Value::as_array) else {
        return data.to_string().len();
    };
    items
        .iter()
        .map(|item| match item.get("type").and_then(Value::as_str) {
            Some("text" | "toolcall") => 0,
            Some("reasoning") => item.get("text").and_then(Value::as_str).map_or(0, str::len),
            _ => item.to_string().len(),
        })
        .sum()
}

fn input_cost(
    text: &str,
    attachments: &[conversations::remember::NewAttachment],
    vision: bool,
) -> usize {
    text.len().div_ceil(3)
        + attachments
            .iter()
            .map(|attachment| attachment_cost(&attachment.mime_type, attachment.data.len(), vision))
            .sum::<usize>()
}

fn attachment_cost(mime: &str, bytes: usize, vision: bool) -> usize {
    if mime.starts_with("image/") && vision {
        2048
    } else if conversations::is_text_like(mime) {
        bytes.min(400_000).div_ceil(3) + 128
    } else {
        128
    }
}

pub(super) fn queued_cost(state: &AppState, id: &str, vision: bool) -> Result<usize> {
    Ok(conversations::queued(state, id)?
        .into_iter()
        .map(|message| {
            let attachments: usize = message
                .attachments
                .iter()
                .map(|attachment| attachment_cost(&attachment.mime_type, attachment.bytes, vision))
                .sum();
            estimate(
                "",
                &[Message {
                    role: Role::User,
                    parts: message.parts,
                }],
            ) + attachments
        })
        .sum())
}

// Reserve a practical response budget, not the provider's maximum possible
// generation. Some long-context models advertise hundreds of thousands of
// output tokens; subtracting all of those from every input needlessly forces
// compaction long before the actual context window is approached.
const RESPONSE_TOKEN_RESERVE: u32 = 32_768;

pub(crate) fn budget(
    state: &AppState,
    target: &ModelRef,
    text: &str,
    attachments: &[conversations::remember::NewAttachment],
) -> Result<usize> {
    let metadata = budget_metadata(state, target)?;
    let tools = if metadata.tools {
        tools::specs_estimated_tokens()
    } else {
        0
    };
    let overhead = tools + input_cost(text, attachments, metadata.vision) + 256;
    let reserve = metadata
        .max_output
        .min(RESPONSE_TOKEN_RESERVE)
        .min(metadata.context_window / 4);
    Ok((metadata.context_window.saturating_sub(reserve) as usize).saturating_sub(overhead))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TailPolicy {
    /// Fold the entire active epoch into the summary when even the latest
    /// message would not fit alongside the system prompt (safe when a new user
    /// message is about to open the next epoch, or for an idle branch).
    DropIfNeeded,
    /// Keep at least the latest message in the new epoch (needed when
    /// compacting mid-run with no user message joining, or for speculative
    /// background compaction).
    KeepLatest,
}

pub(crate) fn fits(
    state: &AppState,
    id: &str,
    target: &ModelRef,
    text: &str,
    attachments: &[conversations::remember::NewAttachment],
) -> Result<bool> {
    let conversation = conversations::get(state, id)?.ok_or(StoreError::NotFound)?;
    if conversation.current_model.is_none() {
        return Ok(estimate(&context::system_prompt(state, text)?, &[])
            <= budget(state, target, text, attachments)?);
    }
    let metadata = state.agent.metadata(target)?;
    // Sizing only: a tool call still running must not fail the check, or a
    // message sent while Squire works could never be queued.
    let context = conversations::estimate_context(state, id, Some(target), metadata.vision, 0)?;
    Ok(estimate(&context.system_prompt, &context.messages)
        + queued_cost(state, id, metadata.vision)?
        <= budget(state, target, text, attachments)?)
}

pub(crate) async fn prepare(
    state: &AppState,
    id: &str,
    target: &ModelRef,
    text: &str,
    attachments: &[conversations::remember::NewAttachment],
    cancel: &CancellationToken,
    tail_policy: TailPolicy,
) -> Result<conversations::remember::PreparedCompaction> {
    let conversation = conversations::get(state, id)?.ok_or(StoreError::NotFound)?;
    let current = conversation
        .current_model
        .context("Conversation has no current model")?;
    let metadata = budget_metadata(state, &current)?;
    let context =
        conversations::active_context_for_model(state, id, Some(&current), metadata.vision)?;
    let stored = conversations::context_messages(state, id)?;
    let last = stored.last().context("Conversation has no messages")?;
    let expected_seq = last.seq.context("Message has no sequence")?;
    let epoch = last.epoch_id.clone().context("Message has no epoch")?;
    // The context and the stored rows are separate reads, and a background
    // compaction runs while the conversation can still grow. If a message
    // landed between them, the cut below would drop the messages before it
    // from both the summary and the kept tail.
    anyhow::ensure!(
        context.last_seq == expected_seq,
        "Conversation changed while compaction was being prepared"
    );
    let target_budget = budget(state, target, text, attachments)?.saturating_sub(queued_cost(
        state,
        id,
        state.agent.metadata(target)?.vision,
    )?);
    let prompt_tokens = context.system_prompt.len().div_ceil(3);
    let active_messages: Vec<_> = stored
        .iter()
        .filter(|message| message.epoch_id.as_deref() == Some(&epoch))
        .collect();
    anyhow::ensure!(
        !active_messages.is_empty() && !context.messages.is_empty(),
        "Nothing in the active epoch to compact"
    );
    if tail_policy == TailPolicy::KeepLatest && active_messages.len() <= 1 {
        bail!("Nothing in the active epoch to compact");
    }
    let last_user = active_messages
        .iter()
        .rposition(|message| message.role == Role::User)
        .unwrap_or(active_messages.len() - 1);
    let mut tail_index = context
        .messages
        .iter()
        .rposition(|message| {
            message.role == Role::User
                && message
                    .parts
                    .iter()
                    .any(|part| matches!(part, ContentPart::Text { .. }))
        })
        .unwrap_or(context.messages.len() - 1);
    let mut cut_seq = if last_user > 0 {
        active_messages[last_user - 1]
            .seq
            .context("Message has no sequence")?
    } else {
        expected_seq - 1
    };
    // Preserve the recent exchange when it fits; otherwise retain the latest
    // complete atomic message. Tool calls and results are one Message here.
    if last_user == 0 || estimate("", &context.messages[tail_index..]) > target_budget / 2 {
        tail_index = context
            .messages
            .iter()
            .rposition(|message| {
                message.role == last.role
                    && !message
                        .parts
                        .iter()
                        .all(|part| matches!(part, ContentPart::Image { .. }))
            })
            .context("No exact tail")?;
        cut_seq = expected_seq - 1;
    }
    let mut tail_tokens = estimate("", &context.messages[tail_index..]);
    if tail_policy == TailPolicy::DropIfNeeded
        && (active_messages.len() == 1
            || cut_seq < 1
            || prompt_tokens + tail_tokens + 512 > target_budget)
    {
        cut_seq = expected_seq;
        tail_index = context.messages.len();
        tail_tokens = 0;
    }
    if cut_seq < 1 || tail_index == 0 {
        bail!("Nothing in the active epoch to compact");
    }
    let summary_budget = target_budget.saturating_sub(prompt_tokens + tail_tokens + 128);
    let prefix = context.messages[..tail_index].to_vec();
    let mut summary_prompt = concat!(
        "Summarize this conversation for continued work. ",
        "Preserve the objective, progress, decisions, constraints, important state, ",
        "outstanding work, relevant errors, ",
        "and identities of any running background jobs. ",
        "Do not perform actions. ",
        "Return only a concise portable summary with those section names where relevant.",
    )
    .to_string();
    if summary_budget < 4_000 {
        let word_limit = (summary_budget * 3 / 4).max(200);
        summary_prompt.push_str(&format!(
            " Keep the summary concise (around {word_limit} words or fewer)."
        ));
    }
    let tail_message = Message::text(Role::User, summary_prompt);
    // Use the summarizer model's own output limit rather than the target
    // model's remaining input space, so reasoning models do not hit MaxTokens
    // while thinking about a summary for a smaller target model.
    let request = ModelRequest {
        conversation_id: id.into(),
        model: current.model_id.clone(),
        system: context.system_prompt,
        messages: prefix.into_iter().chain([tail_message]).collect(),
        tools: Vec::new(),
        native_options: state.agent.model_prefs(&current)?.native_options,
        max_output_tokens: Some(metadata.max_output),
    };
    let provider = resolve_provider(state, &current)?;
    let mut transient_attempts: usize = 0;
    let (summary, model_call_id) = loop {
        let started = chrono::Utc::now().timestamp_millis();
        let mut usage = None;
        let outcome = async {
            let mut stream = tokio::select! {
                _ = cancel.cancelled() => bail!("Model switch was cancelled"),
                result = provider.stream(request.clone(), cancel.child_token()) => result?,
            };
            let mut summary = String::new();
            let mut complete = false;
            loop {
                let event = tokio::select! {
                    _ = cancel.cancelled() => bail!("Model switch was cancelled"),
                    event = stream.next() => event,
                };
                let Some(event) = event else {
                    break;
                };
                match event? {
                    ModelEvent::TextDelta(text) => summary.push_str(&text),
                    ModelEvent::Usage(reported) => usage = Some(reported),
                    ModelEvent::Done {
                        stop_reason: crate::providers::types::StopReason::EndTurn,
                    } => complete = true,
                    ModelEvent::Done { .. } => bail!("Compaction did not finish successfully"),
                    ModelEvent::ToolCall { .. } => bail!("Compaction returned a tool call"),
                    _ => {}
                }
            }
            if !complete {
                return Err(crate::providers::types::PrematureStreamEnd.into());
            }
            anyhow::ensure!(
                !summary.trim().is_empty(),
                "Compaction returned an empty summary"
            );
            Ok::<_, anyhow::Error>(summary)
        }
        .await;
        let status = if cancel.is_cancelled() {
            "cancelled"
        } else if outcome.is_ok() {
            "completed"
        } else {
            "error"
        };
        let error = outcome.as_ref().err().map(|e| format!("{e:#}"));
        let model_call_id = conversations::record_model_call(
            state,
            id,
            &current,
            "compaction",
            status,
            usage,
            error.as_deref(),
            started,
        )?;
        match outcome {
            Ok(summary) => break (summary, model_call_id),
            Err(error) => {
                let retry = (!cancel.is_cancelled()
                    && transient_attempts < execution::TRANSIENT_RETRIES)
                    .then(|| crate::providers::types::retry_hint(&error))
                    .flatten()
                    .and_then(|hint| execution::retry_delay(transient_attempts + 1, hint));
                if let Some(delay) = retry {
                    transient_attempts += 1;
                    tracing::warn!(
                        conversation = id,
                        attempt = transient_attempts,
                        max_retries = execution::TRANSIENT_RETRIES,
                        delay_ms = delay.as_millis() as u64,
                        error = %format!("{error:#}"),
                        "Transient compaction error; retrying",
                    );
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => bail!("Model switch was cancelled"),
                        _ = tokio::time::sleep(delay) => {}
                    }
                    continue;
                }
                return Err(error);
            }
        }
    };
    Ok(conversations::remember::PreparedCompaction {
        epoch_id: epoch,
        expected_seq,
        cut_seq,
        summary,
        model: current,
        model_call_id,
    })
}

/// Releases a pending switch if the HTTP request is abandoned while awaiting
/// the summary. Without this guard a dropped request leaves an in-memory
/// execution and compacting indicator behind indefinitely, so even Stop
/// cannot make the Conversation usable again.
pub(super) struct PendingSwitch<'a> {
    pub(super) state: &'a AppState,
    pub(super) id: &'a str,
    pub(super) finished: bool,
}

impl Drop for PendingSwitch<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.state.agent.release(self.id);
            events::compaction_updated(self.state, self.id, "cancelled", None);
        }
    }
}

pub(super) async fn take_or_prepare(
    state: &AppState,
    id: &str,
    target: &ModelRef,
    text: &str,
    attachments: &[conversations::remember::NewAttachment],
    cancel: &CancellationToken,
    tail_policy: TailPolicy,
) -> Result<conversations::remember::PreparedCompaction> {
    if let Some(prepared) =
        background_compaction::take(state, id, target, text, attachments, cancel).await
    {
        return Ok(prepared);
    }
    prepare(state, id, target, text, attachments, cancel, tail_policy).await
}

/// Prepares a compaction summary during an active execution, reusing a ready
/// background compaction when valid. Emits `compaction.updated("running")`
/// while preparing. On success, leaves the indicator running until the caller
/// commits and emits `"completed"` (or `"cancelled"` if skipped). On failure,
/// logs and returns `Ok(None)` so execution continues seamlessly without a
/// compaction error; returns `Err(Interrupt::Stopped)` if cancelled.
pub(super) async fn prepare_for_run(
    state: &AppState,
    id: &str,
    model: &ModelRef,
    cancel: &CancellationToken,
    tail_policy: TailPolicy,
) -> Result<Option<conversations::remember::PreparedCompaction>> {
    struct IndicatorGuard<'a> {
        state: &'a AppState,
        id: &'a str,
        keep_running: bool,
    }
    impl Drop for IndicatorGuard<'_> {
        fn drop(&mut self) {
            if !self.keep_running {
                events::compaction_updated(self.state, self.id, "cancelled", None);
            }
        }
    }
    if tail_policy == TailPolicy::KeepLatest {
        let stored = conversations::context_messages(state, id)?;
        let active_count = stored
            .last()
            .and_then(|last| last.epoch_id.as_deref())
            .map(|epoch| {
                stored
                    .iter()
                    .filter(|message| message.epoch_id.as_deref() == Some(epoch))
                    .count()
            })
            .unwrap_or(0);
        if active_count <= 1 {
            return Ok(None);
        }
    }
    let mut guard = IndicatorGuard {
        state,
        id,
        keep_running: false,
    };
    events::compaction_updated(state, id, "running", None);
    let prepared = take_or_prepare(state, id, model, "", &[], cancel, tail_policy).await;
    if cancel.is_cancelled() {
        return Err(execution::Interrupt::Stopped.into());
    }
    match prepared {
        Ok(prepared) => {
            guard.keep_running = true;
            Ok(Some(prepared))
        }
        Err(error) => {
            tracing::warn!(
                conversation = id,
                %error,
                "Automatic compaction failed during execution; continuing without compacting"
            );
            Ok(None)
        }
    }
}

/// HTTP sends await target-sized compaction when needed. Same-model active sends
/// always enqueue immediately; compaction runs automatically when the queue is
/// appended to the active epoch.
pub async fn send_with_switch(
    state: &AppState,
    id: &str,
    text: &str,
    requested: Option<ModelRef>,
    options: Value,
    attachments: &[conversations::remember::NewAttachment],
    client_message_id: Option<&str>,
) -> Result<StoredMessage> {
    if text.trim().is_empty() && attachments.is_empty() {
        return Err(AgentError::EmptyMessage.into());
    }
    anyhow::ensure!(
        options.is_null() || options.is_object(),
        "Native options must be a JSON object"
    );
    // A retried send returns the Message the first attempt stored or queued.
    if let Some(client_message_id) = client_message_id {
        if let Some(existing) = conversations::find_by_client_id(state, id, client_message_id)? {
            return Ok(existing);
        }
    }
    let conversation = conversations::get(state, id)?.ok_or(StoreError::NotFound)?;
    let target = requested
        .clone()
        .or(conversation.current_model.clone())
        .or_else(|| state.agent.default_model())
        .ok_or(AgentError::NoModelConfigured)?;
    resolve_provider(state, &target)?;
    anyhow::ensure!(!target.model_id.trim().is_empty(), "Model ID is required");
    let current_is_acp = conversation
        .current_model
        .as_ref()
        .is_some_and(|m| state.agent.is_acp_profile(&m.profile_id));
    let target_is_acp = current_is_acp || state.agent.is_acp_profile(&target.profile_id);
    if target_is_acp {
        if conversation
            .current_model
            .as_ref()
            .is_some_and(|m| m.profile_id != target.profile_id)
        {
            return Err(AgentError::AcpProviderSwitch.into());
        }
        state.acp.ensure_ready(state, &target.profile_id)?;
    }
    // ACP keeps its own context; active runs enqueue; empty chats have nothing to compact.
    if target_is_acp
        || state.agent.is_active(id)
        || conversation.current_model.is_none()
        || fits(state, id, &target, text, attachments)?
    {
        return send_prepared(
            state,
            id,
            text,
            requested,
            options,
            attachments,
            client_message_id,
            None,
            None,
        );
    }
    let handle = {
        let mut activity = state.agent.activity.lock().expect("agent activity");
        activity.ensure_idle(id)?;
        let handle = ExecutionHandle::new();
        activity.switching.insert(id.into());
        activity.executions.insert(id.into(), handle.clone());
        handle
    };
    let mut pending = PendingSwitch {
        state,
        id,
        finished: false,
    };
    events::compaction_updated(state, id, "running", None);
    let prepared = take_or_prepare(
        state,
        id,
        &target,
        text,
        attachments,
        &handle.cancel,
        TailPolicy::DropIfNeeded,
    )
    .await;
    let (compacted, result) = if handle.cancel.is_cancelled() {
        (false, Err(anyhow::anyhow!("Model switch was cancelled")))
    } else {
        let compaction = prepared
            .inspect_err(|error| {
                tracing::warn!(
                    conversation = id,
                    %error,
                    "Automatic compaction failed before send; continuing without compacting"
                );
            })
            .ok();
        (
            compaction.is_some(),
            send_prepared(
                state,
                id,
                text,
                Some(target),
                options,
                attachments,
                client_message_id,
                compaction.as_ref(),
                Some(handle),
            ),
        )
    };
    if result.is_err() {
        state.agent.release(id);
    }
    let status = if result.is_ok() && compacted {
        "completed"
    } else {
        "cancelled"
    };
    events::compaction_updated(state, id, status, None);
    pending.finished = true;
    result
}

/// Reconstructed branch history may be larger than its inherited current model.
/// Compact only the new branch, reserving it until the summary is committed.
pub fn branch_with_compaction(
    state: &AppState,
    id: &str,
    mid: &str,
) -> Result<conversations::Conversation> {
    if crate::acp::store::is_acp_conversation(&state.store, id)? {
        return Err(AgentError::AcpRewrite.into());
    }
    // Preflight everything that can fail without a branch id: unknown
    // profile, missing metadata, or missing parent. The branch inherits its
    // model from the parent, so these checks are identical before creation.
    let target = {
        let parent = conversations::get(state, id)?.ok_or(StoreError::NotFound)?;
        match parent.current_model.clone() {
            None => None,
            Some(target) => {
                state.agent.metadata(&target)?;
                resolve_provider(state, &target)?;
                Some(target)
            }
        }
    };
    let branch = super::branch_message(state, id, mid)?;
    let Some(target) = target else {
        return Ok(branch);
    };
    // Any synchronous failure after this point must not leave an orphan
    // branch behind: clean it up before returning the error. Asynchronous
    // compaction errors remain on the branch itself (Error status), which is
    // the intentional recoverable path.
    let branch_id = branch.id.clone();
    let cleanup = |error: anyhow::Error| -> anyhow::Error {
        if let Err(cleanup_error) = conversations::delete(state, &branch_id) {
            tracing::error!(
                "Failed to clean up branch {branch_id} after error {error:#}: {cleanup_error:#}"
            );
        }
        error
    };
    if fits(state, &branch.id, &target, "", &[]).map_err(cleanup)? {
        return Ok(branch);
    }
    let handle = {
        let mut activity = state.agent.activity.lock().expect("agent activity");
        if activity.deleting.contains(&branch.id) || activity.executions.contains_key(&branch.id) {
            return Err(cleanup(StoreError::Busy.into()));
        }
        let running = conversations::ExecutionStatus::Running;
        conversations::set_execution(state, &branch.id, running, None).map_err(cleanup)?;
        let handle = ExecutionHandle::new();
        activity.switching.insert(branch.id.clone());
        activity
            .executions
            .insert(branch.id.clone(), handle.clone());
        handle
    };
    events::conversation_updated(state, &branch.id);
    events::compaction_updated(state, &branch.id, "running", None);
    let branch = match conversations::get(state, &branch.id)? {
        Some(branch) => branch,
        None => return Err(cleanup(StoreError::NotFound.into())),
    };
    let state = state.clone();
    let branch_id = branch.id.clone();
    tokio::spawn(async move {
        let result = async {
            let prepared = prepare(
                &state,
                &branch_id,
                &target,
                "",
                &[],
                &handle.cancel,
                TailPolicy::DropIfNeeded,
            )
            .await?;
            anyhow::ensure!(
                !handle.cancel.is_cancelled(),
                "Branch compaction was cancelled"
            );
            conversations::remember::finish_branch_compaction(&state, &branch_id, &prepared)
        }
        .await;
        if let Err(error) = &result {
            if !handle.cancel.is_cancelled() {
                tracing::warn!(
                    conversation = branch_id,
                    %error,
                    "Branch compaction failed; leaving branch idle"
                );
            }
            if let Err(checkpoint_error) = conversations::set_execution(
                &state,
                &branch_id,
                conversations::ExecutionStatus::Idle,
                None,
            ) {
                tracing::error!("Failed to clear branch compaction status: {checkpoint_error:#}");
            }
        }
        state.agent.release(&branch_id);
        events::transcript_replaced(&state, &branch_id);
        match result {
            Ok(()) => events::compaction_updated(&state, &branch_id, "completed", None),
            Err(_) => events::compaction_updated(&state, &branch_id, "cancelled", None),
        }
    });
    Ok(branch)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{setup_model, StaticProvider};
    use super::*;
    use crate::providers::types::{ModelProvider, ModelStream, StopReason};
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn estimate_ignores_rig_provider_state_duplicates() {
        let reasoning = "r".repeat(9_000);
        let answer = "a".repeat(3_000);
        let args = json!({ "command": "x".repeat(6_000) });

        let without_state = vec![Message {
            role: Role::Assistant,
            parts: vec![
                ContentPart::Text {
                    text: answer.clone(),
                },
                ContentPart::ToolCall {
                    id: "call_1".into(),
                    name: "shell".into(),
                    args: args.clone(),
                },
            ],
        }];

        let with_rig_state = vec![Message {
            role: Role::Assistant,
            parts: vec![
                ContentPart::Reasoning {
                    opaque: Value::Null,
                    text: Some(reasoning.clone()),
                },
                ContentPart::ProviderState {
                    data: json!({
                        "origin": { "api": "openai.chat", "provider": "deepseek" },
                        "content": [
                            {
                                "type": "reasoning",
                                "text": reasoning,
                                "native": { "reasoning_content": reasoning }
                            },
                            {
                                "type": "text",
                                "text": answer,
                                "native": { "text": answer }
                            },
                            {
                                "type": "toolcall",
                                "id": { "provider": "call_1" },
                                "function": { "name": "shell", "arguments": args },
                                "native": { "item": { "id": "call_1", "function": { "name": "shell", "arguments": args.to_string() } } }
                            }
                        ]
                    }),
                },
                ContentPart::Text { text: answer },
                ContentPart::ToolCall {
                    id: "call_1".into(),
                    name: "shell".into(),
                    args,
                },
            ],
        }];

        let base = estimate("", &without_state);
        let with_state = estimate("", &with_rig_state);
        // Should add only the single copy of reasoning text (9_000 / 3 = 3_000 tokens),
        // not duplicated text, tool calls, or `native` blobs.
        assert_eq!(with_state - base, 3_000);

        // OpenAI Responses encrypted reasoning has empty `text` and a large `native` blob.
        let encrypted_state = vec![Message {
            role: Role::Assistant,
            parts: vec![
                ContentPart::ProviderState {
                    data: json!({
                        "origin": { "api": "openai.responses" },
                        "content": [
                            {
                                "type": "reasoning",
                                "text": "",
                                "native": { "encrypted_content": "e".repeat(60_000) }
                            }
                        ]
                    }),
                },
                ContentPart::Text { text: "ok".into() },
            ],
        }];
        assert!(estimate("", &encrypted_state) < 100);
    }

    #[tokio::test]
    async fn budget_caps_response_reserve_for_small_context_windows() {
        let (_dir, state) = crate::state::test_state();
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(StaticProvider {
            calls,
            reply: "ok".into(),
        });
        // Model whose max_output is nearly its entire context window.
        let small = setup_model(&state, "small-prof", "tiny-32k", 32_768, 30_000, provider);
        let available = budget(&state, &small, "hi", &[]).expect("budget");
        // Reserve must be capped at 25% (8_192), leaving ~24k tokens instead of ~2.5k.
        assert!(available > 20_000, "expected >20k budget, got {available}");
    }

    #[tokio::test]
    async fn active_run_queues_over_budget_and_send_now_compacts_seamlessly() {
        let (_dir, state) = crate::state::test_state();
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(StaticProvider {
            calls: calls.clone(),
            reply: "Compacted summary of earlier work.".into(),
        });
        let model = setup_model(&state, "test-prof", "small-model", 10_000, 4_000, provider);

        let conv = conversations::create(&state).expect("create");
        let big = "word ".repeat(8_000); // ~13k tokens, well above 10k window
        conversations::begin_turn_with_compaction(
            &state,
            &conv.id,
            &big,
            &model,
            &Value::Null,
            &[],
            None,
            None,
            || Ok("sys".into()),
        )
        .expect("begin first turn");
        let call_id = conversations::record_model_call(
            &state,
            &conv.id,
            &model,
            "chat",
            "completed",
            None,
            None,
            0,
        )
        .expect("record call");
        conversations::append_assistant(
            &state,
            &conv.id,
            &model,
            &[ContentPart::Text { text: big.clone() }],
            None,
            &[],
            call_id,
        )
        .expect("append assistant");

        // Simulate an active execution so the follow-up message must enqueue.
        let handle = ExecutionHandle::new();
        state
            .agent
            .activity
            .lock()
            .unwrap()
            .executions
            .insert(conv.id.clone(), handle);

        // Sending while active must enqueue without any ContextTooLarge error,
        // even though the conversation is already over budget.
        let queued = send_with_switch(
            &state,
            &conv.id,
            "follow up while running",
            None,
            Value::Null,
            &[],
            None,
        )
        .await
        .expect("queueing over-budget message while running must succeed");
        assert!(queued.id.starts_with('q'));

        // Release the simulated active run and mark idle, then trigger idle send_now.
        state.agent.release(&conv.id);
        conversations::set_execution(&state, &conv.id, conversations::ExecutionStatus::Idle, None)
            .expect("idle");

        send_now(&state, &conv.id)
            .await
            .expect("idle send_now must compact seamlessly instead of throwing ContextTooLarge");

        // Wait for the spawned execution to finish cleanly.
        for _ in 0..100 {
            if !state.agent.is_active(&conv.id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let after = conversations::get(&state, &conv.id)
            .expect("get")
            .expect("exists");
        assert_eq!(after.execution_status, conversations::ExecutionStatus::Idle);
        assert!(after.execution_error.is_none());
        // Compaction opened a new epoch AND the follow-up turn ran (at least 2 model calls).
        assert!(calls.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn switching_from_large_to_tiny_model_compacts_entire_epoch_seamlessly() {
        let (_dir, state) = crate::state::test_state();
        let calls = Arc::new(AtomicUsize::new(0));
        let provider = Arc::new(StaticProvider {
            calls: calls.clone(),
            reply: "Concise summary.".into(),
        });
        let large = setup_model(
            &state,
            "large-prof",
            "large-model",
            200_000,
            16_000,
            provider.clone(),
        );
        let tiny = setup_model(&state, "tiny-prof", "tiny-model", 4_000, 2_000, provider);

        let conv = conversations::create(&state).expect("create");
        let huge = "detail ".repeat(12_000); // ~28k tokens: fits large, way bigger than tiny
        conversations::begin_turn_with_compaction(
            &state,
            &conv.id,
            &huge,
            &large,
            &Value::Null,
            &[],
            None,
            None,
            || Ok("sys".into()),
        )
        .expect("begin");
        let call_id = conversations::record_model_call(
            &state,
            &conv.id,
            &large,
            "chat",
            "completed",
            None,
            None,
            0,
        )
        .expect("record call");
        conversations::append_assistant(
            &state,
            &conv.id,
            &large,
            &[ContentPart::Text { text: huge }],
            None,
            &[],
            call_id,
        )
        .expect("append assistant");
        conversations::set_execution(&state, &conv.id, conversations::ExecutionStatus::Idle, None)
            .expect("idle");

        // Switch from the large model to the tiny model: must fold the entire
        // epoch into a summary and succeed with zero errors.
        let sent = send_with_switch(
            &state,
            &conv.id,
            "continue on the small model",
            Some(tiny.clone()),
            Value::Null,
            &[],
            None,
        )
        .await
        .expect("switching to tiny model must compact seamlessly");
        assert!(!sent.id.starts_with('q'));

        for _ in 0..100 {
            if !state.agent.is_active(&conv.id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let after = conversations::get(&state, &conv.id)
            .expect("get")
            .expect("exists");
        assert_eq!(after.current_model, Some(tiny));
        assert_eq!(after.execution_status, conversations::ExecutionStatus::Idle);
        assert!(after.execution_error.is_none());
        assert!(calls.load(Ordering::SeqCst) >= 2);
    }

    #[tokio::test]
    async fn end_of_turn_queue_drain_compacts_automatically_without_error() {
        let (_dir, state) = crate::state::test_state();
        let calls = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Notify::new());
        let started = Arc::new(tokio::sync::Notify::new());

        struct GatedProvider {
            calls: Arc<AtomicUsize>,
            gate: Arc<tokio::sync::Notify>,
            started: Arc<tokio::sync::Notify>,
        }

        #[async_trait]
        impl ModelProvider for GatedProvider {
            async fn stream(
                &self,
                _request: ModelRequest,
                _cancel: CancellationToken,
            ) -> Result<ModelStream> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    self.started.notify_one();
                    self.gate.notified().await;
                }
                let text = if n == 0 {
                    // First reply is huge so that draining the queued follow-up
                    // exceeds the 10k model window and must trigger compaction.
                    "output ".repeat(7_000)
                } else {
                    "Compacted and answered.".into()
                };
                let stream = futures_util::stream::iter(vec![
                    Ok(ModelEvent::TextDelta(text)),
                    Ok(ModelEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    }),
                ]);
                Ok(Box::pin(stream))
            }

            async fn list_models(&self) -> Result<Vec<String>> {
                Ok(vec![])
            }
        }

        let provider = Arc::new(GatedProvider {
            calls: calls.clone(),
            gate: gate.clone(),
            started: started.clone(),
        });
        let model = setup_model(
            &state,
            "gated-prof",
            "compact-model",
            10_000,
            4_000,
            provider,
        );

        let conv_id = create_and_send(
            &state,
            "first turn",
            Some(model.clone()),
            Value::Null,
            &[],
            None,
        )
        .expect("create_and_send");

        started.notified().await;

        // Queue a large follow-up while the first turn is actively running.
        let queued = send_with_switch(
            &state,
            &conv_id,
            &"queued ".repeat(4_000),
            None,
            Value::Null,
            &[],
            None,
        )
        .await
        .expect("queueing while running must succeed");
        assert!(queued.id.starts_with('q'));

        // Let the first turn finish; execution::run should automatically compact
        // before draining the queued message into the next turn.
        gate.notify_one();

        for _ in 0..150 {
            if !state.agent.is_active(&conv_id) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let after = conversations::get(&state, &conv_id)
            .expect("get")
            .expect("exists");
        assert_eq!(after.execution_status, conversations::ExecutionStatus::Idle);
        assert!(after.execution_error.is_none());
        assert!(!conversations::has_queued(&state, &conv_id).expect("has_queued"));
        // Call 0 = first turn, Call 1 = compaction summary, Call 2 = drained queued turn.
        assert!(calls.load(Ordering::SeqCst) >= 3);
    }
}
