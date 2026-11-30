//! Background action ownership, cancellation, and repeatable result retrieval.
use crate::{
    connections,
    conversations::{self, artifacts},
    state::AppState,
    tools::ProducedResult,
};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

const MAX_RUNNING: usize = 16;
const MAX_PROGRESS_BYTES: usize = 500;

struct ProgressInner {
    message: Mutex<Option<String>>,
    /// Number of active nested auth waits pausing foreground promotion.
    pause_count: watch::Sender<usize>,
}

/// What a running action last said it is doing, plus pause coordination while a
/// nested action waits on user reconnection.
#[derive(Clone)]
pub struct ActionProgress(Arc<ProgressInner>);

impl Default for ActionProgress {
    fn default() -> Self {
        let (pause_count, _) = watch::channel(0);
        Self(Arc::new(ProgressInner {
            message: Mutex::new(None),
            pause_count,
        }))
    }
}

/// RAII guard suspending foreground-to-background promotion while an action
/// waits on user reconnection.
pub(crate) struct PauseGuard {
    progress: ActionProgress,
}

impl Drop for PauseGuard {
    fn drop(&mut self) {
        self.progress.0.pause_count.send_modify(|count| *count -= 1);
    }
}

impl ActionProgress {
    /// Keeps one line of at most `MAX_PROGRESS_BYTES`; an empty message clears.
    pub fn report(&self, message: &str) {
        let line = crate::util::collapse_whitespace(message);
        let mut end = line.len().min(MAX_PROGRESS_BYTES);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        let line = &line[..end];
        *self.0.message.lock().expect("action progress") =
            (!line.is_empty()).then(|| line.to_string());
    }

    pub fn current(&self) -> Option<String> {
        self.0.message.lock().expect("action progress").clone()
    }

    pub(crate) fn begin_pause(&self) -> PauseGuard {
        self.0.pause_count.send_modify(|count| *count += 1);
        PauseGuard {
            progress: self.clone(),
        }
    }

    pub(crate) fn subscribe_pause_count(&self) -> watch::Receiver<usize> {
        self.0.pause_count.subscribe()
    }
}

/// Waits for `foreground` while unpaused. If a nested action pauses to wait for
/// reconnection, promotion is skipped and the foreground window restarts once
/// execution resumes.
async fn wait_for_promotion(foreground: Duration, pause_count: &mut watch::Receiver<usize>) {
    loop {
        if *pause_count.borrow_and_update() > 0 {
            let _ = pause_count.changed().await;
            continue;
        }
        tokio::select! {
            biased;
            _ = tokio::time::sleep(foreground) => return,
            _ = pause_count.changed() => {}
        }
    }
}

#[derive(Default)]
pub struct JobManager {
    entries: Mutex<HashMap<String, Arc<Job>>>,
    stopping: std::sync::atomic::AtomicBool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JobOwner {
    Thread(String),
    Conversation(String),
    /// Host-owned background work (such as plugin event polls) not bound to one conversation.
    System,
}

impl JobOwner {
    pub(crate) fn browser_scope(&self) -> String {
        match self {
            Self::Thread(id) => format!("thread:{id}"),
            Self::Conversation(id) => format!("conversation:{id}"),
            Self::System => String::new(),
        }
    }

    pub(crate) fn emit(&self, state: &AppState) {
        match self {
            Self::Thread(id) => state.emit_thread_activity(id),
            Self::Conversation(id) => conversations::events::conversation_updated(state, id),
            Self::System => {}
        }
    }

