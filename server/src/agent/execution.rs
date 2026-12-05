//! One execution: model call → tool batch → model call … until the model
//! answers without tool calls (plan 008, "The loop"). Messages queued while
//! a tool call runs join context as soon as that batch ends.
//!
//! Each model response is committed atomically; transient text previews stream
//! independently and never enter history or model context. Tool
//! calls are durable records; their results reach the model as text. Every
//! write here defines execution state, so a storage failure ends the
//! execution with an error rather than being skipped.

use super::{context, finish_or_drain, tools, ExecutionHandle};
use crate::{
    conversations::{
        self, events, Consumed, ExecutionStatus, NewToolCall, StoredMessage, ToolCallRecord,
        ToolCallStatus,
    },
    providers::types::{
        retry_hint, ContentPart, Message, ModelEvent, ModelProvider, ModelRef, PrematureStreamEnd,
        RetryHint, Role, StopReason, Usage,
    },
    state::AppState,
};
use anyhow::{bail, Result};
use futures_util::{future::join_all, StreamExt};
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const SKIPPED_AFTER_FAILURE: &str =
    "Not run: an earlier call in this batch failed, so later calls were skipped.";
const SKIPPED_AFTER_STOP: &str = "Not run: the user stopped Squire before this call started.";
const SKIPPED_FOR_NEW_MESSAGE: &str =
    "Not run: the user sent a new message before this call started.";
const INVALID_ARGUMENTS: &str = "Tool arguments were not valid JSON.";

/// Why model generation was abandoned. Either way the incomplete response is
/// discarded; after `Send now` the queue joins context before the next call.
#[derive(Debug, PartialEq)]
pub(crate) enum Interrupt {
    Stopped,
    Preempted,
}

impl std::fmt::Display for Interrupt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Interrupt::Stopped => "stopped",
            Interrupt::Preempted => "preempted by queued messages",
        })
    }
}

impl std::error::Error for Interrupt {}

fn interrupted(error: &anyhow::Error, kind: Interrupt) -> bool {
    error.downcast_ref() == Some(&kind)
}

struct Step {
    message: StoredMessage,
    stop_reason: StopReason,
    usage: Option<Usage>,
}

struct Finished {
    stop_reason: StopReason,
    usage: Usage,
}

pub(super) async fn run(
    state: AppState,
    conversation_id: String,
    model: ModelRef,
    provider: Arc<dyn ModelProvider>,
    mut native_options: Value,
    handle: ExecutionHandle,
    run: Option<crate::routines::types::RunContext>,
) {
    let id = conversation_id.as_str();
    let mut last_error: Option<String>;
    let mut stopped: bool;
    loop {
        if run.is_none() {
            crate::auto_title::schedule(&state, id);
        }
        let outcome = execute(
            &state,
            id,
            &model,
            provider.clone(),
            &mut native_options,
            &handle,
            run.clone(),
        )
        .await
        .map(|finished| {
            (
                stop_reason_name(&finished.stop_reason).to_string(),
                Some(finished.usage),
            )
        });
        stopped = matches!(&outcome, Err(error) if interrupted(error, Interrupt::Stopped));
        last_error = match &outcome {
            Err(error) if !stopped => Some(format!("{error:#}")),
            _ => None,
        };
        // If the turn finished and queued messages would push past the model's
        // context budget, compact seamlessly before draining them into the next turn.
        let prepared = if outcome.is_ok()
            && !state.agent.is_acp_profile(&model.profile_id)
            && conversations::has_queued(&state, id).unwrap_or(false)
            && !super::switching::fits(&state, id, &model, "", &[]).unwrap_or(true)
        {
            match super::switching::prepare_for_run(
                &state,
                id,
                &model,
                &handle.cancel,
                super::switching::TailPolicy::DropIfNeeded,
            )
            .await
            {
                Ok(prepared) => prepared,
                Err(_) => {
                    // Stopped while compacting before draining the queue: the turn
                    // itself already succeeded, so end it cleanly without draining.
                    if let Ok((stop_reason, usage)) = outcome {
                        let _ =
                            conversations::set_execution(&state, id, ExecutionStatus::Idle, None);
                        state.agent.release(id);
                        events::execution_finished(
                            &state,
                            id,
                            "completed",
                            Some(&stop_reason),
                            usage,
                            None,
                        );
                    }
                    break;
                }
            }
        } else {
            None
        };
        let Some(consumed) = settle_turn_with_compaction(
            &state,
            id,
            &model,
            outcome,
            prepared.as_ref(),
            run.as_ref(),
        ) else {
            break;
        };
        native_options = consumed.native_options;
    }
    crate::routines::dispatch::settle_execution(&state, id, run, stopped, last_error);
}

