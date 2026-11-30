//! The native `shell` tool: platform shell resolution, bounded head+tail
//! spilled output, detached process tracking, process-group cleanup, and the
//! `squire action` loopback bridge.

pub(crate) mod command;
pub(crate) mod http;
pub(crate) mod launcher;
pub(crate) mod tokens;

pub use http::router;

use crate::{
    jobs::{ActionProgress, JobOwner},
    proc::{
        decode_exit_status, drain_head_tail_spilled_until, finalize_combined, DetachedChild,
        SpawnedGroup, SHELL_INLINE_LIMIT_BYTES, SPILL_LIMIT_BYTES,
    },
    roots,
    state::AppState,
    tools::{recorder::clean_staging, AttachmentSlot, ProducedResult},
    util, wasm_processes,
};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// Maximum `command` string length accepted by the `shell` tool.
pub const COMMAND_MAX_BYTES: usize = 65_536;
/// Maximum model-written `summary` length on `shell` calls.
pub const SUMMARY_MAX_CHARS: usize = 50;
/// Maximum combined active + detached shell process groups.
pub const MAX_SHELL_PROCESSES: usize = 64;
/// Wait after leader exit before treating still-open pipes as detached children.
pub const DETACH_GRACE: Duration = Duration::from_secs(2);

const ACCEPTED_UNIX_SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "mksh", "ash", "yash"];

const SHELL_EXTRA_ENV: [(&str, &str); 5] = [
    ("PAGER", "cat"),
    ("GIT_PAGER", "cat"),
    ("GIT_EDITOR", "false"),
    ("EDITOR", "false"),
    ("TERM", "dumb"),
];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellRequest {
    pub command: String,
    pub summary: String,
    #[serde(default)]
    pub cwd: Option<String>,
}