    async fn can_access(&self, state: &AppState, job: &JobOwner) -> Result<bool> {
        match (self, job) {
            (Self::Thread(left), Self::Thread(right)) => {
                // A store read: keep it off the async workers.
                let (state, left, right) = (state.clone(), left.clone(), right.clone());
                tokio::task::spawn_blocking(move || {
                    connections::same_connection(&state, &left, &right)
                })
                .await?
            }
            (Self::Conversation(left), Self::Conversation(right)) => Ok(left == right),
            _ => Ok(false),
        }
    }
}

struct Job {
    id: String,
    action: String,
    owner: JobOwner,
    /// Routine run that started this background job, if any (§1.3, §1.4).
    run: Option<crate::routines::types::RunContext>,
    started: Instant,
    /// The same instant as a wall clock, so a promoted Job can be timed from
    /// where its Action really began rather than from its promotion.
    cancellation: CancellationToken,
    progress: ActionProgress,
    status: Mutex<Status>,
    changed: watch::Sender<bool>,
}

#[derive(Default)]
struct Status {
    promoted: bool,
    // A chat's job: when it finishes, Squire resumes the chat with its result.
    resumes: bool,
    // Once claimed by completion, cancellation cannot replace the outcome.
    finishing: bool,
    reason: Option<String>,
    // False when the stop was a shutdown or an overflow, not a cancellation.
    cancelled: bool,
    result: Option<ProducedResult>,
    ended: Option<Instant>,
}

impl Job {
    fn response(&self, state: &str, promotion: bool) -> ProducedResult {
        let (elapsed, resumes) = {
            let status = self.status.lock().expect("job status");
            let ended = status.ended.unwrap_or_else(Instant::now);
            (
                ended.duration_since(self.started).as_millis(),
                status.resumes,
            )
        };
        let mut value = json!({"job": {"id": self.id, "action": self.action, "state": state, "elapsedMs": elapsed}});
        if state == "running" {
            // The action's own account of why it is still running, if any.
            let progress = self.progress.current();
            let why = progress
                .as_deref()
                .map(|status| format!(" Status: {status}"))
                .unwrap_or_default();
            if let Some(status) = &progress {
                value["job"]["status"] = json!(status);
            }
            value["message"] = json!(if promotion && resumes {
                format!("{} is still running and was promoted to background job {}.{why} Do not wait for it: unless other work needs its result now, tell the user it is running and end your reply. When it finishes, Squire starts a new turn with its result. Call check_job only when you need the result in this turn, or cancel_job to stop it.", self.action, self.id)
            } else if promotion {
                format!("{} is still running and was promoted to background job {}.{why} Call check_job to get its result, or cancel_job to stop it.", self.action, self.id)
            } else if resumes {
                format!(
                    "Job {} is still running.{why} Do not keep checking: end your reply and Squire starts a new turn with its result when it finishes. Call cancel_job to stop it.",
                    self.id
                )
            } else {
                format!(
                    "Job {} is still running.{why} Call check_job again, or cancel_job to stop it.",
                    self.id
                )
            });
        }
        ProducedResult::success(value)
    }

    fn cancel(&self, reason: String, cancelled: bool) -> Result<()> {
        let mut status = self.status.lock().expect("job status");
        if status.reason.is_some() {
            bail!("Job {} was already cancelled.", self.id);
        }
        if status.finishing {
            bail!(
                "Job {} already finished. Call check_job for its result.",
                self.id
            );
        }
        status.reason = Some(reason);
        status.cancelled = cancelled;
        self.cancellation.cancel();
        Ok(())
    }

    async fn wait(&self) {
        let mut changed = self.changed.subscribe();
        while !*changed.borrow_and_update() {
            if changed.changed().await.is_err() {
                break;
            }
        }
    }
}

fn wait_blocking(job: &Job) {
    let wait = job.wait();
    // Called from blocking threads (plugin mutation, thread delete,
    // shutdown). Never block a Tokio worker without yielding it.
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| futures::executor::block_on(wait));
        }
        _ => futures::executor::block_on(wait),
    }
}

impl JobManager {
    fn cancel_matching(
        &self,
        matches: impl Fn(&Job) -> bool,
        reason: impl Fn(&Job) -> String,
        cancelled: bool,
    ) {
        let jobs: Vec<_> = self
            .entries
            .lock()
            .expect("jobs")
            .values()
            .filter(|job| matches(job))
            .cloned()
            .collect();
        for job in &jobs {
            let _ = job.cancel(reason(job), cancelled);
        }
        for job in jobs {
            wait_blocking(&job);
        }
    }

    /// Called on the blocking pool before replacing or deleting plugin files.
    pub fn cancel_plugin(&self, plugin: &str, change: &str) {
        self.cancel_matching(
            |job| {
                job.action
                    .split_once('.')
                    .is_some_and(|(id, _)| id == plugin)
            },
            |job| {
                format!(
                    "Job {} was cancelled because the {plugin} plugin was {change}.",
                    job.id
                )
            },
            true,
        );
    }

