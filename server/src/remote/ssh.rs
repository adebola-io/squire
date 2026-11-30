//! SSH over an authenticated paired-device tunnel. No TCP listener is opened.
use crate::{
    remote::{manager::REMOTE_EVENT, pairing_string::PublicKey, SSH_PROTOCOL},
    state::AppState,
    store::Store,
    util::json_error,
};
use anyhow::{Context, Result};
use axum::{
    extract::{Path, Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use rusqlite::OptionalExtension;
use russh::{
    keys::{Algorithm, PrivateKey},
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
    Channel, ChannelId, Disconnect, Sig,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::ExitStatusExt,
    },
    path::PathBuf,
    pin::Pin,
    process::{ExitStatus, Stdio},
    sync::{Arc, LazyLock, Mutex},
    task::{ready, Poll},
    time::Duration,
};
use tokio::{
    io::{unix::AsyncFd, AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
    process::{Child, Command},
    sync::{broadcast, OwnedSemaphorePermit, Semaphore},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const SSH_ENABLED: &str = "ssh_enabled";
/// Open channels of every kind one connection may hold at once.
const MAX_CHANNELS: usize = 128;

/// Sent as connections open and close: apart from the broad `remote` event,
/// so connection churn does not reload account devices everywhere.
static SSH_EVENT: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(r#"{"type":"ssh"}"#));

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Active {
    id: Uuid,
    #[serde(skip)]
    controller: PublicKey,
    /// Matches the controller's entry in the list of paired devices.
    controller_fingerprint: String,
    controller_name: String,
    controller_kind: Option<String>,
    started_at: i64,
    #[serde(skip)]
    cancel: CancellationToken,
}

struct SshState {
    enabled: bool,
    /// Newest first.
    active: Vec<Active>,
}

/// Sessions belong to the target installation, not to any HTTP request.
pub struct SshManager {
    store: Arc<Store>,
    config: Arc<server::Config>,
    state: Mutex<SshState>,
    login_path: OsString,
    events: broadcast::Sender<Arc<str>>,
}

impl SshManager {
    pub fn new(
        store: Arc<Store>,
        login_path: OsString,
        events: broadcast::Sender<Arc<str>>,
    ) -> Result<Arc<Self>> {
        let enabled = store.read_blocking(|db| {
            let value: Option<String> = db
                .query_row(
                    "SELECT value FROM meta WHERE key=?1",
                    [SSH_ENABLED],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(value.as_deref() == Some("1"))
        })?;
        let mut config = server::Config::default();
        // The pinned Noise tunnel authenticates the target; SSH's ephemeral
        // host key is only required to negotiate the inner SSH transport.
        config
            .keys
            .push(PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)?);
        config.inactivity_timeout = None;
        config.window_size = 1024 * 1024;
        config.maximum_packet_size = 32 * 1024;
        Ok(Arc::new(Self {
            store,
            config: Arc::new(config),
            state: Mutex::new(SshState {
                enabled,
                active: Vec::new(),
            }),
            login_path,
            events,
        }))
    }

    pub fn enabled(&self) -> bool {
        self.state.lock().unwrap().enabled
    }

    fn cancel_where(&self, pred: impl Fn(&Active) -> bool) -> bool {
        let mut matched = false;
        for active in &self.state.lock().unwrap().active {
            if pred(active) {
                active.cancel.cancel();
                matched = true;
            }
        }
        matched
    }

    async fn set_enabled(&self, enabled: bool) -> Result<()> {
        self.store
            .write(move |db| {
                db.execute(
                    "INSERT INTO meta(key,value) VALUES (?1,?2) \
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    (SSH_ENABLED, if enabled { "1" } else { "0" }),
                )?;
                Ok(())
            })
            .await?;
        self.state.lock().unwrap().enabled = enabled;
        if !enabled {
            self.cancel_where(|_| true);
        }
        let _ = self.events.send(REMOTE_EVENT.clone());
        Ok(())
    }

    pub fn end_controller(&self, controller: &PublicKey) {
        self.cancel_where(|active| &active.controller == controller);
    }

    fn end(&self, id: Uuid) -> bool {
        self.cancel_where(|active| active.id == id)
    }

    fn sessions(&self) -> Value {
        json!({ "sessions": &self.state.lock().unwrap().active })
    }

    async fn serve(
        self: Arc<Self>,
        io: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
        controller: PublicKey,
    ) -> Result<()> {
        let (name, kind) = self
            .store
            .read(move |db| {
                let paired: Option<(String, Option<String>)> = db
                    .query_row(
                        "SELECT name,kind FROM paired_controllers WHERE public_key=?1",
                        [controller.as_slice()],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                Ok(paired)
            })
            .await?
            .context("SSH controller is no longer paired")?;
        let handler = Connection::new(self.login_path.clone())?;
        let id = Uuid::new_v4();
        let cancel = CancellationToken::new();
        {
            let mut state = self.state.lock().unwrap();
            anyhow::ensure!(state.enabled, "SSH was switched off");
            state.active.insert(
                0,
                Active {
                    id,
                    controller,
                    controller_fingerprint: crate::remote::pairing_string::fingerprint(&controller),
                    controller_name: name,
                    controller_kind: kind,
                    started_at: crate::remote::now_ms(),
                    cancel: cancel.clone(),
                },
            );
        }
        let _ = self.events.send(SSH_EVENT.clone());
        let _cleanup = OnExit {
            manager: self.clone(),
            id,
        };
        let mut running = tokio::select! {
            running = server::run_stream(self.config.clone(), io, handler) => running?,
            () = cancel.cancelled() => return Ok(()),
        };
        let handle = running.handle();
        tokio::select! {
            result = &mut running => result,
            () = cancel.cancelled() => {
                // Dropping a running session only detaches its task, which
                // would keep every shell alive: tell the session to end.
                let _ = handle
                    .disconnect(
                        Disconnect::ByApplication,
                        "This connection was ended on the other device".to_owned(),
                        String::new(),
                    )
                    .await;
                running.await
            }
        }
    }
}

struct OnExit {
    manager: Arc<SshManager>,
    id: Uuid,
}

impl Drop for OnExit {
    fn drop(&mut self) {
        self.manager
            .state
            .lock()
            .unwrap()
            .active
            .retain(|active| active.id != self.id);
        let _ = self.manager.events.send(SSH_EVENT.clone());
    }
}

#[derive(Deserialize)]
struct Switch {
    enabled: bool,
}

pub fn local_routes() -> Router<AppState> {
    Router::new()
        .route("/remote/ssh/settings", get(settings).post(set_enabled))
        .route("/remote/ssh/sessions", get(sessions))
        .route("/remote/ssh/sessions/:id/end", post(end_session))
}

async fn settings(State(state): State<AppState>) -> impl IntoResponse {
    Json(json!({ "supported": true, "enabled": state.ssh.enabled() }))
}

async fn set_enabled(State(state): State<AppState>, Json(value): Json<Switch>) -> Response {
    match state.ssh.set_enabled(value.enabled).await {
        Ok(()) => Json(json!({ "enabled": value.enabled })).into_response(),
        Err(error) => json_error(StatusCode::INTERNAL_SERVER_ERROR, error),
    }
}

async fn sessions(State(state): State<AppState>) -> Json<Value> {
    Json(state.ssh.sessions())
}

/// Ending a connection that has already closed is not an error.
async fn end_session(State(state): State<AppState>, Path(id): Path<Uuid>) -> Json<Value> {
    Json(json!({ "ended": state.ssh.end(id) }))
}

/// This handler is only added to the paired-tunnel router, never to the local listener.
pub(crate) async fn upgrade(
    State(state): State<AppState>,
    Extension(tunnelled): Extension<crate::desktop::Tunnelled>,
    mut request: Request,
) -> Response {
    if !state.ssh.enabled() {
        return json_error(
            StatusCode::FORBIDDEN,
            "SSH is off on this device. Run `squire remote ssh-allow` there, \
             or turn it on in Settings > Devices.",
        );
    }
    let wanted = request
        .headers()
        .get(header::UPGRADE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.eq_ignore_ascii_case(SSH_PROTOCOL));
    let connection = request
        .headers()
        .get(header::CONNECTION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case("upgrade"))
        });
    if !wanted || !connection {
        return json_error(StatusCode::BAD_REQUEST, "An SSH upgrade is required");
    }
    let upgraded = hyper::upgrade::on(&mut request);
    let manager = state.ssh.clone();
    tokio::spawn(async move {
        if let Ok(socket) = upgraded.await {
            if let Err(error) = manager
                .serve(hyper_util::rt::TokioIo::new(socket), tunnelled.controller)
                .await
            {
                tracing::debug!("Paired SSH connection ended: {error:#}");
            }
        }
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, SSH_PROTOCOL)
        .body(axum::body::Body::empty())
        .unwrap()
}

fn reply_channel(session: &mut Session, id: ChannelId, ok: bool) {
    let _ = if ok {
        session.channel_success(id)
    } else {
        session.channel_failure(id)
    };
}

fn winsize(cols: u32, rows: u32, pixel_width: u32, pixel_height: u32) -> libc::winsize {
    let clamp = |value: u32| value.min(u16::MAX.into()) as u16;
    libc::winsize {
        ws_row: clamp(rows),
        ws_col: clamp(cols),
        ws_xpixel: clamp(pixel_width),
        ws_ypixel: clamp(pixel_height),
    }
}

struct PtySpec {
    term: String,
    size: libc::winsize,
}

struct Pending {
    channel: Channel<Msg>,
    pty: Option<PtySpec>,
    env: HashMap<String, String>,
    slot: OwnedSemaphorePermit,
}

struct Running {
    /// The program leads its own process group, so this is also the group.
    pid: i32,
    /// A second handle on the terminal, kept for resizing.
    pty: Option<OwnedFd>,
}

impl Running {
    fn signal(&self, number: libc::c_int) {
        unsafe {
            libc::kill(-self.pid, number);
        }
    }
}

struct Connection {
    pending: HashMap<ChannelId, Pending>,
    running: Arc<Mutex<HashMap<ChannelId, Running>>>,
    slots: Arc<Semaphore>,
    user: UnixUser,
    login_path: OsString,
}

impl Connection {
    fn new(login_path: OsString) -> Result<Self> {
        Ok(Self {
            pending: HashMap::new(),
            running: Arc::default(),
            slots: Arc::new(Semaphore::new(MAX_CHANNELS)),
            user: with_writable_home(current_unix_user()?),
            login_path,
        })
    }

    fn start(&mut self, id: ChannelId, command: Option<String>, session: &mut Session) {
        let Some(pending) = self.pending.remove(&id) else {
            let _ = session.channel_failure(id);
            return;
        };
        let Launched { child, terminal } =
            match launch(&pending, command, &self.user, &self.login_path) {
                Ok(launched) => launched,
                Err(error) => {
                    tracing::warn!("Cannot start SSH command: {error:#}");
                    let _ = session.channel_failure(id);
                    return;
                }
            };
        let (terminal, resize) = terminal.unzip();
        let pid = child.id().expect("a child just spawned is not reaped yet") as i32;
        self.running
            .lock()
            .unwrap()
            .insert(id, Running { pid, pty: resize });
        let _ = session.channel_success(id);
        let handle = session.handle();
        let running = self.running.clone();
        tokio::spawn(async move {
            let Pending { channel, slot, .. } = pending;
            let status = match terminal {
                Some(terminal) => run_pty(child, terminal, channel, handle.clone(), id).await,
                None => run_piped(child, channel).await,
            };
            running.lock().unwrap().remove(&id);
            if status.is_none() {
                let _ = handle.exit_status_request(id, 1).await;
            }
            let _ = handle.close(id).await;
            drop(slot);
        });
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // A connection that ends, or is ended, hangs up everything it
        // started, as closing a terminal does.
        for entry in self.running.lock().unwrap().values() {
            entry.signal(libc::SIGHUP);
        }
    }
}

/// A subsystem's channel stream that reports exit status 0 when the client
/// ends the session, before the subsystem sees end of input and drops the
/// channel. OpenSSH counts a channel that closes without an exit status as a
/// failure: scp exits 1 although every file arrived.
struct SubsystemStream<S> {
    inner: S,
    handle: server::Handle,
    id: ChannelId,
    ending: Option<Pin<Box<dyn std::future::Future<Output = ()> + Send>>>,
    ended: bool,
}

impl<S: AsyncRead + Unpin> AsyncRead for SubsystemStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.ended || buf.remaining() == 0 {
            return Pin::new(&mut this.inner).poll_read(context, buf);
        }
        if this.ending.is_none() {
            let before = buf.filled().len();
            ready!(Pin::new(&mut this.inner).poll_read(context, buf))?;
            if buf.filled().len() > before {
                return Poll::Ready(Ok(()));
            }
            // The client's end of input: report before passing it on, while
            // the channel stream is still alive.
            let handle = this.handle.clone();
            let id = this.id;
            this.ending = Some(Box::pin(async move {
                let _ = handle.exit_status_request(id, 0).await;
                let _ = handle.eof(id).await;
            }));
        }
        if let Some(ending) = this.ending.as_mut() {
            ready!(std::future::Future::poll(ending.as_mut(), context));
        }
        this.ending = None;
        this.ended = true;
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for SubsystemStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(context, data)
    }

    fn poll_flush(
        mut self: Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(context)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(context)
    }
}

impl server::Handler for Connection {
    type Error = anyhow::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth> {
        // The authenticated, pinned Noise tunnel is the authorization boundary.
        Ok(Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<()> {
        // Dropping `reply` refuses the channel.
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            return Ok(());
        };
        reply.accept().await;
        self.pending.insert(
            channel.id(),
            Pending {
                channel,
                pty: None,
                env: HashMap::new(),
                slot,
            },
        );
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _origin: &str,
        _origin_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<()> {
        // No DNS resolution, wildcard, mapped IPv4, or forward to any other host.
        // Dropping `reply` refuses the channel.
        let host = match host {
            "localhost" | "127.0.0.1" => std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "::1" => std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            _ => return Ok(()),
        };
        let Ok(port @ 1..=u16::MAX) = u16::try_from(port) else {
            return Ok(());
        };
        let Ok(slot) = self.slots.clone().try_acquire_owned() else {
            return Ok(());
        };
        // Connect off the handler: waiting here would stall every channel.
        tokio::spawn(async move {
            let Ok(Ok(mut socket)) =
                tokio::time::timeout(Duration::from_secs(10), TcpStream::connect((host, port)))
                    .await
            else {
                return;
            };
            reply.accept().await;
            let mut channel = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut channel, &mut socket).await;
            drop(slot);
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        pixel_width: u32,
        pixel_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<()> {
        let ok = if let Some(pending) = self.pending.get_mut(&channel) {
            pending.pty = Some(PtySpec {
                term: term.to_owned(),
                size: winsize(cols, rows, pixel_width, pixel_height),
            });
            true
        } else {
            false
        };
        reply_channel(session, channel, ok);
        Ok(())
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        value: &str,
        session: &mut Session,
    ) -> Result<()> {
        let allowed = !name.is_empty()
            && name.len() <= 128
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && value.len() <= 8192;
        let ok = allowed
            && self
                .pending
                .get_mut(&channel)
                .map(|p| p.env.insert(name.to_owned(), value.to_owned()))
                .is_some();
        reply_channel(session, channel, ok);
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<()> {
        match std::str::from_utf8(data) {
            Ok(command) => self.start(channel, Some(command.to_owned()), session),
            Err(_) => {
                let _ = session.channel_failure(channel);
            }
        }
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<()> {
        self.start(channel, None, session);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<()> {
        if name == "sftp" {
            if let Some(pending) = self.pending.remove(&channel) {
                let _ = session.channel_success(channel);
                // russh-sftp serves the subsystem on its own task.
                super::sftp::serve(
                    SubsystemStream {
                        inner: pending.channel.into_stream(),
                        handle: session.handle(),
                        id: channel,
                        ending: None,
                        ended: false,
                    },
                    self.user.home.clone(),
                    pending.slot,
                )
                .await;
                return Ok(());
            }
        }
        let _ = session.channel_failure(channel);
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        cols: u32,
        rows: u32,
        pixel_width: u32,
        pixel_height: u32,
        session: &mut Session,
    ) -> Result<()> {
        let running = self.running.lock().unwrap();
        if let Some(terminal) = running.get(&channel).and_then(|entry| entry.pty.as_ref()) {
            // TIOCSWINSZ notifies the foreground process group itself, so
            // editors such as vim receive SIGWINCH even when not the shell.
            let size = winsize(cols, rows, pixel_width, pixel_height);
            unsafe {
                libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ, &size);
            }
        }
        let _ = session.channel_success(channel);
        Ok(())
    }

    async fn signal(
        &mut self,
        channel: ChannelId,
        signal: Sig,
        _session: &mut Session,
    ) -> Result<()> {
        let number = match signal {
            Sig::INT => libc::SIGINT,
            Sig::TERM => libc::SIGTERM,
            Sig::HUP => libc::SIGHUP,
            Sig::QUIT => libc::SIGQUIT,
            Sig::KILL => libc::SIGKILL,
            Sig::USR1 => libc::SIGUSR1,
            _ => return Ok(()),
        };
        if let Some(entry) = self.running.lock().unwrap().get(&channel) {
            entry.signal(number);
        }
        Ok(())
    }

    async fn channel_close(&mut self, channel: ChannelId, _session: &mut Session) -> Result<()> {
        if let Some(entry) = self.running.lock().unwrap().get(&channel) {
            entry.signal(libc::SIGHUP);
        }
        self.pending.remove(&channel);
        Ok(())
    }
}

/// Only explicit, non-credential settings pass from the Squire process to
/// remote shells. An exclusion list inevitably misses custom secret names.
fn inherited_environment_key(key: &str) -> bool {
    // Termux's own environment. Its LD_PRELOAD is termux-exec, without which
    // `#!/usr/bin/env` scripts can't start on Android.
    let termux = cfg!(target_os = "android")
        && (matches!(key, "PREFIX" | "LD_PRELOAD")
            || key.starts_with("TERMUX_")
            || key.starts_with("ANDROID_"));
    termux
        || key.starts_with("LC_")
        || matches!(
            key,
            "LANG"
                | "LANGUAGE"
                | "TZ"
                | "TERM"
                | "COLORTERM"
                | "NO_COLOR"
                | "TMPDIR"
                | "TMP"
                | "TEMP"
                | "XDG_RUNTIME_DIR"
                | "XDG_CONFIG_HOME"
                | "XDG_DATA_HOME"
                | "XDG_CACHE_HOME"
                | "XDG_STATE_HOME"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "ALL_PROXY"
                | "NO_PROXY"
                | "http_proxy"
                | "https_proxy"
                | "all_proxy"
                | "no_proxy"
                | "SSL_CERT_FILE"
                | "SSL_CERT_DIR"
                | "REQUESTS_CA_BUNDLE"
                | "CURL_CA_BUNDLE"
                | "NODE_EXTRA_CA_CERTS"
                | "GIT_SSL_CAINFO"
        )
}

struct UnixUser {
    name: String,
    home: PathBuf,
    shell: String,
}

/// The server can run as a service without SHELL, USER, LOGNAME or HOME.
/// Use the OS account behind the process, not service-environment guesses.
fn current_unix_user() -> Result<UnixUser> {
    let uid = unsafe { libc::geteuid() };
    let mut passwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        let mut found = std::ptr::null_mut();
        let error = unsafe {
            libc::getpwuid_r(
                uid,
                &mut passwd,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        if error == libc::ERANGE && buffer.len() < 1024 * 1024 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error).into());
        }
        anyhow::ensure!(!found.is_null(), "Current Unix account not found");
        let string = |pointer: *const libc::c_char| -> String {
            if pointer.is_null() {
                return String::new();
            }
            unsafe { std::ffi::CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned()
        };
        let name = string(passwd.pw_name);
        #[cfg(not(target_os = "android"))]
        let (home, shell) = (
            PathBuf::from(string(passwd.pw_dir)),
            string(passwd.pw_shell),
        );
        // Android's account record describes the app's sandbox: a home it can't
        // write and the system shell. Termux keeps the real ones beside its prefix.
        #[cfg(target_os = "android")]
        let (home, shell) = {
            let prefix = crate::util::termux_prefix();
            let shell = std::env::var("SHELL")
                .unwrap_or_else(|_| prefix.join("bin/bash").to_string_lossy().into_owned());
            (prefix.with_file_name("home"), shell)
        };
        return Ok(UnixUser {
            name,
            home,
            shell: if shell.is_empty() {
                "/bin/sh".to_owned()
            } else {
                shell
            },
        });
    }
}

/// Folders tools create files in. A substitute home makes them real folders
/// and links what the real home holds inside them, so existing configuration
/// applies and new entries (Zed's `~/.config/zed`) can be added.
const MERGED_HOME_ENTRIES: [&str; 4] = [".config", ".local", ".local/share", ".local/state"];
/// Caches start empty rather than pointing at an unwritable one.
const FRESH_HOME_ENTRIES: [&str; 1] = [".cache"];

/// The home SSH sessions start in. When the account's own cannot be written,
/// as in Codex Cloud, tools that install into `~` fail: Zed's remote server
/// cannot create `~/.zed_server` or `~/.config/zed`. There sessions get a home
/// in the Squire home that links the real home's entries, so shell and Git
/// configuration and SSH keys still apply. Its path is kept short: tools bind
/// Unix sockets below it, whose paths are limited to 108 bytes.
fn with_writable_home(mut user: UnixUser) -> UnixUser {
    if cfg!(target_os = "android") || tempfile::tempfile_in(&user.home).is_ok() {
        return user;
    }
    let Ok(paths) = crate::storage::StoragePaths::resolve() else {
        return user;
    };
    let home = paths.squire_home.join("home");
    if std::fs::create_dir_all(&home).is_err() || tempfile::tempfile_in(&home).is_err() {
        return user;
    }
    mirror_home(&user.home, &home, std::path::Path::new(""));
    tracing::info!(
        "SSH: {} is read-only; sessions start in {}",
        user.home.display(),
        home.display()
    );
    user.home = home;
    user
}

/// Links each entry of `real/relative` into `home/relative`, descending into
/// the merged folders. Existing entries are kept, apart from a link where a
/// merged folder now belongs.
fn mirror_home(real: &std::path::Path, home: &std::path::Path, relative: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(real.join(relative)) else {
        return;
    };
    for entry in entries.flatten() {
        let path = relative.join(entry.file_name());
        let key = path.to_string_lossy();
        let target = home.join(&path);
        if FRESH_HOME_ENTRIES.contains(&key.as_ref()) {
            continue;
        }
        if MERGED_HOME_ENTRIES.contains(&key.as_ref()) {
            if std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.file_type().is_symlink()) {
                let _ = std::fs::remove_file(&target);
            }
            if std::fs::create_dir_all(&target).is_ok() {
                mirror_home(real, home, &path);
            }
            continue;
        }
        if std::fs::symlink_metadata(&target).is_err() {
            let _ = std::os::unix::fs::symlink(entry.path(), &target);
        }
    }
}

/// The parent side of a terminal, read and written without holding a thread.
struct Terminal(AsyncFd<File>);

impl Terminal {
    fn new(fd: OwnedFd) -> io::Result<Self> {
        let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            return Err(io::Error::last_os_error());
        }
        AsyncFd::new(File::from(fd)).map(Self)
    }
}

impl AsyncRead for Terminal {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            let mut guard = ready!(self.0.poll_read_ready(cx))?;
            match guard.try_io(|file| Read::read(&mut file.get_ref(), buf.initialize_unfilled())) {
                Ok(Ok(read)) => {
                    buf.advance(read);
                    return Poll::Ready(Ok(()));
                }
                // Linux reports EIO once the program side has closed: the end of output.
                Ok(Err(error)) if error.raw_os_error() == Some(libc::EIO) => {
                    return Poll::Ready(Ok(()));
                }
                Ok(Err(error)) => return Poll::Ready(Err(error)),
                Err(_would_block) => continue,
            }
        }
    }
}

impl AsyncWrite for Terminal {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            let mut guard = ready!(self.0.poll_write_ready(cx))?;
            if let Ok(result) = guard.try_io(|file| Write::write(&mut file.get_ref(), data)) {
                return Poll::Ready(result);
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut std::task::Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut std::task::Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// A terminal pair that no other program inherits.
fn open_pty(mut size: libc::winsize) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut parent, mut child) = (-1, -1);
    if unsafe {
        libc::openpty(
            &mut parent,
            &mut child,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    let pair = unsafe { (OwnedFd::from_raw_fd(parent), OwnedFd::from_raw_fd(child)) };
    // openpty has no close-on-exec option. Without it, later sessions, MCP
    // servers and plugins would inherit this terminal and could type into it.
    for fd in [&pair.0, &pair.1] {
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(pair)
}

/// A started program and, for a terminal session, its terminal: one handle
/// for input and output, one for resizing.
struct Launched {
    child: Child,
    terminal: Option<(Terminal, OwnedFd)>,
}

fn launch(
    pending: &Pending,
    command: Option<String>,
    user: &UnixUser,
    login_path: &OsStr,
) -> Result<Launched> {
    let mut child = Command::new(&user.shell);
    child.current_dir(&user.home);
    match command {
        Some(command) => child.arg("-lc").arg(command),
        None => child.arg("-l"),
    };
    child.env_clear();
    for (name, value) in std::env::vars_os() {
        if inherited_environment_key(&name.to_string_lossy()) {
            child.env(name, value);
        }
    }
    for (name, value) in &pending.env {
        child.env(name, value);
    }
    child
        .env("PATH", login_path)
        .env("HOME", &user.home)
        .env("USER", &user.name)
        .env("LOGNAME", &user.name)
        .env("SHELL", &user.shell);
    // Every program leads its own session and process group: it neither
    // shares Squire's controlling terminal nor receives its signals, and the
    // whole group can be signalled. A terminal session also takes its
    // terminal as the controlling one.
    let terminal = pending.pty.is_some();
    unsafe {
        child.pre_exec(move || {
            if libc::setsid() < 0 || (terminal && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0) {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let Some(pty) = &pending.pty else {
        child
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        return Ok(Launched {
            child: child.spawn()?,
            terminal: None,
        });
    };
    child.env("TERM", &pty.term);
    let (parent, program_side) = open_pty(pty.size)?;
    child
        .stdin(Stdio::from(program_side.try_clone()?))
        .stdout(Stdio::from(program_side.try_clone()?))
        .stderr(Stdio::from(program_side));
    let terminal = (Terminal::new(parent.try_clone()?)?, parent);
    Ok(Launched {
        child: child.spawn()?,
        terminal: Some(terminal),
    })
}

/// The exit status SSH reports: the program's own, or 128 plus the signal
/// that ended it, as shells report it.
fn exit_code(status: ExitStatus) -> u32 {
    status
        .code()
        .or(status.signal().map(|signal| 128 + signal))
        .expect("a reaped child either exited or was signalled") as u32
}

fn pump_pipe<R: AsyncRead + Unpin + Send + 'static, W: AsyncWrite + Unpin + Send + 'static>(
    mut reader: R,
    mut writer: W,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let _ = tokio::io::copy(&mut reader, &mut writer).await;
        let _ = writer.flush().await;
    })
}

async fn run_piped(mut child: Child, channel: Channel<Msg>) -> Option<u32> {
    let (mut incoming, outgoing) = channel.split();
    let mut stdin = child.stdin.take().expect("stdin is piped");
    // Channel halves have no close-on-drop. Output and status can therefore
    // be sent in order without coordinating ChannelStream lifetime.
    let input_task = tokio::spawn(async move {
        let mut input = incoming.make_reader();
        let _ = tokio::io::copy(&mut input, &mut stdin).await;
    });
    let mut output_task = pump_pipe(
        child.stdout.take().expect("stdout is piped"),
        outgoing.make_writer(),
    );
    let mut stderr_task = pump_pipe(
        child.stderr.take().expect("stderr is piped"),
        outgoing.make_writer_ext(Some(1)),
    );
    let code = exit_code(child.wait().await.ok()?);
    // A detached child can inherit the pipes after the exec shell exits.
    // Drain normal output, but don't hold the SSH channel until that
    // independent child eventually closes its inherited descriptors.
    if tokio::time::timeout(Duration::from_secs(2), async {
        let _ = tokio::join!(&mut output_task, &mut stderr_task);
    })
    .await
    .is_err()
    {
        output_task.abort();
        stderr_task.abort();
    }
    let _ = outgoing.exit_status(code).await;
    let _ = outgoing.eof().await;
    input_task.abort();
    Some(code)
}

async fn run_pty(
    mut child: Child,
    terminal: Terminal,
    channel: Channel<Msg>,
    handle: server::Handle,
    id: ChannelId,
) -> Option<u32> {
    let (mut input, mut output) = tokio::io::split(channel.into_stream());
    let (mut reader, mut writer) = tokio::io::split(terminal);
    let from_client = tokio::spawn(async move {
        // An SSH input EOF is a half-close, not a session disconnect.
        // In particular, ssh -tt host tty closes stdin while waiting for
        // output, and the remote command must not receive SIGHUP.
        let _ = tokio::io::copy(&mut input, &mut writer).await;
    });
    let mut to_client = Box::pin(tokio::io::copy(&mut reader, &mut output));
    let (status, output_done) = tokio::select! {
        status = child.wait() => (status.ok()?, false),
        _ = &mut to_client => (child.wait().await.ok()?, true),
    };
    if !output_done {
        // The program side closes as the shell exits. Drain remaining output
        // before reporting exit status, bounded if a background job holds it.
        let _ = tokio::time::timeout(Duration::from_secs(2), &mut to_client).await;
    }
    let code = exit_code(status);
    // Keep ChannelStream alive until both requests have entered russh's queue.
    let _ = handle.exit_status_request(id, code).await;
    let _ = handle.eof(id).await;
    from_client.abort();
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::StoragePaths;
    use std::{fs, fs::FileTimes, os::unix::fs::MetadataExt, time::SystemTime};
    use tokio::{io::AsyncReadExt, net::TcpListener, task::JoinHandle, time::timeout};

    const CONTROLLER: PublicKey = [7; 32];

    /// A real manager serving every connection to a loopback listener. The
    /// listener exists only in tests; production accepts upgraded streams
    /// from the paired tunnel and never binds an SSH port.
    struct Server {
        port: u16,
        manager: Arc<SshManager>,
        accepting: JoinHandle<()>,
        _home: tempfile::TempDir,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.accepting.abort();
        }
    }

    async fn spawn_server() -> Result<Server> {
        let home = tempfile::tempdir()?;
        let store = Arc::new(Store::open(&StoragePaths::from_home(
            home.path().to_owned(),
        ))?);
        store
            .write(|db| {
                db.execute(
                    "INSERT INTO paired_controllers\
                     (public_key,name,kind,paired_at,last_used_at,generation) \
                     VALUES(?1,'Laptop',NULL,0,0,'test')",
                    [CONTROLLER.as_slice()],
                )?;
                Ok(())
            })
            .await?;
        let path = std::env::var_os("PATH").context("Tests need PATH")?;
        let manager = SshManager::new(store, path, broadcast::channel(16).0)?;
        manager.set_enabled(true).await?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let serving = manager.clone();
        let accepting = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serving.clone().serve(socket, CONTROLLER));
            }
        });
        Ok(Server {
            port,
            manager,
            accepting,
            _home: home,
        })
    }

    /// OpenSSH set up as `squire remote ssh-setup` sets it up.
    fn openssh(program: &str, port: u16) -> Command {
        let mut command = Command::new(program);
        command.args([
            "-F",
            "/dev/null",
            "-o",
            "PreferredAuthentications=none",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "LogLevel=ERROR",
            "-o",
            "ConnectTimeout=5",
        ]);
        command
            .arg(if program == "sftp" { "-P" } else { "-p" })
            .arg(port.to_string());
        command
    }

    async fn finish(command: &mut Command) -> Result<std::process::Output> {
        timeout(Duration::from_secs(25), command.output())
            .await
            .context("OpenSSH did not finish")?
            .map_err(Into::into)
    }

    #[tokio::test]
    async fn exec_delivers_both_output_streams_and_exit_status() -> Result<()> {
        let server = spawn_server().await?;
        let output = finish(
            openssh("ssh", server.port)
                .args(["test@127.0.0.1", "printf 'out'; printf 'err' >&2; exit 17"]),
        )
        .await?;
        anyhow::ensure!(output.status.code() == Some(17), "Lost SSH exit status");
        anyhow::ensure!(
            output.stdout == b"out",
            "Lost SSH stdout: {:?}",
            output.stdout
        );
        anyhow::ensure!(
            output.stderr == b"err",
            "Lost SSH stderr: {:?}",
            output.stderr
        );
        Ok(())
    }

    #[tokio::test]
    async fn detached_exec_child_does_not_hold_ssh_channel_open() -> Result<()> {
        let server = spawn_server().await?;
        let result = timeout(
            Duration::from_secs(7),
            finish(
                openssh("ssh", server.port)
                    .args(["test@127.0.0.1", "sleep 10 & printf detached-parent-exited"]),
            ),
        )
        .await
        .context("Detached child kept the SSH channel alive")??;
        anyhow::ensure!(result.status.success(), "SSH exec status was lost");
        anyhow::ensure!(
            result.stdout == b"detached-parent-exited",
            "SSH exec output was lost: {:?}",
            result.stdout
        );
        Ok(())
    }

    #[tokio::test]
    async fn ending_a_session_disconnects_it_and_hangs_up_its_programs() -> Result<()> {
        let server = spawn_server().await?;
        let scratch = tempfile::tempdir()?;
        let hung_up = scratch.path().join("hung-up");
        let mut client = openssh("ssh", server.port)
            .args([
                "test@127.0.0.1",
                &format!(
                    "trap 'touch {}; exit 1' HUP; echo started; sleep 30 & wait",
                    hung_up.display()
                ),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut started = [0; 8];
        timeout(
            Duration::from_secs(10),
            client
                .stdout
                .as_mut()
                .context("Missing OpenSSH output")?
                .read_exact(&mut started),
        )
        .await
        .context("The remote command never started")??;
        let id: Uuid = server.manager.sessions()["sessions"][0]["id"]
            .as_str()
            .context("The session is not listed")?
            .parse()?;
        anyhow::ensure!(server.manager.end(id), "The session could not be ended");
        let status = timeout(Duration::from_secs(5), client.wait())
            .await
            .context("Ending the session left the client connected")??;
        anyhow::ensure!(!status.success(), "The client did not see the disconnect");
        timeout(Duration::from_secs(5), async {
            while !hung_up.exists() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("The remote program was left running")?;
        anyhow::ensure!(
            server.manager.sessions()["sessions"]
                .as_array()
                .is_some_and(Vec::is_empty),
            "The ended session is still listed"
        );
        Ok(())
    }

    #[tokio::test]
    async fn sftp_roundtrip_preserves_contents_and_times() -> Result<()> {
        let server = spawn_server().await?;
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("source.txt");
        let destination = temp.path().join("destination.txt");
        let recovered = temp.path().join("recovered.txt");
        fs::write(&source, b"sftp-through-squire")?;
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_650_000_000);
        fs::File::options()
            .write(true)
            .open(&source)?
            .set_times(FileTimes::new().set_modified(modified))?;
        let batch = temp.path().join("commands.txt");
        fs::write(
            &batch,
            format!(
                "put -p {} {}\nget -p {} {}\nrm {}\n",
                source.display(),
                destination.display(),
                destination.display(),
                recovered.display(),
                destination.display()
            ),
        )?;
        let output = finish(openssh("sftp", server.port).args([
            "-b",
            &batch.to_string_lossy(),
            "test@127.0.0.1",
        ]))
        .await?;
        anyhow::ensure!(
            output.status.success(),
            "SFTP failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        anyhow::ensure!(
            fs::read(&recovered)? == b"sftp-through-squire",
            "Wrong SFTP payload"
        );
        anyhow::ensure!(
            fs::metadata(&recovered)?.mtime() == 1_650_000_000,
            "SFTP lost the modification time"
        );
        anyhow::ensure!(!destination.exists(), "SFTP did not remove the file");
        Ok(())
    }

    #[tokio::test]
    async fn openssh_pty_has_a_real_terminal() -> Result<()> {
        let server = spawn_server().await?;
        let output =
            finish(openssh("ssh", server.port).args(["-tt", "test@127.0.0.1", "tty"])).await?;
        anyhow::ensure!(
            output.status.success(),
            "PTY failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        anyhow::ensure!(
            output.stdout.starts_with(b"/dev/"),
            "Not a real terminal: {:?}",
            output.stdout
        );
        Ok(())
    }

    #[tokio::test]
    async fn interactive_pty_accepts_input_while_waiting_for_output() -> Result<()> {
        let server = spawn_server().await?;
        let mut child = openssh("ssh", server.port)
            .args([
                "-tt",
                "test@127.0.0.1",
                "read response; printf 'PTY-INPUT:%s\n' \"$response\"",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stdin = child.stdin.take().context("Missing OpenSSH input")?;
        stdin.write_all(b"hello-from-client\n").await?;
        // Keep stdin open while the shell reads; EOF can hang up a PTY.
        let output = timeout(Duration::from_secs(15), child.wait_with_output())
            .await
            .context("PTY stopped accepting input")??;
        drop(stdin);
        anyhow::ensure!(
            output.status.success(),
            "Interactive OpenSSH failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        anyhow::ensure!(
            String::from_utf8_lossy(&output.stdout).contains("PTY-INPUT:hello-from-client"),
            "No response to interactive input: {:?}",
            output.stdout
        );
        Ok(())
    }

    #[tokio::test]
    async fn forwarding_rejects_non_loopback_addresses() -> Result<()> {
        let server = spawn_server().await?;
        for remote in ["example.com:80", "[::ffff:127.0.0.1]:80"] {
            let output =
                finish(openssh("ssh", server.port).args(["-W", remote, "test@127.0.0.1"])).await?;
            anyhow::ensure!(
                !output.status.success(),
                "Unexpectedly forwarded to {remote}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn forwarding_to_literal_loopback_succeeds() -> Result<()> {
        let server = spawn_server().await?;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let target_port = listener.local_addr()?.port();
        let target = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut bytes = [0; 5];
            stream.read_exact(&mut bytes).await?;
            anyhow::ensure!(&bytes == b"hello");
            stream.write_all(b"world").await?;
            stream.shutdown().await?;
            Ok::<(), anyhow::Error>(())
        });
        let mut client = openssh("ssh", server.port)
            .args(["-W", &format!("localhost:{target_port}"), "test@127.0.0.1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        client
            .stdin
            .take()
            .context("Missing SSH input")?
            .write_all(b"hello")
            .await?;
        let output = timeout(Duration::from_secs(12), client.wait_with_output())
            .await
            .context("Loopback forward timed out")??;
        target.await??;
        anyhow::ensure!(
            output.status.success(),
            "Forwarding failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        anyhow::ensure!(output.stdout == b"world", "Incorrect forward payload");
        Ok(())
    }
}