/// Ends a turn that reported its stop reason and usage, or failed
/// (`Interrupt::Stopped` when the user stopped it). After a completed turn
/// the Conversation goes idle, or its queue drains into the next turn, whose
/// Messages are returned. Squire's own agent and ACP agents both end turns here.
pub(crate) fn settle_turn(
    state: &AppState,
    id: &str,
    model: &ModelRef,
    outcome: Result<(String, Option<Usage>)>,
    run: Option<&crate::routines::types::RunContext>,
) -> Option<Consumed> {
    settle_turn_with_compaction(state, id, model, outcome, None, run)
}

fn settle_turn_with_compaction(
    state: &AppState,
    id: &str,
    model: &ModelRef,
    outcome: Result<(String, Option<Usage>)>,
    compaction: Option<&conversations::remember::PreparedCompaction>,
    run: Option<&crate::routines::types::RunContext>,
) -> Option<Consumed> {
    let drained = outcome.and_then(|finished| {
        finish_or_drain(state, id, model, compaction, run.map(|run| run.run_id))
            .map(|next| (finished, next))
    });
    let (consumed, compacted) = match drained {
        Ok(((stop_reason, usage), Some((consumed, compacted)))) => {
            events::execution_finished(state, id, "completed", Some(&stop_reason), usage, None);
            (Some(consumed), compacted)
        }
        Ok(((stop_reason, usage), None)) => {
            if compaction.is_some() {
                events::compaction_updated(state, id, "cancelled", None);
            }
            events::execution_finished(state, id, "completed", Some(&stop_reason), usage, None);
            (None, false)
        }
        Err(error) => {
            if compaction.is_some() {
                events::compaction_updated(state, id, "cancelled", None);
            }
            if interrupted(&error, Interrupt::Stopped) {
                conclude(state, id, ExecutionStatus::Stopped, None);
            } else {
                conclude(
                    state,
                    id,
                    ExecutionStatus::Error,
                    Some(&format!("{error:#}")),
                );
            }
            (None, false)
        }
    };
    let consumed = consumed?;
    if compaction.is_some() {
        let status = if compacted { "completed" } else { "cancelled" };
        events::compaction_updated(state, id, status, None);
    }
    // Queued Messages drain together into one new execution.
    for message in &consumed.messages {
        events::message_appended(state, id, &message.id, "user");
    }
    events::queue_updated(state, id);
    events::conversation_updated(state, id);
    events::execution_started(state, id, model);
    Some(consumed)
}

/// Records how an execution ended and releases the Conversation. If even
/// that write fails, the client is told the execution failed, with why;
/// restart recovery later marks the stale checkpoint `interrupted`.
fn conclude(state: &AppState, id: &str, status: ExecutionStatus, error: Option<&str>) {
    let persisted = conversations::set_execution(state, id, status, error);
    state.agent.release(id);
    match persisted {
        Ok(()) => {
            let name = match status {
                ExecutionStatus::Stopped => "stopped",
                _ => "error",
            };
            events::execution_finished(state, id, name, None, None, error);
        }
        Err(persist_error) => {
            let message = match error {
                Some(error) => format!("{error}; then failed to record it: {persist_error:#}"),
                None => format!("Failed to record how the execution ended: {persist_error:#}"),
            };
            events::execution_finished(state, id, "error", None, None, Some(&message));
        }
    }
}

fn stop_reason_name(reason: &StopReason) -> &str {
    match reason {
        StopReason::EndTurn => "end_turn",
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
        StopReason::ContentFilter => "content_filter",
        StopReason::Other(other) => other,
    }
}

fn add_usage(total: &mut Usage, step: Option<Usage>) {
    if let Some(step) = step {
        total.input += step.input;
        total.output += step.output;
        total.cached_read += step.cached_read;
        total.cached_write += step.cached_write;
    }
}