    fn delete_owner(&self, owner: JobOwner, kind: &str) {
        self.cancel_matching(
            |job| job.owner == owner,
            |job| {
                format!(
                    "Job {} was cancelled because its {kind} was deleted.",
                    job.id
                )
            },
            true,
        );
        self.entries
            .lock()
            .expect("jobs")
            .retain(|_, job| job.owner != owner);
    }

    pub fn delete_thread(&self, thread_id: &str) {
        self.delete_owner(JobOwner::Thread(thread_id.to_string()), "thread");
    }

    pub fn delete_conversation(&self, conversation: &str) {
        self.delete_owner(
            JobOwner::Conversation(conversation.to_string()),
            "conversation",
        );
    }

    pub fn shutdown(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.cancel_matching(
            |_| true,
            |job| format!("Job {} was interrupted because Squire restarted.", job.id),
            false,
        );
    }

    fn lookup(&self, id: &str) -> Option<Arc<Job>> {
        self.entries
            .lock()
            .expect("jobs")
            .get(id)
            .filter(|job| {
                let status = job.status.lock().expect("job status");
                status.promoted && status.ended.is_none()
            })
            .cloned()
    }
}

/// Keeps an in-flight `/internal/action` invocation registered in `JobManager`
/// under its `<plugin>.<action>` ID so `cancel_plugin`, owner deletion, and
/// shutdown cancel it promptly and wait for its resources to drop.
pub(crate) struct BridgeActionGuard {
    manager: Arc<JobManager>,
    job: Arc<Job>,
}

impl BridgeActionGuard {
    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.job.cancellation.clone()
    }

    pub(crate) fn cancel_reason(&self) -> Option<String> {
        self.job.status.lock().expect("job status").reason.clone()
    }
}

impl Drop for BridgeActionGuard {
    fn drop(&mut self) {
        {
            let mut status = self.job.status.lock().expect("job status");
            status.finishing = true;
            status.ended = Some(Instant::now());
            self.job.changed.send_replace(true);
        }
        self.manager
            .entries
            .lock()
            .expect("jobs")
            .remove(&self.job.id);
    }
}

pub(crate) async fn register_bridge_action(
    state: &AppState,
    action: String,
    owner: JobOwner,
    parent_cancel: &CancellationToken,
    progress: ActionProgress,
) -> Result<BridgeActionGuard> {
    let (changed, _) = watch::channel(false);
    let job = Arc::new(Job {
        id: format!("action-{}", uuid::Uuid::new_v4().simple()),
        action,
        owner,
        run: None,
        started: Instant::now(),
        cancellation: parent_cancel.child_token(),
        progress,
        status: Mutex::new(Status::default()),
        changed,
    });
    let reg_state = state.clone();
    let reg_job = job.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        // Serialize with plugin delete/reset so no action starts after
        // `cancel_plugin` runs.
        let _plugins = reg_state.plugins.lock().expect("plugins");
        if reg_state
            .jobs
            .stopping
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            bail!("Squire is shutting down.");
        }
        reg_state
            .jobs
            .entries
            .lock()
            .expect("jobs")
            .insert(reg_job.id.clone(), reg_job);
        Ok(())
    })
    .await
    .context("Bridge action registration failed")??;
    Ok(BridgeActionGuard {
        manager: state.jobs.clone(),
        job,
    })
}

