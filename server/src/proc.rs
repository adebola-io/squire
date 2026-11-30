//! Shared process-group spawning (`process-wrap`), signal decoding, and
//! bounded/spilled pipe draining.

use process_wrap::tokio::{ChildWrapper, CommandWrap};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// Combined inline output budget across `stdout` and `stderr` for `shell` calls.
pub(crate) const SHELL_INLINE_LIMIT_BYTES: usize = 24 * 1024;
/// Maximum bytes written to a single spill file before discarding the rest.
pub(crate) const SPILL_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// Grace period between `SIGTERM` and `SIGKILL` on stop.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(2);
/// Settle time after `SIGKILL` before giving up.
pub(crate) const KILL_SETTLE: Duration = Duration::from_secs(1);

/// Decoded process exit status, following POSIX `128 + signal` convention on Unix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedExit {
    pub exit_code: i32,
    pub signal: Option<&'static str>,
}

pub(crate) fn decode_exit_status(status: ExitStatus) -> DecodedExit {
    if let Some(code) = status.code() {
        return DecodedExit {
            exit_code: code,
            signal: None,
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return DecodedExit {
                exit_code: 128 + sig,
                signal: signal_name(sig),
            };
        }
    }
    DecodedExit {
        exit_code: -1,
        signal: None,
    }
}

#[cfg(unix)]
pub(crate) fn signal_name(sig: i32) -> Option<&'static str> {
    Some(match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        libc::SIGCHLD => "SIGCHLD",
        libc::SIGCONT => "SIGCONT",
        libc::SIGSTOP => "SIGSTOP",
        libc::SIGTSTP => "SIGTSTP",
        libc::SIGTTIN => "SIGTTIN",
        libc::SIGTTOU => "SIGTTOU",
        libc::SIGURG => "SIGURG",
        libc::SIGXCPU => "SIGXCPU",
        libc::SIGXFSZ => "SIGXFSZ",
        libc::SIGVTALRM => "SIGVTALRM",
        libc::SIGPROF => "SIGPROF",
        libc::SIGWINCH => "SIGWINCH",
        libc::SIGIO => "SIGIO",
        libc::SIGSYS => "SIGSYS",
        _ => return None,
    })
}

#[cfg(windows)]
#[derive(Debug)]
pub(crate) struct OwnedJobHandle(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for OwnedJobHandle {}
#[cfg(windows)]
unsafe impl Sync for OwnedJobHandle {}

#[cfg(windows)]
impl Drop for OwnedJobHandle {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(windows)]
impl OwnedJobHandle {
    pub(crate) fn has_active_processes(&self) -> bool {
        use windows::Win32::System::JobObjects::{
            JobObjectBasicAccountingInformation, QueryInformationJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        };
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                Some(self.0),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut _) as *mut _,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        };
        ok.is_ok() && info.ActiveProcesses > 0
    }
}

/// Attaches a secondary accounting Job Object in `post_spawn` (while the child
/// is still suspended by `JobObject`) so Squire can accurately query whether
/// any process in the tree is still alive without relying on `process-wrap`'s
/// single-event `JobObjectChild::wait()`.
#[cfg(windows)]
#[derive(Debug)]
struct WindowsAccountingJob(std::sync::Arc<std::sync::OnceLock<OwnedJobHandle>>);

#[cfg(windows)]
impl process_wrap::tokio::CommandWrapper for WindowsAccountingJob {
    fn post_spawn(
        &mut self,
        _command: &mut tokio::process::Command,
        child: &mut tokio::process::Child,
        _core: &CommandWrap,
    ) -> std::io::Result<()> {
        use windows::Win32::{
            Foundation::HANDLE,
            System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW},
        };
        let Some(raw) = child.raw_handle() else {
            return Ok(());
        };
        let job = unsafe { CreateJobObjectW(None, None) }.map_err(std::io::Error::other)?;
        let owned = OwnedJobHandle(job);
        unsafe { AssignProcessToJobObject(owned.0, HANDLE(raw)) }.map_err(std::io::Error::other)?;
        let _ = self.0.set(owned);
        Ok(())
    }
}