/// Consumes the queued Messages into the transcript at a tool boundary,
/// automatically compacting the active epoch first if appending the queue
/// would exceed the model's context budget. Returns `(native_options, compacted)`
/// when messages were consumed, or `None` when nothing was queued.
async fn drain_queue(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    handle: &ExecutionHandle,
) -> Result<Option<(Value, bool)>> {
    handle.reset_send_now();
    if !conversations::has_queued(state, conversation_id)? {
        return Ok(None);
    }
    let prepared = if !super::switching::fits(state, conversation_id, model, "", &[])? {
        super::switching::prepare_for_run(
            state,
            conversation_id,
            model,
            &handle.cancel,
            super::switching::TailPolicy::DropIfNeeded,
        )
        .await?
    } else {
        None
    };
    let (consumed, compacted) = match conversations::consume_queue_with_compaction(
        state,
        conversation_id,
        prepared.as_ref(),
    ) {
        Ok(pair) => pair,
        Err(error) => {
            if prepared.is_some() {
                events::compaction_updated(state, conversation_id, "cancelled", None);
            }
            return Err(error);
        }
    };
    if prepared.is_some() {
        let status = if compacted { "completed" } else { "cancelled" };
        events::compaction_updated(state, conversation_id, status, None);
    }
    if consumed.messages.is_empty() {
        // Removed between the check above and here: nothing joined context.
        return Ok(None);
    }
    for message in &consumed.messages {
        events::message_appended(state, conversation_id, &message.id, "user");
    }
    events::queue_updated(state, conversation_id);
    Ok(Some((consumed.native_options, compacted)))
}

fn load_context(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    vision: bool,
) -> Result<(conversations::ActiveContext, usize)> {
    let ctx = conversations::active_context_for_model(state, conversation_id, Some(model), vision)?;
    let tokens = super::switching::estimate(&ctx.system_prompt, &ctx.messages);
    Ok((ctx, tokens))
}

#[allow(clippy::too_many_arguments)]
async fn execute(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    provider: Arc<dyn ModelProvider>,
    native_options: &mut Value,
    handle: &ExecutionHandle,
    run: Option<crate::routines::types::RunContext>,
) -> Result<Finished> {
    let cancel = &handle.cancel;
    let mut usage = Usage::default();
    let vision = state.agent.metadata(model)?.vision;
    let (mut cached_context, mut context_tokens) =
        load_context(state, conversation_id, model, vision)?;
    let mut compacted_for_seq: Option<i64> = None;
    loop {
        if compacted_for_seq != Some(cached_context.last_seq)
            && context_tokens > super::switching::budget(state, model, "", &[])?
        {
            compacted_for_seq = Some(cached_context.last_seq);
            let prepared = match super::switching::prepare_for_run(
                state,
                conversation_id,
                model,
                cancel,
                super::switching::TailPolicy::KeepLatest,
            )
            .await
            {
                Ok(prepared) => prepared,
                Err(error) => {
                    if !cancel.is_cancelled() {
                        let msg = format!("{error:#}");
                        let _ = conversations::set_compaction_status(
                            state,
                            conversation_id,
                            Some("error"),
                        );
                        events::compaction_updated(state, conversation_id, "error", Some(&msg));
                    }
                    return Err(error);
                }
            };
            if let Some(prepared) = prepared {
                match conversations::commit_compaction(state, conversation_id, &prepared) {
                    Ok(()) => {
                        let _ = conversations::set_compaction_status(state, conversation_id, None);
                        events::compaction_updated(state, conversation_id, "completed", None);
                        (cached_context, context_tokens) =
                            load_context(state, conversation_id, model, vision)?;
                    }
                    Err(error) => {
                        let msg = format!("{error:#}");
                        let _ = conversations::set_compaction_status(
                            state,
                            conversation_id,
                            Some("error"),
                        );
                        events::compaction_updated(state, conversation_id, "error", Some(&msg));
                        return Err(error);
                    }
                }
            }
            if handle.send_now_token().is_cancelled() {
                drain_and_refresh(
                    state,
                    conversation_id,
                    model,
                    vision,
                    handle,
                    native_options,
                    false,
                    &mut cached_context,
                    &mut context_tokens,
                    &mut compacted_for_seq,
                )
                .await?;
            }
        }
        let send_now = handle.send_now_token();
        let step = match model_step(
            state,
            conversation_id,
            model,
            provider.clone(),
            native_options.clone(),
            cancel,
            &send_now,
            &cached_context,
        )
        .await
        {
            Ok(step) => step,
            Err(error) if interrupted(&error, Interrupt::Preempted) => {
                drain_and_refresh(
                    state,
                    conversation_id,
                    model,
                    vision,
                    handle,
                    native_options,
                    true,
                    &mut cached_context,
                    &mut context_tokens,
                    &mut compacted_for_seq,
                )
                .await?;
                continue;
            }
            Err(error) => return Err(error),
        };
        add_usage(&mut usage, step.usage);
        events::message_appended(state, conversation_id, &step.message.id, "assistant");
        if step.message.tool_calls.is_empty() {
            let latest = Message {
                role: Role::Assistant,
                parts: step.message.parts.clone(),
            };
            super::background_compaction::schedule(
                state,
                conversation_id,
                model,
                context_tokens + super::switching::estimate("", &[latest]),
            );
            return Ok(Finished {
                stop_reason: step.stop_reason,
                usage,
            });
        }
        run_batch(
            state,
            conversation_id,
            &step.message.tool_calls,
            cancel,
            &send_now,
            run.clone(),
        )
        .await?;
        events::conversation_updated(state, conversation_id);
        if cancel.is_cancelled() {
            return Err(Interrupt::Stopped.into());
        }
        // Whatever was queued while this batch ran joins context now, before
        // the next model call, rather than waiting for the turn to end.
        drain_and_refresh(
            state,
            conversation_id,
            model,
            vision,
            handle,
            native_options,
            true,
            &mut cached_context,
            &mut context_tokens,
            &mut compacted_for_seq,
        )
        .await?;
        super::background_compaction::schedule(state, conversation_id, model, context_tokens);
    }
}