pub(crate) async fn run_shell(
    state: &AppState,
    args: Value,
    context: crate::tools::CallContext,
) -> Result<ProducedResult> {
    let request = crate::shell::ShellRequest::parse(args.clone())?;
    let crate::tools::CallContext {
        source,
        activity_id,
        parent_id,
        owner,
        cancellation: foreground_cancel,
        run,
    } = context;
    // A top-level call already owns its row. A parallel child gets its own
    // row at registration, naming its parent; lists show it once promoted.
    let (id, pending) = match &activity_id {
        Some(id) => (id.clone(), None),
        None => {
            let mut pending = connections::prepare_start(state, &source, "shell", &args)?;
            pending.parent = parent_id;
            (pending.id.clone(), Some(pending))
        }
    };
    let (changed, _) = watch::channel(false);
    let job = Arc::new(Job {
        id,
        action: "shell".to_string(),
        owner,
        run,
        started: Instant::now(),
        cancellation: CancellationToken::new(),
        progress: ActionProgress::default(),
        status: Mutex::new(Status::default()),
        changed,
    });
    let state = state.clone();
    let (reply, response) = oneshot::channel();
    tokio::spawn(async move {
        // Serialize registration with plugin file mutations. Never hold this lock
        // while executing the command or waiting for its result.
        let registration_state = state.clone();
        let registration_job = job.clone();
        let registered = tokio::task::spawn_blocking(move || -> Result<()> {
            let _plugins = registration_state.plugins.lock().expect("plugins");
            let exists = match &registration_job.owner {
                JobOwner::Thread(id) => connections::thread_exists(&registration_state, id)?,
                JobOwner::Conversation(id) => {
                    conversations::get(&registration_state, id)?.is_some()
                }
                JobOwner::System => true,
            };
            if !exists {
                bail!("Unknown tool-call owner.");
            }
            if registration_state
                .jobs
                .stopping
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                bail!("Squire is shutting down.");
            }
            if let Some(pending) = &pending {
                match &registration_job.owner {
                    JobOwner::Thread(thread) => {
                        connections::insert_start(&registration_state, thread, pending)?;
                    }
                    JobOwner::Conversation(conversation) => {
                        conversations::insert_detached_call_start(
                            &registration_state,
                            conversation,
                            pending,
                        )?;
                    }
                    JobOwner::System => {}
                }
            }
            registration_state
                .jobs
                .entries
                .lock()
                .expect("jobs")
                .insert(registration_job.id.clone(), registration_job);
            Ok(())
        })
        .await
        .context("Job registration failed")
        .and_then(|result| result);
        if let Err(error) = registered {
            let _ = reply.send(Err(error));
            return;
        }
        let invocation = crate::shell::run(
            &state,
            &job.id,
            request,
            job.cancellation.clone(),
            job.progress.clone(),
            job.owner.clone(),
            job.run.clone(),
        );
        tokio::pin!(invocation);
        let mut reply = Some(reply);
        let mut promoted = false;
        let mut pause_count = job.progress.subscribe_pause_count();
        let foreground =
            Duration::from_millis(state.config.settings.limits.command_timeout_ms.get());
        let produced = tokio::select! {
            biased;
            result = &mut invocation => result,
            _ = foreground_cancel.cancelled() => {
                let _ = job.cancel("Foreground action was stopped.".into(), true);
                invocation.await
            }
            _ = wait_for_promotion(foreground, &mut pause_count) => {
                let promotion = promote(&state, &job).await;
                match promotion {
                    Ok(()) => {
                        promoted = true;
                        job.owner.emit(&state);
                        let result = job.response("running", true);
                        let _ = reply.take().expect("foreground reply").send(Ok(result));
                    }
                    Err(error) => {
                        job.status.lock().expect("job status").promoted = false;
                        let _ = job.cancel(error.to_string(), false);
                    }
                }
                invocation.await
            }
        };
        let mut result = produced.unwrap_or_else(ProducedResult::error);
        let cancelled = {
            let mut status = job.status.lock().expect("job status");
            status.finishing = true;
            if let Some(reason) = &status.reason {
                result.result = connections::error_result(reason);
            }
            status.cancelled
        };
        if matches!(job.owner, JobOwner::Thread(_)) {
            let finish_state = state.clone();
            let id = job.id.clone();
            result = tokio::task::spawn_blocking(move || {
                finish_activity(&finish_state, &id, result, cancelled)
            })
            .await
            .unwrap_or_else(ProducedResult::error);
            job.owner.emit(&state);
        }
        if promoted || (activity_id.is_none() && matches!(job.owner, JobOwner::Conversation(_))) {
            if let JobOwner::Conversation(conversation) = &job.owner {
                let finish_state = state.clone();
                let conversation = conversation.clone();
                let id = job.id.clone();
                result = tokio::task::spawn_blocking(move || {
                    if promoted {
                        artifacts::finish(&finish_state, &conversation, &id, result, cancelled)
                    } else {
                        let prepared = connections::prepare_result(
                            &finish_state,
                            &id,
                            result.result,
                            &result.attachments,
                        );
                        crate::tools::recorder::clean_staging(&result.attachments);
                        let prepared = prepared?;
                        let finished = conversations::finish_prepared_tool_call(
                            &finish_state,
                            &id,
                            prepared,
                            0,
                        )?;
                        Ok(produced_from_finished(finished))
                    }
                })
                .await
                .context("Conversation job finalization failed")
                .and_then(|result| result)
                .unwrap_or_else(ProducedResult::error);
                job.owner.emit(&state);
            }
        }
        // Told before the result is published, so a check_job that collects
        // it always finds this notice to withdraw.
        let resumes = job.status.lock().expect("job status").resumes;
        if promoted
            && resumes
            && !cancelled
            && !state
                .jobs
                .stopping
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            if let JobOwner::Conversation(conversation) = &job.owner {
                let notify_state = state.clone();
                let conversation = conversation.clone();
                let id = job.id.clone();
                let run = job.run.clone();
                let produced = result.clone();
                let notified = tokio::task::spawn_blocking(move || -> Result<()> {
                    let label = artifacts::label(&notify_state, &conversation, &id)?;
                    let status = if connections::result_error(&produced.result).is_some() {
                        "error"
                    } else {
                        "completed"
                    };
                    let notice = conversations::JobNotice {
                        job: conversations::FinishedJob {
                            id,
                            label,
                            status: status.into(),
                        },
                        result: crate::agent::tools::render_for_model(&produced.result),
                        attachments: produced.attachments.len(),
                        run,
                    };
                    crate::agent::job_finished(&notify_state, &conversation, notice);
                    Ok(())
                })
                .await
                .context("Job notice failed")
                .and_then(|result| result);
                if let Err(error) = notified {
                    tracing::warn!(job = job.id, "Could not report a finished job: {error:#}");
                }
            }
        }
        {
            let mut status = job.status.lock().expect("job status");
            status.result = Some(result.clone());
            status.ended = Some(Instant::now());
            job.changed.send_replace(true);
        }
        if let Some(reply) = reply {
            let _ = reply.send(Ok(result));
        }
        // Finished calls are durable. The live map only owns running workers.
        state.jobs.entries.lock().expect("jobs").remove(&job.id);
    });
    response.await.context("Action worker stopped")?
}