/// Ownership of a detached process tree transferred out of [`SpawnedGroup`].
pub(crate) struct DetachedChild {
    child: Box<dyn ChildWrapper>,
    #[cfg(windows)]
    accounting_job: std::sync::Arc<std::sync::OnceLock<OwnedJobHandle>>,
}

impl DetachedChild {
    /// Waits until every process in the detached tree has exited.
    pub(crate) async fn wait_all_exited(&mut self, pgid: u32) {
        #[cfg(unix)]
        while crate::wasm_processes::group_alive(pgid) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        #[cfg(windows)]
        {
            let _ = pgid;
            if let Some(job) = self.accounting_job.get() {
                while job.has_active_processes() {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            } else {
                let _ = self.child.wait().await;
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = pgid;
            let _ = self.child.wait().await;
        }
    }

    pub(crate) async fn terminate_graceful(&mut self, pgid: Option<u32>, reap_leader: bool) {
        #[cfg(windows)]
        {
            let _ = (pgid, reap_leader);
            let _ = self.child.start_kill();
            if let Some(job) = self.accounting_job.get() {
                let deadline = tokio::time::Instant::now() + STOP_GRACE;
                while tokio::time::Instant::now() < deadline && job.has_active_processes() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            } else {
                let _ = tokio::time::timeout(STOP_GRACE, self.child.wait()).await;
            }
        }
        #[cfg(not(windows))]
        terminate_wrapper_graceful(self.child.as_mut(), pgid, reap_leader).await;
    }
}

/// A child spawned via `process-wrap` in its own Unix session (`ProcessSession`)
/// or Windows Job Object (`JobObject` + `CREATE_NO_WINDOW`), with null stdin
/// and piped stdout/stderr.
///
/// Unless disarmed or moved into a detached handle, dropping kills the tree.
pub(crate) struct SpawnedGroup {
    child: Option<Box<dyn ChildWrapper>>,
    pid: Option<u32>,
    disarmed: bool,
    #[cfg(windows)]
    accounting_job: std::sync::Arc<std::sync::OnceLock<OwnedJobHandle>>,
}

impl SpawnedGroup {
    pub(crate) fn spawn(
        mut command: tokio::process::Command,
        piped_stdin: bool,
    ) -> std::io::Result<Self> {
        for (name, value) in crate::wasm_processes::NONINTERACTIVE_ENV {
            command.env(name, value);
        }
        command
            .stdin(if piped_stdin {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);

        let mut wrap = CommandWrap::from(command);
        #[cfg(unix)]
        wrap.wrap(process_wrap::tokio::ProcessSession);
        #[cfg(windows)]
        let accounting_job = std::sync::Arc::new(std::sync::OnceLock::new());
        #[cfg(windows)]
        {
            wrap.wrap(process_wrap::tokio::CreationFlags(
                windows::Win32::System::Threading::CREATE_NO_WINDOW,
            ));
            wrap.wrap(WindowsAccountingJob(accounting_job.clone()));
            wrap.wrap(process_wrap::tokio::JobObject);
        }

        let child = wrap.spawn()?;
        let pid = child.id();
        Ok(Self {
            child: Some(child),
            pid,
            disarmed: false,
            #[cfg(windows)]
            accounting_job,
        })
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// Whether any process in this group/job tree is still running.
    pub(crate) fn has_active_processes(&self) -> bool {
        #[cfg(unix)]
        {
            self.pid.is_some_and(crate::wasm_processes::group_alive)
        }
        #[cfg(windows)]
        {
            self.accounting_job
                .get()
                .is_some_and(OwnedJobHandle::has_active_processes)
        }
        #[cfg(not(any(unix, windows)))]
        {
            false
        }
    }

    pub(crate) fn take_stdin(&mut self) -> Option<tokio::process::ChildStdin> {
        self.child.as_mut()?.stdin().take()
    }

    pub(crate) fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.child.as_mut()?.stdout().take()
    }

    pub(crate) fn take_stderr(&mut self) -> Option<tokio::process::ChildStderr> {
        self.child.as_mut()?.stderr().take()
    }

    /// Waits for the **leader** process to exit (without blocking on detached
    /// grandchildren so `DETACH_GRACE` can trigger cleanly).
    pub(crate) async fn wait_leader(&mut self) -> std::io::Result<ExitStatus> {
        let child = self.child.as_mut().expect("child present");
        child.inner_mut().wait().await
    }

    /// Disarms the drop kill-guard (used after clean exit).
    pub(crate) fn disarm(&mut self) {
        self.disarmed = true;
    }

    /// Transfers ownership of the wrapped child (and its Job Object / process
    /// group handle) out for detached lifecycle tracking, disarming drop kill.
    pub(crate) fn into_detached(mut self) -> Option<DetachedChild> {
        self.disarmed = true;
        Some(DetachedChild {
            child: self.child.take()?,
            #[cfg(windows)]
            accounting_job: self.accounting_job.clone(),
        })
    }

    /// Gracefully stops the entire process tree while reaping the leader,
    /// then disarms the drop guard.
    pub(crate) async fn terminate_graceful(&mut self) {
        self.disarmed = true;
        let pgid = self.pid;
        if let Some(child) = self.child.as_mut() {
            #[cfg(windows)]
            {
                let _ = pgid;
                let _ = child.start_kill();
                let deadline = tokio::time::Instant::now() + STOP_GRACE;
                let _ = tokio::time::timeout_at(deadline, child.inner_mut().wait()).await;
                if let Some(job) = self.accounting_job.get() {
                    while tokio::time::Instant::now() < deadline && job.has_active_processes() {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
            #[cfg(not(windows))]
            terminate_wrapper_graceful(child.as_mut(), pgid, true).await;
        }
    }
}

impl Drop for SpawnedGroup {
    fn drop(&mut self) {
        if !self.disarmed {
            if let Some(child) = self.child.as_mut() {
                let _ = child.start_kill();
            }
        }
    }
}

/// Gracefully stops a `process-wrap` child tree: `SIGTERM` → grace polling the
/// process group → `SIGKILL` on Unix; `TerminateJobObject` (`start_kill`) on
/// Windows. Reaps the leader concurrently when `reap_leader` is true.
#[cfg(not(windows))]
pub(crate) async fn terminate_wrapper_graceful(
    child: &mut dyn ChildWrapper,
    pgid: Option<u32>,
    reap_leader: bool,
) {
    #[cfg(unix)]
    {
        let pgid = pgid.or_else(|| child.id());
        let _ = child.signal(libc::SIGTERM);
        let deadline = tokio::time::Instant::now() + STOP_GRACE;
        let mut leader_reaped = !reap_leader;
        if reap_leader
            && tokio::time::timeout_at(deadline, child.inner_mut().wait())
                .await
                .is_ok()
        {
            leader_reaped = true;
        }
        if let Some(pgid) = pgid {
            while tokio::time::Instant::now() < deadline && crate::wasm_processes::group_alive(pgid)
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            if crate::wasm_processes::group_alive(pgid) {
                let _ = child.start_kill();
                let settle = tokio::time::Instant::now() + KILL_SETTLE;
                if !leader_reaped {
                    let _ = tokio::time::timeout_at(settle, child.inner_mut().wait()).await;
                }
                while tokio::time::Instant::now() < settle
                    && crate::wasm_processes::group_alive(pgid)
                {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        } else if !leader_reaped {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(KILL_SETTLE, child.inner_mut().wait()).await;
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (pgid, reap_leader);
        let _ = child.start_kill();
        let _ = tokio::time::timeout(STOP_GRACE, child.wait()).await;
    }
}

/// Drains one piped stream to EOF, retaining at most `limit` leading bytes.
pub(crate) async fn drain_bounded<R: AsyncRead + Unpin>(
    reader: Option<R>,
    limit: usize,
) -> std::result::Result<(Vec<u8>, bool), String> {
    let Some(mut reader) = reader else {
        return Ok((Vec::new(), false));
    };
    let mut retained = Vec::with_capacity(limit.min(8192));
    let mut truncated = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => return Ok((retained, truncated)),
            Ok(n) => {
                let take = limit.saturating_sub(retained.len()).min(n);
                retained.extend_from_slice(&chunk[..take]);
                truncated |= n > take;
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Rendered inline output for one stream after applying the combined budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormattedStream {
    pub text: String,
    pub truncated: bool,
    pub spill_file: Option<PathBuf>,
}

/// Raw capture from draining a single stream with lazy spill-on-overflow.
pub(crate) struct SpilledStream {
    spill_path: PathBuf,
    spill_limit: usize,
    total_bytes: usize,
    storage: StreamStorage,
}

enum StreamStorage {
    Inline(Vec<u8>),
    Spilled { head: Vec<u8>, tail: VecDeque<u8> },
}

impl SpilledStream {
    pub(crate) fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub(crate) async fn finalize(self, allowance: usize) -> Result<FormattedStream, String> {
        let head_budget = allowance / 6;
        let tail_budget = allowance.saturating_sub(head_budget);
        let (head_slice, tail_slice) = match self.storage {
            StreamStorage::Inline(buf) if buf.len() <= allowance => {
                return Ok(FormattedStream {
                    text: String::from_utf8_lossy(&buf).into_owned(),
                    truncated: false,
                    spill_file: None,
                });
            }
            StreamStorage::Inline(buf) => {
                let mut sink = SpillWriter::open(&self.spill_path, self.spill_limit).await?;
                sink.write(&buf).await?;
                sink.flush().await?;
                let head_end = utf8_floor(&buf, head_budget);
                let tail_start =
                    utf8_ceil(&buf, buf.len().saturating_sub(tail_budget).max(head_end));
                (buf[..head_end].to_vec(), buf[tail_start..].to_vec())
            }
            StreamStorage::Spilled { head, mut tail } => {
                let head_end = utf8_floor(&head, head_budget.min(head.len()));
                let tail_bytes = tail.make_contiguous();
                let tail_start =
                    utf8_ceil(tail_bytes, tail_bytes.len().saturating_sub(tail_budget));
                (head[..head_end].to_vec(), tail_bytes[tail_start..].to_vec())
            }
        };
        let omitted = self
            .total_bytes
            .saturating_sub(head_slice.len() + tail_slice.len());
        let text = format!(
            "{}\n… [{omitted} bytes omitted; full output in {}] …\n{}",
            String::from_utf8_lossy(&head_slice),
            self.spill_path.display(),
            String::from_utf8_lossy(&tail_slice),
        );
        Ok(FormattedStream {
            text,
            truncated: true,
            spill_file: Some(self.spill_path),
        })
    }
}

/// Applies the combined inline budget across `stdout` and `stderr`: each stream
/// gets at least half guaranteed, and unused budget transfers to the other.
pub(crate) async fn finalize_combined(
    stdout: SpilledStream,
    stderr: SpilledStream,
    combined_budget: usize,
) -> Result<(FormattedStream, FormattedStream), String> {
    let half = combined_budget / 2;
    let (out_len, err_len) = (stdout.total_bytes(), stderr.total_bytes());
    let (out_allow, err_allow) = if out_len <= half && err_len > half {
        (out_len, combined_budget.saturating_sub(out_len))
    } else if err_len <= half && out_len > half {
        (combined_budget.saturating_sub(err_len), err_len)
    } else {
        (half, combined_budget.saturating_sub(half))
    };
    tokio::try_join!(stdout.finalize(out_allow), stderr.finalize(err_allow))
}

/// Drains one piped stream with head+tail retention and lazy spill-on-overflow.
/// Stops early if `stop` fires and returns the still-open reader so detached
/// children never see `EPIPE`.
pub(crate) async fn drain_head_tail_spilled_until<R: AsyncRead + Unpin>(
    reader: Option<R>,
    max_inline: usize,
    spill_path: PathBuf,
    spill_limit: usize,
    stop: CancellationToken,
) -> Result<(SpilledStream, Option<R>), String> {
    let Some(mut reader) = reader else {
        return Ok((
            SpilledStream {
                spill_path,
                spill_limit,
                total_bytes: 0,
                storage: StreamStorage::Inline(Vec::new()),
            },
            None,
        ));
    };

    let head_cap = max_inline / 6;
    let tail_cap = max_inline.saturating_sub(head_cap);
    let mut total_bytes = 0usize;
    let mut inline = Some(Vec::with_capacity(max_inline.min(8192)));
    let mut head = Vec::new();
    let mut tail = VecDeque::new();
    let mut spill: Option<SpillWriter> = None;
    let mut chunk = [0u8; 8192];

    let remaining = loop {
        let read_res = tokio::select! {
            biased;
            _ = stop.cancelled() => break Some(reader),
            res = reader.read(&mut chunk) => res,
        };
        let n = match read_res {
            Ok(0) => break None,
            Ok(n) => n,
            Err(error) => return Err(error.to_string()),
        };
        let slice = &chunk[..n];
        total_bytes = total_bytes.saturating_add(n);

        if let Some(buf) = inline.as_mut() {
            if buf.len() + n <= max_inline {
                buf.extend_from_slice(slice);
                continue;
            }
            let prior = inline.take().expect("inline buffer");
            let mut writer = SpillWriter::open(&spill_path, spill_limit).await?;
            writer.write(&prior).await?;
            head.reserve(head_cap);
            head.extend_from_slice(&prior[..prior.len().min(head_cap)]);
            tail.reserve(tail_cap);
            push_tail(&mut tail, &prior, tail_cap);
            spill = Some(writer);
        }

        if let Some(writer) = spill.as_mut() {
            writer.write(slice).await?;
        }
        if head.len() < head_cap {
            let take = (head_cap - head.len()).min(n);
            head.extend_from_slice(&slice[..take]);
        }
        push_tail(&mut tail, slice, tail_cap);
    };

    if let Some(mut writer) = spill {
        writer.flush().await?;
    }

    let storage = match inline {
        Some(buf) => StreamStorage::Inline(buf),
        None => StreamStorage::Spilled { head, tail },
    };
    Ok((
        SpilledStream {
            spill_path,
            spill_limit,
            total_bytes,
            storage,
        },
        remaining,
    ))
}

struct SpillWriter {
    file: Option<tokio::fs::File>,
    limit: usize,
    written: usize,
}

impl SpillWriter {
    async fn open(path: &Path, limit: usize) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|e| {
                format!("failed to create spill directory {}: {e}", parent.display())
            })?;
            #[cfg(unix)]
            set_mode(parent, 0o700).await?;
        }
        let mut opts = tokio::fs::OpenOptions::new();
        opts.create(true).truncate(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let file = opts
            .open(path)
            .await
            .map_err(|e| format!("failed to create spill file {}: {e}", path.display()))?;
        #[cfg(unix)]
        set_mode(path, 0o600).await?;
        Ok(Self {
            file: Some(file),
            limit,
            written: 0,
        })
    }

    async fn write(&mut self, chunk: &[u8]) -> Result<(), String> {
        let Some(file) = self.file.as_mut() else {
            return Ok(());
        };
        let remaining = self.limit.saturating_sub(self.written);
        if chunk.len() <= remaining {
            file.write_all(chunk)
                .await
                .map_err(|e| format!("failed to write spill file: {e}"))?;
            self.written += chunk.len();
        } else {
            if remaining > 0 {
                file.write_all(&chunk[..remaining])
                    .await
                    .map_err(|e| format!("failed to write spill file: {e}"))?;
                self.written += remaining;
            }
            let marker = format!(
                "\n… [spill file truncated at {} bytes; remaining output discarded] …\n",
                self.limit
            );
            file.write_all(marker.as_bytes())
                .await
                .map_err(|e| format!("failed to write spill truncation marker: {e}"))?;
            let _ = file.flush().await;
            self.file = None;
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<(), String> {
        if let Some(file) = self.file.as_mut() {
            file.flush()
                .await
                .map_err(|e| format!("failed to flush spill file: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(unix)]
async fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .await
        .map_err(|e| format!("failed to set permissions on {}: {e}", path.display()))
}

fn push_tail(tail: &mut VecDeque<u8>, chunk: &[u8], cap: usize) {
    if cap == 0 {
        return;
    }
    if chunk.len() >= cap {
        tail.clear();
        tail.extend(&chunk[chunk.len() - cap..]);
    } else {
        let excess = (tail.len() + chunk.len()).saturating_sub(cap);
        if excess > 0 {
            tail.drain(..excess);
        }
        tail.extend(chunk);
    }
}

fn utf8_floor(bytes: &[u8], max_len: usize) -> usize {
    if max_len >= bytes.len() || max_len == 0 {
        return max_len.min(bytes.len());
    }
    for idx in (max_len.saturating_sub(3)..max_len).rev() {
        let b = bytes[idx];
        if (b & 0xC0) != 0x80 {
            let width = if b < 0x80 {
                1
            } else if (b & 0xE0) == 0xC0 {
                2
            } else if (b & 0xF0) == 0xE0 {
                3
            } else if (b & 0xF8) == 0xF0 {
                4
            } else {
                1
            };
            return if idx + width > max_len { idx } else { max_len };
        }
    }
    max_len
}

fn utf8_ceil(bytes: &[u8], start: usize) -> usize {
    let mut pos = start.min(bytes.len());
    let limit = (pos + 3).min(bytes.len());
    while pos < limit && (bytes[pos] & 0xC0) == 0x80 {
        pos += 1;
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;

    async fn drain_head_tail_spilled<R: AsyncRead + Unpin>(
        reader: Option<R>,
        max_inline: usize,
        spill_path: PathBuf,
        spill_limit: usize,
    ) -> Result<SpilledStream, String> {
        let (stream, _) = drain_head_tail_spilled_until(
            reader,
            max_inline,
            spill_path,
            spill_limit,
            CancellationToken::new(),
        )
        .await?;
        Ok(stream)
    }

    #[tokio::test]
    async fn under_cap_creates_no_spill_file() {
        let dir = TempDir::new().unwrap();
        let spill = dir.path().join("boot").join("call.out");
        let captured = drain_head_tail_spilled(
            Some(Cursor::new(b"hello world\n".as_slice())),
            SHELL_INLINE_LIMIT_BYTES,
            spill.clone(),
            SPILL_LIMIT_BYTES,
        )
        .await
        .unwrap();
        let formatted = captured.finalize(SHELL_INLINE_LIMIT_BYTES).await.unwrap();
        assert_eq!(formatted.text, "hello world\n");
        assert!(!formatted.truncated);
        assert!(formatted.spill_file.is_none());
        assert!(!spill.exists());
    }

    #[tokio::test]
    async fn over_cap_keeps_head_and_tail_and_writes_private_spill() {
        let dir = TempDir::new().unwrap();
        let boot_dir = dir.path().join("boot");
        let spill = boot_dir.join("call.out");
        let mut input = Vec::new();
        input.extend_from_slice(b"HEAD_MARKER_START:");
        input.resize(40_000, b'x');
        input.extend_from_slice(b":TAIL_MARKER_END");

        let captured = drain_head_tail_spilled(
            Some(Cursor::new(input.as_slice())),
            SHELL_INLINE_LIMIT_BYTES,
            spill.clone(),
            SPILL_LIMIT_BYTES,
        )
        .await
        .unwrap();
        let formatted = captured.finalize(SHELL_INLINE_LIMIT_BYTES).await.unwrap();
        assert!(formatted.truncated);
        assert_eq!(formatted.spill_file.as_deref(), Some(spill.as_path()));
        assert!(formatted.text.starts_with("HEAD_MARKER_START:"));
        assert!(formatted.text.ends_with(":TAIL_MARKER_END"));
        assert!(formatted.text.contains("bytes omitted; full output in"));
        assert_eq!(std::fs::read(&spill).unwrap(), input);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&boot_dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                std::fs::metadata(&spill).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[tokio::test]
    async fn combined_budget_spills_when_both_streams_exceed_half_and_shares_unused() {
        let dir = TempDir::new().unwrap();
        let out_spill = dir.path().join("boot").join("call.out");
        let err_spill = dir.path().join("boot").join("call.err");
        let out_data = vec![b'a'; 18_000];
        let err_data = vec![b'b'; 18_000];
        let out = drain_head_tail_spilled(
            Some(Cursor::new(out_data.as_slice())),
            SHELL_INLINE_LIMIT_BYTES,
            out_spill.clone(),
            SPILL_LIMIT_BYTES,
        )
        .await
        .unwrap();
        let err = drain_head_tail_spilled(
            Some(Cursor::new(err_data.as_slice())),
            SHELL_INLINE_LIMIT_BYTES,
            err_spill.clone(),
            SPILL_LIMIT_BYTES,
        )
        .await
        .unwrap();
        assert!(!out_spill.exists());
        assert!(!err_spill.exists());

        let (out_fmt, err_fmt) = finalize_combined(out, err, SHELL_INLINE_LIMIT_BYTES)
            .await
            .unwrap();
        assert!(out_fmt.truncated && err_fmt.truncated);
        assert_eq!(std::fs::read(&out_spill).unwrap(), out_data);
        assert_eq!(std::fs::read(&err_spill).unwrap(), err_data);

        // Unused allowance transfers to the other stream.
        let out2_spill = dir.path().join("boot2").join("call.out");
        let err2_spill = dir.path().join("boot2").join("call.err");
        let out2 = drain_head_tail_spilled(
            Some(Cursor::new(vec![b'a'; 20_000])),
            SHELL_INLINE_LIMIT_BYTES,
            out2_spill.clone(),
            SPILL_LIMIT_BYTES,
        )
        .await
        .unwrap();
        let err2 = drain_head_tail_spilled(
            Some(Cursor::new(vec![b'b'; 2_000])),
            SHELL_INLINE_LIMIT_BYTES,
            err2_spill.clone(),
            SPILL_LIMIT_BYTES,
        )
        .await
        .unwrap();
        let (out2_fmt, err2_fmt) = finalize_combined(out2, err2, SHELL_INLINE_LIMIT_BYTES)
            .await
            .unwrap();
        assert!(!out2_fmt.truncated && !err2_fmt.truncated);
        assert!(!out2_spill.exists() && !err2_spill.exists());
    }

    #[tokio::test]
    async fn spill_cap_truncates_file_cleanly() {
        let dir = TempDir::new().unwrap();
        let spill = dir.path().join("boot").join("capped.out");
        let captured = drain_head_tail_spilled(
            Some(Cursor::new(vec![b'z'; 4096])),
            256,
            spill.clone(),
            1024,
        )
        .await
        .unwrap();
        let formatted = captured.finalize(256).await.unwrap();
        assert!(formatted.truncated);
        let on_disk = std::fs::read_to_string(&spill).unwrap();
        assert!(on_disk.starts_with(&"z".repeat(1024)));
        assert!(on_disk.contains("spill file truncated at 1024 bytes"));
    }

    #[test]
    fn utf8_boundaries_do_not_split_multibyte_chars() {
        let bytes = "aé🚀z".as_bytes();
        assert_eq!(
            (
                utf8_floor(bytes, 1),
                utf8_floor(bytes, 2),
                utf8_floor(bytes, 3),
                utf8_floor(bytes, 5),
                utf8_floor(bytes, 7)
            ),
            (1, 1, 3, 3, 7)
        );
        assert_eq!(
            (
                utf8_ceil(bytes, 1),
                utf8_ceil(bytes, 2),
                utf8_ceil(bytes, 4)
            ),
            (1, 3, 7)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn signal_decoding_reports_128_plus_signal_and_name() {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", "kill -9 $$"]);
        let mut group = SpawnedGroup::spawn(cmd, false).unwrap();
        let status = group.wait_leader().await.unwrap();
        group.disarm();
        let decoded = decode_exit_status(status);
        assert_eq!(decoded.exit_code, 128 + libc::SIGKILL);
        assert_eq!(decoded.signal, Some("SIGKILL"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminate_tree_graceful_async_kills_grandchild_after_leader_exits() {
        let dir = TempDir::new().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let script = format!(
            "(trap '' TERM; sleep 60) >/dev/null 2>&1 & echo $! > \"{}\"",
            pid_file.display()
        );
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", &script]);
        let mut group = SpawnedGroup::spawn(cmd, false).unwrap();
        let leader_pgid = group.pid().unwrap();
        assert!(group.wait_leader().await.unwrap().success());
        let mut wrapped = group.into_detached().unwrap();

        let mut grandchild_pid = None;
        for _ in 0..40 {
            if let Ok(text) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    grandchild_pid = Some(pid);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let grandchild_pid = grandchild_pid.expect("grandchild pid recorded");
        assert!(crate::wasm_processes::process_alive(grandchild_pid));

        wrapped.terminate_graceful(Some(leader_pgid), false).await;
        assert!(!crate::wasm_processes::process_alive(grandchild_pid));
        assert!(!crate::wasm_processes::group_alive(leader_pgid));
    }
}