#[allow(clippy::too_many_arguments)]
async fn drain_and_refresh(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    vision: bool,
    handle: &ExecutionHandle,
    native_options: &mut Value,
    always_refresh: bool,
    cached_context: &mut conversations::ActiveContext,
    context_tokens: &mut usize,
    compacted_for_seq: &mut Option<i64>,
) -> Result<()> {
    let drained = drain_queue(state, conversation_id, model, handle).await?;
    let reloaded = if let Some((options, compacted)) = drained {
        *native_options = options;
        compacted
    } else if !always_refresh {
        return Ok(());
    } else {
        false
    };
    if reloaded {
        (*cached_context, *context_tokens) = load_context(state, conversation_id, model, vision)?;
        *compacted_for_seq = None;
    } else {
        let prev_len = cached_context.messages.len();
        let recut = conversations::refresh_context(
            state,
            conversation_id,
            Some(model),
            vision,
            cached_context,
        )?;
        if recut {
            *context_tokens =
                super::switching::estimate(&cached_context.system_prompt, &cached_context.messages);
        } else {
            *context_tokens += super::switching::estimate("", &cached_context.messages[prev_len..]);
        }
    }
    Ok(())
}

struct Response {
    text: String,
    reasoning: String,
    reasoning_items: Vec<ContentPart>,
    provider_state: Option<Value>,
    usage: Option<Usage>,
    calls: Vec<(String, String, Value)>,
    stop_reason: StopReason,
}