/// Reserve a slot and persist the job before exposing its id to a client.
async fn promote(state: &AppState, job: &Arc<Job>) -> Result<()> {
    {
        let entries = state.jobs.entries.lock().expect("jobs");
        let running: Vec<_> = entries
            .values()
            .filter(|entry| {
                let status = entry.status.lock().expect("job status");
                status.promoted && status.ended.is_none()
            })
            .map(|entry| format!("{} ({})", entry.id, entry.action))
            .collect();
        if running.len() >= MAX_RUNNING {
            bail!("Action exceeded the foreground wait; at most {MAX_RUNNING} background jobs may run. Running jobs: {}", running.join(", "));
        }
        job.status.lock().expect("job status").promoted = true;
    }
    let state = state.clone();
    let job = job.clone();
    tokio::task::spawn_blocking(move || match &job.owner {
        JobOwner::Thread(_) => connections::mark_job(&state, &job.id),
        JobOwner::Conversation(conversation) => {
            artifacts::promote(&state, conversation, &job.id)?;
            let resumes = conversations::resumes_after_jobs(&state, conversation)?;
            job.status.lock().expect("job status").resumes = resumes;
            Ok(())
        }
        JobOwner::System => Ok(()),
    })
    .await
    .context("Job promotion failed")?
}

fn produced_from_finished(finished: connections::PreparedResult) -> ProducedResult {
    // Reuse the in-memory snapshot bytes; no second read from SQLite/disk.
    ProducedResult {
        result: finished.result,
        attachments: finished
            .attachments
            .into_iter()
            .map(|a| crate::tools::AttachmentSlot {
                staging: None,
                bytes: Some(a.data),
            })
            .collect(),
    }
}

fn finish_activity(
    state: &AppState,
    id: &str,
    produced: ProducedResult,
    cancelled: bool,
) -> ProducedResult {
    let finished = connections::finish(state, id, produced.result, &produced.attachments).and_then(
        |finished| {
            if cancelled {
                connections::mark_job_cancelled(state, id)?;
            }
            Ok(finished)
        },
    );
    crate::tools::recorder::clean_staging(&produced.attachments);
    finished
        .map(produced_from_finished)
        .unwrap_or_else(ProducedResult::error)
}