impl ShellRequest {
    pub fn parse(mut args: Value) -> Result<Self> {
        let Some(map) = args.as_object_mut() else {
            bail!("shell arguments must be a JSON object");
        };
        map.remove("thread_id");
        let request: Self = serde_json::from_value(args).context("Invalid arguments for shell")?;
        anyhow::ensure!(!request.command.is_empty(), "command must not be empty");
        anyhow::ensure!(
            request.command.len() <= COMMAND_MAX_BYTES,
            "command exceeds the {COMMAND_MAX_BYTES}-byte limit"
        );
        anyhow::ensure!(
            !request.summary.trim().is_empty(),
            "summary must not be empty"
        );
        anyhow::ensure!(
            !request.cwd.as_deref().is_some_and(str::is_empty),
            "cwd must not be empty"
        );
        Ok(request)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct OutputFiles {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellOutcome {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stdout: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stderr: String,
    pub exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<&'static str>,
    #[serde(skip_serializing_if = "is_false")]
    pub stdout_truncated: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub stderr_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_files: Option<OutputFiles>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detached_pgid: Option<u32>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Extracts `exitCode` from a canonical `shell` tool result, if present.
pub(crate) fn result_exit_code(result: &Value) -> Option<i32> {
    result
        .get("structuredContent")?
        .get("exitCode")?
        .as_i64()
        .and_then(|code| i32::try_from(code).ok())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellProgram {
    pub program: PathBuf,
    pub leading_args: Vec<String>,
    pub dialect: String,
    pub is_git_bash: bool,
}

static RESOLVED_SHELL: OnceLock<ShellProgram> = OnceLock::new();

/// Resolves the platform shell, caching only successful resolutions so
/// installing Git for Windows takes effect immediately without restarting.
pub fn resolved_shell() -> Result<&'static ShellProgram> {
    if let Some(shell) = RESOLVED_SHELL.get() {
        return Ok(shell);
    }
    let resolved = resolve_platform_shell()?;
    let _ = RESOLVED_SHELL.set(resolved);
    Ok(RESOLVED_SHELL.get().expect("shell cached"))
}

pub fn tool_description() -> String {
    let dialect = resolved_shell()
        .map(|shell| shell.dialect.as_str())
        .unwrap_or("sh");
    format!(
        "Run a non-interactive shell command using `{dialect}` (no TTY; interactive prompts fail fast). \
         Also runs installed Plugin Actions via `squire action <plugin.action> [json]` (or JSON on stdin / `<<'EOF'`) and discovers them with `squire action list [plugin]`, `squire action search <keywords...>`, and `squire action help <plugin.action>`. \
         `cd` does not persist between calls—chain commands with `cd dir && …` or pass `cwd`. \
         Omitting `cwd` runs in the first visible workspace root, or your home directory when no workspace roots are configured. \
         Commands that run longer than the foreground wait promote to background jobs (`check_job` / `cancel_job`). \
         For intentionally backgrounded commands whose output matters, redirect output (e.g. `cmd > dev.log 2>&1 &`); surviving background groups return `detachedPgid` (stop on Unix with `kill -- -<detachedPgid>`). \
         Non-zero exit codes return output as data rather than a tool error, but halt subsequent calls in the same multi-call turn—append `|| true` on exploratory commands (`grep`, `test`, `git diff --exit-code`) when batching multiple `shell` calls in one turn, or combine them into one script. \
         Combined stdout+stderr over 24 KiB returns head + tail inline and spills full output to a private temp file outside workspace roots; inspect spill files with `shell` (`tail`, `sed`, `rg`) rather than `read_files`."
    )
}

fn resolve_platform_shell() -> Result<ShellProgram> {
    #[cfg(unix)]
    {
        let shell_env = std::env::var("SHELL").ok();
        Ok(resolve_unix_shell(shell_env.as_deref(), Path::is_file))
    }
    #[cfg(windows)]
    {
        let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
        let local_app_data = std::env::var_os("LocalAppData").map(PathBuf::from);
        let path_env = std::env::var_os("PATH");
        if let Some(git_bash) = resolve_windows_git_bash(
            program_files.as_deref(),
            local_app_data.as_deref(),
            path_env.as_deref(),
            Path::is_file,
        ) {
            return Ok(git_bash);
        }
        let env_exe = std::env::var_os("SQUIRE_BUSYBOX_EXE").map(PathBuf::from);
        let current_exe = std::env::current_exe().ok();
        let candidate = locate_windows_busybox(env_exe.as_deref(), current_exe.as_deref())
            .context("could not locate busybox.exe beside squire.exe")?;
        if !candidate.is_file() {
            bail!(
                "no POSIX shell found (install Git for Windows or place busybox.exe beside squire.exe at {})",
                candidate.display()
            );
        }
        Ok(ShellProgram {
            program: candidate,
            leading_args: vec!["sh".into(), "-c".into()],
            dialect: "busybox sh".into(),
            is_git_bash: false,
        })
    }
    #[cfg(not(any(unix, windows)))]
    bail!("shell is unsupported on this platform")
}

#[cfg(windows)]
fn locate_windows_busybox(
    env_override: Option<&Path>,
    current_exe: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(path) = env_override.filter(|p| !p.as_os_str().is_empty()) {
        return Some(path.to_path_buf());
    }
    Some(current_exe?.parent()?.join("busybox.exe"))
}

fn resolve_unix_shell(shell_env: Option<&str>, is_file: impl Fn(&Path) -> bool) -> ShellProgram {
    if let Some(candidate) = shell_env.filter(|s| !s.is_empty()).map(Path::new) {
        if let Some(base) = candidate.file_name().and_then(|name| name.to_str()) {
            if ACCEPTED_UNIX_SHELLS.contains(&base) && is_file(candidate) {
                return ShellProgram {
                    program: candidate.to_path_buf(),
                    leading_args: vec!["-c".into()],
                    dialect: base.to_string(),
                    is_git_bash: false,
                };
            }
        }
    }
    #[cfg(target_os = "android")]
    let fallback = {
        let termux_sh = util::termux_prefix().join("bin").join("sh");
        if is_file(&termux_sh) {
            termux_sh
        } else {
            PathBuf::from("/bin/sh")
        }
    };
    #[cfg(not(target_os = "android"))]
    let fallback = PathBuf::from("/bin/sh");
    ShellProgram {
        program: fallback,
        leading_args: vec!["-c".into()],
        dialect: "sh".into(),
        is_git_bash: false,
    }
}

#[cfg(windows)]
fn resolve_windows_git_bash(
    program_files: Option<&Path>,
    local_app_data: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    is_file: impl Fn(&Path) -> bool,
) -> Option<ShellProgram> {
    let fixed = [
        program_files.map(|p| p.join("Git").join("bin").join("bash.exe")),
        local_app_data.map(|p| p.join("Programs").join("Git").join("bin").join("bash.exe")),
    ];
    for candidate in fixed.into_iter().flatten() {
        if is_file(&candidate) {
            return Some(git_bash_program(candidate));
        }
    }
    if let Some(path_env) = path_env {
        let dirs: Vec<PathBuf> = std::env::split_paths(path_env).collect();
        // Git for Windows puts `Git\cmd` (git.exe) on PATH, not `Git\bin`, so
        // derive `..\bin\bash.exe` from `git.exe` before scanning bare `bash.exe`.
        for dir in &dirs {
            if is_file(&dir.join("git.exe")) {
                if let Some(parent) = dir.parent() {
                    let candidate = parent.join("bin").join("bash.exe");
                    if is_file(&candidate) {
                        return Some(git_bash_program(candidate));
                    }
                }
            }
        }
        for dir in dirs {
            let candidate = dir.join("bash.exe");
            let lower = candidate.to_string_lossy().to_ascii_lowercase();
            if !lower.contains("system32") && !lower.contains("windowsapps") && is_file(&candidate)
            {
                return Some(git_bash_program(candidate));
            }
        }
    }
    None
}

#[cfg(windows)]
fn git_bash_program(program: PathBuf) -> ShellProgram {
    ShellProgram {
        program,
        leading_args: vec!["-c".into()],
        dialect: "bash".into(),
        is_git_bash: true,
    }
}

#[derive(Clone)]
struct DetachedHandle {
    owner: JobOwner,
    stop: CancellationToken,
    done: watch::Receiver<bool>,
}

#[derive(Default)]
struct RegistryState {
    active_count: usize,
    detached: HashMap<u32, DetachedHandle>,
}

/// Process-wide shell state: process-group cap, detached-process registry,
/// per-call action token registry, launcher bin path, and boot-scoped spill directory.
pub struct ShellRuntime {
    registry: Arc<Mutex<RegistryState>>,
    tokens: Arc<tokens::TokenRegistry>,
    shell_bin_dir: PathBuf,
    spill_boot_dir: PathBuf,
    max_processes: usize,
}

impl ShellRuntime {
    pub fn new(boot_id: &str, squire_home: &Path) -> Result<Self> {
        let shell_bin_dir = launcher::ensure_launcher(squire_home)?;
        let base_dir = std::env::temp_dir().join("squire-shell");
        let dir_name = format!("{}-{boot_id}", std::process::id());
        sweep_stale_spill_dirs(&base_dir, &dir_name, wasm_processes::process_alive);
        Ok(Self {
            registry: Arc::new(Mutex::new(RegistryState::default())),
            tokens: Arc::new(tokens::TokenRegistry::default()),
            shell_bin_dir,
            spill_boot_dir: base_dir.join(&dir_name),
            max_processes: MAX_SHELL_PROCESSES,
        })
    }

    #[cfg(test)]
    fn with_config(spill_boot_dir: PathBuf, max_processes: usize) -> Self {
        Self {
            registry: Arc::new(Mutex::new(RegistryState::default())),
            tokens: Arc::new(tokens::TokenRegistry::default()),
            shell_bin_dir: spill_boot_dir.clone(),
            spill_boot_dir,
            max_processes,
        }
    }

    pub(crate) fn tokens(&self) -> &Arc<tokens::TokenRegistry> {
        &self.tokens
    }

    fn try_acquire_active(&self) -> Result<ActiveSlot> {
        let mut state = self.registry.lock().expect("shell registry");
        if state.active_count + state.detached.len() >= self.max_processes {
            bail!(
                "Shell process limit reached ({} active + {} detached, max {}). Wait for running or detached commands to finish before starting another.",
                state.active_count,
                state.detached.len(),
                self.max_processes
            );
        }
        state.active_count += 1;
        Ok(ActiveSlot {
            registry: self.registry.clone(),
            released: false,
        })
    }

    fn promote_to_detached(
        &self,
        mut slot: ActiveSlot,
        pgid: u32,
        owner: JobOwner,
    ) -> (CancellationToken, watch::Sender<bool>) {
        let stop = CancellationToken::new();
        let (done_tx, done_rx) = watch::channel(false);
        let mut state = self.registry.lock().expect("shell registry");
        if !slot.released {
            state.active_count = state.active_count.saturating_sub(1);
            slot.released = true;
        }
        state.detached.insert(
            pgid,
            DetachedHandle {
                owner,
                stop: stop.clone(),
                done: done_rx,
            },
        );
        (stop, done_tx)
    }

    fn remove_detached(&self, pgid: u32) {
        self.registry
            .lock()
            .expect("shell registry")
            .detached
            .remove(&pgid);
    }

    #[cfg(test)]
    fn counts(&self) -> (usize, usize) {
        let state = self.registry.lock().expect("shell registry");
        (state.active_count, state.detached.len())
    }

    fn take_matching(&self, predicate: impl Fn(&DetachedHandle) -> bool) -> Vec<DetachedHandle> {
        let mut state = self.registry.lock().expect("shell registry");
        let keys: Vec<u32> = state
            .detached
            .iter()
            .filter(|(_, h)| predicate(h))
            .map(|(&k, _)| k)
            .collect();
        keys.into_iter()
            .filter_map(|k| state.detached.remove(&k))
            .collect()
    }

    async fn stop_handles(handles: Vec<DetachedHandle>) {
        futures::future::join_all(handles.into_iter().map(|mut handle| async move {
            handle.stop.cancel();
            while !*handle.done.borrow_and_update() && handle.done.changed().await.is_ok() {}
        }))
        .await;
    }

    /// Signals detached process groups for `owner` to stop without waiting.
    pub(crate) fn cancel_owner(&self, owner: &JobOwner) {
        for handle in self.take_matching(|h| &h.owner == owner) {
            handle.stop.cancel();
        }
    }

    pub async fn shutdown(&self) {
        let handles = self.take_matching(|_| true);
        Self::stop_handles(handles).await;
    }
}

struct ActiveSlot {
    registry: Arc<Mutex<RegistryState>>,
    released: bool,
}

impl Drop for ActiveSlot {
    fn drop(&mut self) {
        if !self.released {
            let mut state = self.registry.lock().expect("shell registry");
            state.active_count = state.active_count.saturating_sub(1);
            self.released = true;
        }
    }
}

fn sweep_stale_spill_dirs(
    base_dir: &Path,
    current_dir_name: &str,
    is_pid_alive: impl Fn(u32) -> bool,
) {
    let Ok(entries) = std::fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == current_dir_name {
            continue;
        }
        let Some(pid) = name_str
            .split_once('-')
            .and_then(|(p, _)| p.parse::<u32>().ok())
        else {
            continue;
        };
        if !is_pid_alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

fn build_shell_path(shell_bin_dir: &Path, base_path: &OsString) -> Result<OsString> {
    let mut entries = vec![shell_bin_dir.to_path_buf()];
    entries.extend(std::env::split_paths(base_path));
    std::env::join_paths(entries).with_context(|| {
        format!(
            "failed to prepend {} to shell PATH",
            shell_bin_dir.display()
        )
    })
}

fn resolve_cwd(state: &AppState, requested: Option<&str>) -> Result<PathBuf> {
    if let Some(dir) = requested {
        return wasm_processes::validate_working_directory(dir).map_err(|msg| anyhow!("{msg}"));
    }
    if let Ok(root_set) = roots::snapshot(state) {
        if let Some(first) = root_set.visible().first().filter(|p| p.is_dir()) {
            return Ok(first.clone());
        }
    }
    util::home_dir()
}

/// Runs one `shell` call through `AppState`, returning a `ProducedResult`.
pub(crate) async fn run(
    state: &AppState,
    call_id: &str,
    request: ShellRequest,
    cancellation: CancellationToken,
    progress: ActionProgress,
    owner: JobOwner,
    run: Option<crate::routines::types::RunContext>,
) -> Result<ProducedResult> {
    let cwd = resolve_cwd(state, request.cwd.as_deref())?;
    let shell = resolved_shell()?.clone();
    let path_env = build_shell_path(&state.shell.shell_bin_dir, &state.config.command_path)?;
    let combined_budget = SHELL_INLINE_LIMIT_BYTES.min(
        state
            .config
            .settings
            .limits
            .command_output_limit_bytes
            .get(),
    );
    let hard_deadline =
        Duration::from_millis(state.config.settings.limits.action_max_runtime_ms.get());
    let deadline_instant = Instant::now()
        .checked_add(hard_deadline)
        .context("Shell deadline overflowed")?;

    let token_guard = state.shell.tokens().mint(
        owner.clone(),
        cancellation.clone(),
        progress,
        deadline_instant,
        call_id.to_string(),
        run,
    )?;
    let action_url = format!("http://127.0.0.1:{}/internal/action", state.config.web_port);
    let action_token = token_guard.secret().to_string();

    let run_result = run_inner(
        &state.shell,
        &shell,
        &request.command,
        &cwd,
        &path_env,
        (&action_url, &action_token),
        call_id,
        combined_budget,
        hard_deadline,
        DETACH_GRACE,
        cancellation,
        owner,
    )
    .await;

    let journaled = token_guard.finish_and_drain();
    let outcome = match run_result {
        Ok(outcome) => outcome,
        Err(error) => {
            let slots: Vec<AttachmentSlot> = journaled.into_iter().map(|(_, s)| s).collect();
            clean_staging(&slots);
            return Err(error);
        }
    };

    let value = serde_json::to_value(outcome).context("Failed to serialize shell outcome")?;
    if journaled.is_empty() {
        return Ok(ProducedResult::success(value));
    }
    let (attachments, slots): (Vec<Value>, Vec<AttachmentSlot>) = journaled.into_iter().unzip();
    Ok(ProducedResult {
        result: json!({ "structuredContent": value, "attachments": attachments }),
        attachments: slots,
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_inner(
    runtime: &Arc<ShellRuntime>,
    shell: &ShellProgram,
    command_str: &str,
    cwd: &Path,
    path_env: &OsString,
    action_bridge: (&str, &str),
    call_id: &str,
    combined_budget: usize,
    hard_deadline: Duration,
    detach_grace: Duration,
    cancellation: CancellationToken,
    owner: JobOwner,
) -> Result<ShellOutcome> {
    let slot = runtime.try_acquire_active()?;

    let mut command = tokio::process::Command::new(&shell.program);
    command
        .args(&shell.leading_args)
        .arg(command_str)
        .current_dir(cwd);
    command.env("PATH", path_env).env("PWD", cwd);
    for (name, value) in SHELL_EXTRA_ENV {
        command.env(name, value);
    }
    if let Ok(exe) = std::env::current_exe() {
        command.env("SQUIRE_EXE", exe);
    }
    let (action_url, action_token) = action_bridge;
    command
        .env("SQUIRE_ACTION_URL", action_url)
        .env("SQUIRE_ACTION_TOKEN", action_token);
    if shell.is_git_bash {
        command.env("MSYS_NO_PATHCONV", "1");
    }

    let mut group = SpawnedGroup::spawn(command, false)
        .with_context(|| format!("failed to start shell `{}`", shell.program.display()))?;
    let pid = group.pid();
    let detach_stop = CancellationToken::new();

    let out_task = tokio::spawn(drain_head_tail_spilled_until(
        group.take_stdout(),
        combined_budget,
        runtime.spill_boot_dir.join(format!("{call_id}.out")),
        SPILL_LIMIT_BYTES,
        detach_stop.clone(),
    ));
    let err_task = tokio::spawn(drain_head_tail_spilled_until(
        group.take_stderr(),
        combined_budget,
        runtime.spill_boot_dir.join(format!("{call_id}.err")),
        SPILL_LIMIT_BYTES,
        detach_stop.clone(),
    ));

    let status = match tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(anyhow!("Shell command was cancelled.")),
        _ = tokio::time::sleep(hard_deadline) => Err(anyhow!(
            "Shell command exceeded the maximum runtime limit ({}s).",
            hard_deadline.as_secs()
        )),
        wait_res = group.wait_leader() => Ok(wait_res.context("failed waiting for shell process")?),
    } {
        Ok(status) => status,
        Err(error) => {
            group.terminate_graceful().await;
            detach_stop.cancel();
            let _ = tokio::join!(out_task, err_task);
            return Err(error);
        }
    };

    let mut both_pipes = Box::pin(async { tokio::join!(out_task, err_task) });
    let (out_joined, err_joined, grace_expired) = tokio::select! {
        biased;
        _ = cancellation.cancelled() => {
            group.terminate_graceful().await;
            detach_stop.cancel();
            let _ = both_pipes.await;
            bail!("Shell command was cancelled.");
        }
        (o, e) = &mut both_pipes => (o, e, false),
        _ = tokio::time::sleep(detach_grace) => {
            detach_stop.cancel();
            let (o, e) = both_pipes.await;
            (o, e, true)
        }
    };

    let (out_stream, remaining_out) = out_joined
        .context("stdout drain task panicked")?
        .map_err(|msg| anyhow!("failed reading shell stdout: {msg}"))?;
    let (err_stream, remaining_err) = err_joined
        .context("stderr drain task panicked")?
        .map_err(|msg| anyhow!("failed reading shell stderr: {msg}"))?;

    let pipes_open = remaining_out.is_some() || remaining_err.is_some();
    let has_survivors = (grace_expired && pipes_open) || group.has_active_processes();

    let mut detached_pgid = None;
    if has_survivors {
        if let (Some(pgid), Some(detached)) = (pid, group.into_detached()) {
            let (stop, done_tx) = runtime.promote_to_detached(slot, pgid, owner);
            detached_pgid = Some(pgid);
            spawn_detached_drain(
                runtime.clone(),
                pgid,
                detached,
                remaining_out,
                remaining_err,
                stop,
                done_tx,
            );
        }
    } else {
        group.disarm();
    }

    let (out_fmt, err_fmt) = finalize_combined(out_stream, err_stream, combined_budget)
        .await
        .map_err(|msg| anyhow!("{msg}"))?;
    let decoded = decode_exit_status(status);
    let output_files = match (&out_fmt.spill_file, &err_fmt.spill_file) {
        (None, None) => None,
        (out_p, err_p) => Some(OutputFiles {
            stdout: out_p.as_ref().map(|p| p.display().to_string()),
            stderr: err_p.as_ref().map(|p| p.display().to_string()),
        }),
    };

    Ok(ShellOutcome {
        stdout: out_fmt.text,
        stderr: err_fmt.text,
        exit_code: decoded.exit_code,
        signal: decoded.signal,
        stdout_truncated: out_fmt.truncated,
        stderr_truncated: err_fmt.truncated,
        output_files,
        detached_pgid,
    })
}

async fn drain_to_sink<R: tokio::io::AsyncRead + Unpin>(pipe: Option<R>) {
    if let Some(mut p) = pipe {
        let _ = tokio::io::copy(&mut p, &mut tokio::io::sink()).await;
    }
}

/// Drains remaining open pipes of a detached process tree into `tokio::io::sink()`
/// (preventing `EPIPE`), caps lifetime at `wasm_processes::MAX_PROCESS_LIFETIME`,
/// waits for the tree to exit or for owner/shutdown `stop`, and unregisters it cleanly.
fn spawn_detached_drain(
    runtime: Arc<ShellRuntime>,
    pgid: u32,
    mut child: DetachedChild,
    stdout: Option<tokio::process::ChildStdout>,
    stderr: Option<tokio::process::ChildStderr>,
    stop: CancellationToken,
    done_tx: watch::Sender<bool>,
) {
    tokio::spawn(async move {
        let drain_and_wait = async {
            tokio::join!(drain_to_sink(stdout), drain_to_sink(stderr));
            child.wait_all_exited(pgid).await;
        };

        let timed_out_or_stopped = tokio::select! {
            biased;
            _ = stop.cancelled() => true,
            _ = tokio::time::sleep(wasm_processes::MAX_PROCESS_LIFETIME) => true,
            _ = drain_and_wait => false,
        };
        if timed_out_or_stopped {
            child.terminate_graceful(Some(pgid), false).await;
        }

        runtime.remove_detached(pgid);
        let _ = done_tx.send(true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use tempfile::TempDir;

    fn test_shell() -> ShellProgram {
        ShellProgram {
            program: PathBuf::from("/bin/sh"),
            leading_args: vec!["-c".into()],
            dialect: "sh".into(),
            is_git_bash: false,
        }
    }

    #[test]
    fn request_strips_thread_id_and_rejects_unknown_fields() {
        let parsed = ShellRequest::parse(json!({
            "command": "echo hi",
            "summary": "Print greeting",
            "cwd": "/tmp",
            "thread_id": "abc123"
        }))
        .unwrap();
        assert_eq!(parsed.command, "echo hi");
        assert_eq!(parsed.summary, "Print greeting");
        assert_eq!(parsed.cwd.as_deref(), Some("/tmp"));
        assert!(ShellRequest::parse(json!({ "command": "echo hi" })).is_err());
        assert!(ShellRequest::parse(json!({ "command": "echo hi", "summary": "  " })).is_err());
        assert!(ShellRequest::parse(
            json!({ "command": "echo hi", "summary": "Greet", "bogus": true })
        )
        .is_err());
        assert!(ShellRequest::parse(json!({ "command": "", "summary": "Empty" })).is_err());
    }

    #[test]
    fn unix_shell_resolution_table() {
        let existing: HashSet<&str> = ["/bin/zsh", "/bin/bash", "/usr/bin/fish", "/bin/sh"]
            .into_iter()
            .collect();
        let exists = |p: &Path| existing.contains(p.to_str().unwrap_or(""));

        assert_eq!(resolve_unix_shell(Some("/bin/zsh"), exists).dialect, "zsh");
        assert_eq!(
            resolve_unix_shell(Some("/bin/bash"), exists).dialect,
            "bash"
        );
        assert_eq!(
            resolve_unix_shell(Some("/usr/bin/fish"), exists).dialect,
            "sh"
        );
        assert_eq!(
            resolve_unix_shell(Some("/nonexistent/zsh"), exists).dialect,
            "sh"
        );
        assert_eq!(resolve_unix_shell(None, exists).dialect, "sh");
    }

    #[cfg(windows)]
    #[test]
    fn windows_git_bash_resolution_excludes_wsl_and_windowsapps() {
        let wsl_only: HashSet<&str> = [
            "C:\\Windows\\System32\\bash.exe",
            "C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps\\bash.exe",
        ]
        .into_iter()
        .collect();
        let path_env = OsString::from(
            "C:\\Windows\\System32;C:\\Users\\me\\AppData\\Local\\Microsoft\\WindowsApps",
        );
        assert!(resolve_windows_git_bash(
            Some(Path::new("C:\\Program Files")),
            Some(Path::new("C:\\Users\\me\\AppData\\Local")),
            Some(&path_env),
            |p| wsl_only.contains(p.to_str().unwrap_or("")),
        )
        .is_none());

        let git_path = Path::new("C:\\Program Files")
            .join("Git")
            .join("bin")
            .join("bash.exe");
        let found = resolve_windows_git_bash(
            Some(Path::new("C:\\Program Files")),
            None,
            Some(&path_env),
            |p| p == git_path,
        )
        .unwrap();
        assert_eq!(found.program, git_path);
        assert!(found.is_git_bash);

        // Custom Git install (e.g. Scoop / D:\Git): PATH has `D:\Git\cmd`, deriving `D:\Git\bin\bash.exe`.
        let custom_cmd_dir = PathBuf::from("D:/Git/cmd");
        let custom_git = custom_cmd_dir.join("git.exe");
        let custom_bash = PathBuf::from("D:/Git/bin/bash.exe");
        let custom_path = OsString::from("D:/Git/cmd");
        let from_git = resolve_windows_git_bash(None, None, Some(&custom_path), |p| {
            p == custom_git || p == custom_bash
        })
        .unwrap();
        assert_eq!(from_git.program, custom_bash);
        assert!(from_git.is_git_bash);
    }

    #[test]
    fn pid_aware_spill_sweep_skips_current_and_live_pids() {
        let dir = TempDir::new().unwrap();
        for name in ["100-current", "200-other", "300-stale", "notes"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        sweep_stale_spill_dirs(dir.path(), "100-current", |pid| pid == 200);
        assert!(dir.path().join("100-current").exists());
        assert!(dir.path().join("200-other").exists());
        assert!(!dir.path().join("300-stale").exists());
        assert!(dir.path().join("notes").exists());
    }

    #[test]
    fn max_shell_processes_cap_blocks_excess() {
        let dir = TempDir::new().unwrap();
        let runtime = ShellRuntime::with_config(dir.path().to_path_buf(), 2);
        let slot1 = runtime.try_acquire_active().unwrap();
        let slot2 = runtime.try_acquire_active().unwrap();
        assert!(runtime.try_acquire_active().is_err());
        assert_eq!(runtime.counts(), (2, 0));

        let _ = runtime.promote_to_detached(slot2, 999_999, JobOwner::Thread("t1".into()));
        assert_eq!(runtime.counts(), (1, 1));
        assert!(runtime.try_acquire_active().is_err());

        drop(slot1);
        assert_eq!(runtime.counts(), (0, 1));
        let _slot3 = runtime.try_acquire_active().unwrap();
        assert_eq!(runtime.counts(), (1, 1));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn env_defaults_and_non_zero_exit_return_data() {
        let dir = TempDir::new().unwrap();
        let runtime = Arc::new(ShellRuntime::with_config(dir.path().join("spill"), 8));
        let path_env = std::env::var_os("PATH").unwrap_or_default();

        let outcome = run_inner(
            &runtime,
            &test_shell(),
            "printf '%s|%s|%s|%s|%s|%s' \"$PAGER\" \"$GIT_EDITOR\" \"$GIT_TERMINAL_PROMPT\" \"$TERM\" \"$SQUIRE_ACTION_URL\" \"$SQUIRE_ACTION_TOKEN\"; echo errline >&2; exit 7",
            dir.path(),
            &path_env,
            ("http://127.0.0.1:4296/internal/action", "tok123"),
            "c1",
            SHELL_INLINE_LIMIT_BYTES,
            Duration::from_secs(10),
            DETACH_GRACE,
            CancellationToken::new(),
            JobOwner::Conversation("conv1".into()),
        )
        .await
        .unwrap();

        assert_eq!(
            outcome.stdout,
            "cat|false|0|dumb|http://127.0.0.1:4296/internal/action|tok123"
        );
        assert_eq!(outcome.stderr, "errline\n");
        assert_eq!(outcome.exit_code, 7);
        assert!(outcome.detached_pgid.is_none());
        assert!(outcome.signal.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hard_deadline_kills_attached_process_group() {
        let dir = TempDir::new().unwrap();
        let runtime = Arc::new(ShellRuntime::with_config(dir.path().join("spill"), 8));
        let path_env = std::env::var_os("PATH").unwrap_or_default();

        let err = run_inner(
            &runtime,
            &test_shell(),
            "sleep 30",
            dir.path(),
            &path_env,
            ("http://127.0.0.1:0/internal/action", "tok"),
            "c-deadline",
            SHELL_INLINE_LIMIT_BYTES,
            Duration::from_millis(200),
            DETACH_GRACE,
            CancellationToken::new(),
            JobOwner::Conversation("conv1".into()),
        )
        .await
        .unwrap_err();

        assert!(err.to_string().contains("maximum runtime limit"));
        assert_eq!(runtime.counts(), (0, 0));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detached_child_reports_pgid_for_open_and_redirected_pipes_and_stops_on_shutdown() {
        let dir = TempDir::new().unwrap();
        let pid_file = dir.path().join("bg.pid");
        let runtime = Arc::new(ShellRuntime::with_config(dir.path().join("spill"), 8));
        let path_env = std::env::var_os("PATH").unwrap_or_default();
        let cmd = format!(
            "(echo started; while true; do echo tick; sleep 0.1; done) & echo $! > \"{}\"",
            pid_file.display()
        );

        let outcome = run_inner(
            &runtime,
            &test_shell(),
            &cmd,
            dir.path(),
            &path_env,
            ("http://127.0.0.1:0/internal/action", "tok"),
            "c-detach",
            SHELL_INLINE_LIMIT_BYTES,
            Duration::from_secs(10),
            Duration::from_millis(250),
            CancellationToken::new(),
            JobOwner::Conversation("conv-detach".into()),
        )
        .await
        .unwrap();

        assert!(outcome.detached_pgid.is_some());
        assert_eq!(outcome.exit_code, 0);
        assert!(outcome.stdout.contains("started"));
        assert_eq!(runtime.counts(), (0, 1));

        let bg_pid: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(wasm_processes::process_alive(bg_pid));

        // Redirected background command closes pipes immediately yet still reports `detachedPgid`.
        let redir_pid_file = dir.path().join("redir.pid");
        let redir_cmd = format!(
            "sleep 30 >/dev/null 2>&1 & echo $! > \"{}\"",
            redir_pid_file.display()
        );
        let redir = run_inner(
            &runtime,
            &test_shell(),
            &redir_cmd,
            dir.path(),
            &path_env,
            ("http://127.0.0.1:0/internal/action", "tok"),
            "c-detach-redir",
            SHELL_INLINE_LIMIT_BYTES,
            Duration::from_secs(10),
            Duration::from_millis(250),
            CancellationToken::new(),
            JobOwner::Conversation("conv-detach".into()),
        )
        .await
        .unwrap();
        assert!(redir.detached_pgid.is_some());
        assert_eq!(runtime.counts(), (0, 2));
        let redir_pid: u32 = std::fs::read_to_string(&redir_pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(wasm_processes::process_alive(redir_pid));

        runtime.shutdown().await;
        assert_eq!(runtime.counts(), (0, 0));
        assert!(!wasm_processes::process_alive(bg_pid));
        assert!(!wasm_processes::process_alive(redir_pid));
    }
}