/// Collects the provider response, forwarding reasoning deltas immediately.
/// Only a complete response is persisted; Stop, `Send now` and failures discard it.
async fn collect_response(
    provider: Arc<dyn ModelProvider>,
    request: crate::providers::types::ModelRequest,
    state: &AppState,
    conversation_id: &str,
    cancel: &CancellationToken,
    send_now: &CancellationToken,
    reported_usage: &mut Option<Usage>,
) -> Result<Response> {
    let mut stream = tokio::select! {
        _ = cancel.cancelled() => return Err(Interrupt::Stopped.into()),
        _ = send_now.cancelled() => return Err(Interrupt::Preempted.into()),
        stream = provider.stream(request, cancel.clone()) => match stream {
            Ok(stream) => stream,
            Err(_) if cancel.is_cancelled() => return Err(Interrupt::Stopped.into()),
            Err(error) => return Err(error),
        },
    };
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut reasoning_items = Vec::new();
    let mut provider_state = None;
    let mut calls = Vec::new();
    let stop_reason = loop {
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Interrupt::Stopped.into()),
            _ = send_now.cancelled() => return Err(Interrupt::Preempted.into()),
            next = stream.next() => next,
        };
        match next {
            Some(Ok(ModelEvent::TextDelta(delta))) => text.push_str(&delta),
            Some(Ok(ModelEvent::ReasoningDelta(delta))) => {
                reasoning.push_str(&delta);
                events::reasoning_delta(state, conversation_id, &delta);
            }
            Some(Ok(ModelEvent::ReasoningItem { opaque, text })) => {
                reasoning_items.push(ContentPart::Reasoning { opaque, text });
            }
            Some(Ok(ModelEvent::ProviderState(data))) => provider_state = Some(data),
            Some(Ok(ModelEvent::Usage(reported))) => *reported_usage = Some(reported),
            Some(Ok(ModelEvent::ToolCall { id, name, args })) => calls.push((id, name, args)),
            Some(Ok(ModelEvent::Done { stop_reason })) => break stop_reason,
            Some(Err(error)) => return Err(error),
            None => return Err(PrematureStreamEnd.into()),
        }
    };
    Ok(Response {
        text,
        reasoning,
        reasoning_items,
        provider_state,
        usage: *reported_usage,
        calls,
        stop_reason,
    })
}

/// An empty model response is never accepted as a turn end: the model is
/// asked again with a repair nudge, and only after repeated empties does
/// the turn fail loudly instead of finishing idle with no answer.
const EMPTY_RESPONSE_RETRIES: usize = 2;
const EMPTY_RESPONSE_NUDGE: &str =
    "Your previous response was empty. Reply now with the answer as text.";

/// Maximum automatic retries for transient transport, stream, rate-limit, and
/// 5xx provider failures before ending the turn in error.
pub(super) const TRANSIENT_RETRIES: usize = 4;
const RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
const RETRY_MAX_DELAY: Duration = Duration::from_secs(30);
/// If a provider asks us to wait longer than this (e.g. a long quota reset),
/// surface the error immediately instead of stalling the conversation.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

/// Computes the backoff delay for 1-based retry `attempt`, honoring
/// `Retry-After` up to `MAX_RETRY_AFTER`. Returns `None` if the provider asked
/// to wait longer than `MAX_RETRY_AFTER`.
pub(super) fn retry_delay(attempt: usize, hint: RetryHint) -> Option<Duration> {
    let exp = 1u32
        .checked_shl(attempt.saturating_sub(1).min(10) as u32)
        .unwrap_or(u32::MAX);
    let base = RETRY_BASE_DELAY.saturating_mul(exp).min(RETRY_MAX_DELAY);
    let jittered = base.mul_f64(0.75 + rand::random::<f64>() * 0.5);
    match hint.retry_after {
        Some(after) if after > MAX_RETRY_AFTER => None,
        Some(after) => Some(after.max(jittered).min(MAX_RETRY_AFTER)),
        None => Some(jittered),
    }
}