async fn recorded(state: &AppState, id: &str, owner: &JobOwner) -> Result<ProducedResult> {
    let (state, id, owner) = (state.clone(), id.to_string(), owner.clone());
    tokio::task::spawn_blocking(move || match &owner {
        JobOwner::Conversation(conversation) => artifacts::recorded(&state, conversation, &id),
        JobOwner::Thread(thread_id) => connections::recorded_job(&state, &id, thread_id),
        JobOwner::System => bail!("System jobs do not record conversation artifacts."),
    })
    .await?
}

/// A chat's model has a finished job's result; Squire need not resume it.
fn delivered(state: &AppState, owner: &JobOwner, id: &str) {
    if let JobOwner::Conversation(conversation) = owner {
        crate::agent::job_delivered(state, conversation, id);
    }
}

pub(crate) async fn check(
    state: &AppState,
    id: &str,
    owner: &JobOwner,
    cancellation: &CancellationToken,
) -> Result<ProducedResult> {
    let Some(job) = state.jobs.lookup(id) else {
        let result = recorded(state, id, owner).await?;
        delivered(state, owner, id);
        return Ok(result);
    };
    if !owner.can_access(state, &job.owner).await? {
        bail!("No job {id}.");
    }
    tokio::select! {
        _ = cancellation.cancelled() => bail!("Job check was stopped."),
        _ = tokio::time::timeout(Duration::from_millis(state.config.settings.limits.command_timeout_ms.get()), job.wait()) => {},
    }
    let result = job.status.lock().expect("job status").result.clone();
    Ok(match result {
        Some(result) => {
            delivered(state, owner, id);
            result
        }
        None => job.response("running", false),
    })
}

pub(crate) async fn cancel(state: &AppState, id: &str, owner: &JobOwner) -> Result<ProducedResult> {
    let Some(job) = state.jobs.lookup(id) else {
        if let JobOwner::Conversation(conversation) = owner {
            let status = artifacts::state(state, conversation, id)?;
            bail!("Job {id} is {status}. Call check_job for its result.");
        }
        let lookup_state = state.clone();
        let lookup_id = id.to_string();
        let JobOwner::Thread(thread_id) = owner else {
            unreachable!("conversation jobs are handled above")
        };
        let thread_id = thread_id.clone();
        let cancelled = tokio::task::spawn_blocking(move || {
            connections::job_cancelled(&lookup_state, &lookup_id, &thread_id)
        })
        .await??;
        match cancelled {
            None => bail!("No job {id}."),
            Some(true) => bail!("Job {id} was already cancelled."),
            Some(false) => bail!("Job {id} already finished. Call check_job for its result."),
        }
    };
    if !owner.can_access(state, &job.owner).await? {
        bail!("No job {id}.");
    }
    job.cancel(format!("Job {id} was cancelled."), true)?;
    job.wait().await;
    Ok(job.response("cancelled", false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_plugin_cancels_matching_bridge_actions_and_waits_for_drop() {
        let (_dir, state) = crate::state::test_state();
        let parent_cancel = CancellationToken::new();

        let gmail_guard = register_bridge_action(
            &state,
            "gmail.search_messages".into(),
            JobOwner::Conversation("c1".into()),
            &parent_cancel,
            ActionProgress::default(),
        )
        .await
        .unwrap();
        let slack_guard = register_bridge_action(
            &state,
            "slack.post_message".into(),
            JobOwner::Conversation("c1".into()),
            &parent_cancel,
            ActionProgress::default(),
        )
        .await
        .unwrap();

        let gmail_cancel = gmail_guard.cancellation();
        let slack_cancel = slack_guard.cancellation();

        // Simulate an in-flight action releasing its guard once cancelled.
        let worker = tokio::spawn(async move {
            gmail_cancel.cancelled().await;
            let reason = gmail_guard.cancel_reason();
            drop(gmail_guard);
            reason
        });

        let cancel_state = state.clone();
        tokio::task::spawn_blocking(move || cancel_state.jobs.cancel_plugin("gmail", "deleted"))
            .await
            .unwrap();

        let reason = worker.await.unwrap();
        assert!(reason
            .as_deref()
            .is_some_and(|r| r.contains("gmail plugin was deleted")));
        assert!(!slack_cancel.is_cancelled());
        drop(slack_guard);
    }
}