#[allow(clippy::too_many_arguments)]
async fn model_step(
    state: &AppState,
    conversation_id: &str,
    model: &ModelRef,
    provider: Arc<dyn ModelProvider>,
    native_options: Value,
    cancel: &CancellationToken,
    send_now: &CancellationToken,
    cached_context: &conversations::ActiveContext,
) -> Result<Step> {
    let metadata = state.agent.metadata(model)?;
    let mut request = context::model_request(
        conversation_id,
        cached_context,
        model,
        metadata.with_default_effort(native_options),
    );
    if !metadata.tools {
        request.tools.clear();
    }
    let model_started_at = Instant::now();
    let mut empty_attempts: usize = 0;
    let mut transient_attempts: usize = 0;
    let (response, model_call) = loop {
        events::model_started(state, conversation_id, model);
        let started = chrono::Utc::now().timestamp_millis();
        let mut reported_usage = None;
        let response = collect_response(
            provider.clone(),
            request.clone(),
            state,
            conversation_id,
            cancel,
            send_now,
            &mut reported_usage,
        )
        .await;
        let accepted = response
            .as_ref()
            .is_ok_and(|r| !r.text.trim().is_empty() || !r.calls.is_empty());
        let status = match &response {
            Ok(_) if accepted => "completed",
            Ok(_) => "discarded",
            Err(error) if interrupted(error, Interrupt::Stopped) => "cancelled",
            Err(error) if interrupted(error, Interrupt::Preempted) => "discarded",
            Err(_) => "error",
        };
        let error = response.as_ref().err().map(|e| format!("{e:#}"));
        let call = conversations::record_model_call(
            state,
            conversation_id,
            model,
            "chat",
            status,
            reported_usage,
            error.as_deref(),
            started,
        )?;
        if accepted {
            break (response?, call);
        }
        events::model_finished(state, conversation_id, status, reported_usage, None, None);
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let retry = (!interrupted(&error, Interrupt::Stopped)
                    && !interrupted(&error, Interrupt::Preempted)
                    && transient_attempts < TRANSIENT_RETRIES)
                    .then(|| retry_hint(&error))
                    .flatten()
                    .and_then(|hint| retry_delay(transient_attempts + 1, hint));
                if let Some(delay) = retry {
                    transient_attempts += 1;
                    tracing::warn!(
                        conversation = conversation_id,
                        attempt = transient_attempts,
                        max_retries = TRANSIENT_RETRIES,
                        delay_ms = delay.as_millis() as u64,
                        error = %format!("{error:#}"),
                        "Transient model error; retrying",
                    );
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(Interrupt::Stopped.into()),
                        _ = send_now.cancelled() => return Err(Interrupt::Preempted.into()),
                        _ = tokio::time::sleep(delay) => {}
                    }
                    continue;
                }
                return Err(error);
            }
        };
        if response.stop_reason == StopReason::MaxTokens {
            bail!("The model ran out of output tokens before answering. Try a shorter conversation or a model with a larger output budget.");
        }
        empty_attempts += 1;
        if empty_attempts > EMPTY_RESPONSE_RETRIES {
            bail!("The model returned an empty response");
        }
        request
            .messages
            .push(Message::text(Role::User, EMPTY_RESPONSE_NUDGE));
    };

    let mut parts = Vec::new();
    if !response.reasoning.is_empty() {
        parts.push(ContentPart::Reasoning {
            opaque: Value::Null,
            text: Some(response.reasoning),
        });
    }
    parts.extend(response.reasoning_items);
    if let Some(data) = response.provider_state {
        parts.push(ContentPart::ProviderState { data });
    }
    if !response.text.is_empty() || response.calls.is_empty() {
        parts.push(ContentPart::Text {
            text: response.text,
        });
    }
    // Tool calls are stored only as ToolCall records; the provider-facing
    // parts are synthesized from them when building later requests.
    let new_calls: Vec<NewToolCall> = response
        .calls
        .into_iter()
        .map(|(call_id, name, args)| {
            let meta = tools::metadata(state, &name, &args);
            NewToolCall {
                call_id,
                label: meta.label,
                plugin_id: meta.plugin_id,
                action: meta.action,
                mutative: meta.mutative,
                tool: name,
                args,
            }
        })
        .collect();
    let message = conversations::append_assistant(
        state,
        conversation_id,
        model,
        &parts,
        response.usage,
        &new_calls,
        model_call,
    )?;
    if let Some(usage) = response.usage {
        // `Usage::input` already includes cached tokens (see
        // `rig::mapped_usage`), so total served is input + output.
        state
            .agent
            .note_served(model, usage.input.saturating_add(usage.output));
    }
    events::model_finished(
        state,
        conversation_id,
        "completed",
        response.usage,
        Some(model_started_at.elapsed().as_millis() as u64),
        response.usage.and_then(|usage| {
            (!crate::providers::builtin::subscription_billed(&model.profile_id))
                .then(|| metadata.estimated_cost_usd(usage))
                .flatten()
        }),
    );
    Ok(Step {
        message,
        stop_reason: response.stop_reason,
        usage: response.usage,
    })
}

/// Runs one model response's tool calls in model-emitted order. Adjacent
/// read-only calls run in parallel; mutative calls run one at a time and
/// nothing overtakes them. In a batch that contains a mutation, a failure
/// stops the batch: later calls that have not started are skipped. Started
/// calls always finish (native tools are not cancellable mid-call); Stop and
/// `Send now` skip whatever has not started yet. A storage failure ends the
/// batch with an error once the started calls have finished.
async fn run_batch(
    state: &AppState,
    conversation_id: &str,
    calls: &[ToolCallRecord],
    cancel: &CancellationToken,
    send_now: &CancellationToken,
    run: Option<crate::routines::types::RunContext>,
) -> Result<()> {
    let has_mutation = calls.iter().any(|call| call.mutative);
    let mut halted: Option<&str> = None;
    let mut index = 0;
    while index < calls.len() {
        if halted.is_none() && cancel.is_cancelled() {
            halted = Some(SKIPPED_AFTER_STOP);
        }
        if halted.is_none() && send_now.is_cancelled() {
            halted = Some(SKIPPED_FOR_NEW_MESSAGE);
        }
        if let Some(reason) = halted {
            skip(state, conversation_id, &calls[index], reason)?;
            index += 1;
            continue;
        }
        let end = if calls[index].mutative {
            index + 1
        } else {
            index
                + calls[index..]
                    .iter()
                    .take_while(|call| !call.mutative)
                    .count()
        };
        let outcomes = join_all(
            calls[index..end]
                .iter()
                .map(|call| run_one(state, conversation_id, call, cancel, run.clone())),
        )
        .await
        .into_iter()
        .collect::<Result<Vec<bool>>>()?;
        index = end;
        if has_mutation && outcomes.iter().any(|succeeded| !succeeded) {
            halted = Some(SKIPPED_AFTER_FAILURE);
        }
    }
    Ok(())
}

fn skip(
    state: &AppState,
    conversation_id: &str,
    call: &ToolCallRecord,
    reason: &str,
) -> Result<()> {
    conversations::finish_tool_call(
        state,
        &call.id,
        ToolCallStatus::Skipped,
        None,
        Some(reason),
        None,
    )?;
    events::tool_finished(state, conversation_id, call);
    Ok(())
}

/// Runs one call and returns whether it succeeded. The call runs only once
/// its start is durably recorded, so no side effect happens unrecorded.
async fn run_one(
    state: &AppState,
    conversation_id: &str,
    call: &ToolCallRecord,
    cancellation: &CancellationToken,
    run: Option<crate::routines::types::RunContext>,
) -> Result<bool> {
    use crate::tools::recorder::CallRecorder;
    let recorder = CallRecorder::Conversation {
        conversation: conversation_id,
        call,
    };
    recorder.start(state)?;
    events::tool_started(state, conversation_id, call);
    let started = Instant::now();
    let produced = match &call.args {
        Value::Object(_) => {
            crate::tools::execute(
                state,
                crate::jobs::JobOwner::Conversation(conversation_id.to_string()),
                &call.id,
                &call.tool,
                call.args.clone(),
                cancellation.clone(),
                run.clone(),
            )
            .await
        }
        _ => crate::tools::ProducedResult::error(INVALID_ARGUMENTS),
    };
    let result = recorder.finish(state, produced, started.elapsed().as_millis() as i64)?;
    Ok(call_succeeded(&call.tool, &result.result))
}

/// Returns whether a completed call succeeded for batch fail-fast purposes.
/// A `shell` command with a non-zero exit code records a normal (non-error)
/// tool result so the model reads its output as data, yet still halts later
/// calls in the same mutative batch.
fn call_succeeded(tool: &str, result: &Value) -> bool {
    crate::connections::result_error(result).is_none()
        && !(tool == "shell"
            && crate::shell::result_exit_code(result).is_some_and(|exit_code| exit_code != 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_non_zero_exit_is_non_error_yet_fails_batch() {
        let failed_shell = json!({
            "structuredContent": {
                "stdout": "build failed\n",
                "exitCode": 1
            }
        });
        assert!(crate::connections::result_error(&failed_shell).is_none());
        assert!(!call_succeeded("shell", &failed_shell));

        let ok_shell = json!({
            "structuredContent": {
                "stdout": "ok\n",
                "exitCode": 0
            }
        });
        assert!(call_succeeded("shell", &ok_shell));

        let promoted_shell = json!({
            "structuredContent": {
                "job": { "id": "j1", "action": "shell", "state": "running", "elapsedMs": 50000 },
                "message": "shell is still running"
            }
        });
        assert!(call_succeeded("shell", &promoted_shell));
    }
}
