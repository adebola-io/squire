//! Same-origin browser pixels and bounded human input (Protocol v3).
//!
//! Node authorizes tab ownership and owns persistent CDP capture; Rust encodes
//! H.264 video natively (`browser_video.rs`) and serves each viewer over ONE
//! WebSocket (`/live`) with 16-byte binary frames, compact ACKs, and
//! delay-based bitrate control (`DelayEst` + `RateCtl`).
use crate::{
    browser_media::{self, Codec, MediaFrame},
    browser_video::{EncodedVideoFrame, TabEncoder},
    state::AppState,
    util::{hex, json_error},
};
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        Extension, Path, State,
    },
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{stream::FuturesOrdered, SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tokio_util::sync::CancellationToken;

const TAB_CLOSED_CODE: u16 = 4404;
const SCOPE_REVOKED_CODE: u16 = 4403;
const HOST_UNAVAILABLE_CODE: u16 = 1011;
const POLICY_CODE: u16 = 1008;

const PROTOCOL: u64 = 3;
const MAX_CONTROL_BYTES: usize = 16 * 1024;
const PING_EVERY: Duration = Duration::from_secs(10);
const LIVENESS: Duration = Duration::from_secs(30);
const SEND_DEADLINE: Duration = Duration::from_secs(5);
const MAX_INVALID: u32 = 8;

const MAX_INFLIGHT_INPUT: usize = 8;
const MAX_DISCRETE_QUEUE: usize = 64;
const MOTION_PER_SECOND: u32 = 240;
const DISCRETE_PER_SECOND: u32 = 120;
const MAX_TEXT: usize = 4096;

const START_LOCAL_KBPS: f64 = 8_000.0;
const START_REMOTE_KBPS: f64 = 3_000.0;
const MIN_KBPS: f64 = 300.0;
const MAX_KBPS: f64 = 12_000.0;
const TARGET_INTERVAL_MS: f64 = 1000.0 / 60.0;

// ---------------------------------------------------------------------------
// Tab registry
// ---------------------------------------------------------------------------

pub(crate) type FrameChannels = Arc<Mutex<HashMap<String, TabFrames>>>;

pub(crate) struct TabFrames {
    pub scopes: HashSet<String>,
    /// Newest accepted source image (JPEG or exact-detail PNG).
    pub latest: watch::Sender<Option<Arc<MediaFrame>>>,
    /// Latest coordinator announcement (`viewer_epoch`).
    pub capture: watch::Sender<Option<Arc<Value>>>,
    /// Viewer session that holds the human input lease.
    pub owner: watch::Sender<Option<String>>,
    /// Last capture demand sent to Node.
    pub demand: Option<Value>,
    /// Owned RAII native Rust H.264 encoder while H.264 viewers are attached.
    pub encoder: Option<TabEncoder>,
}

impl TabFrames {
    pub fn new() -> Self {
        Self {
            scopes: HashSet::new(),
            latest: watch::channel(None).0,
            capture: watch::channel(None).0,
            owner: watch::channel(None).0,
            demand: None,
            encoder: None,
        }
    }
}

/// An older captured image never replaces a newer accepted image.
pub(crate) fn publish_frame(frames: &FrameChannels, tab: &str, frame: Arc<MediaFrame>) {
    let encoder = {
        let frames = frames.lock().expect("browser frames");
        let Some(entry) = frames.get(tab) else {
            return;
        };
        let identity = frame.meta.identity();
        let newer = entry
            .latest
            .borrow()
            .as_ref()
            .is_none_or(|current| identity > current.meta.identity());
        if !newer {
            return;
        }
        entry.latest.send_replace(Some(frame.clone()));
        entry.encoder.as_ref().map(|e| e.handle())
    };
    if let Some(encoder) = encoder {
        if frame.meta.codec == Codec::Jpeg {
            encoder.push(frame);
        }
    }
}

pub(crate) fn apply_capture_event(frames: &FrameChannels, value: &Value) {
    let Some(tab) = value["tab"].as_str() else {
        return;
    };
    if let Some(entry) = frames.lock().expect("browser frames").get(tab) {
        entry.capture.send_replace(Some(Arc::new(value.clone())));
    }
}

pub(crate) fn apply_owner_event(frames: &FrameChannels, value: &Value) {
    let Some(tab) = value["tab"].as_str() else {
        return;
    };
    if let Some(entry) = frames.lock().expect("browser frames").get(tab) {
        entry
            .owner
            .send_replace(value["owner"].as_str().map(str::to_owned));
    }
}

// ---------------------------------------------------------------------------
// Sessions & delay-based rate control (inspired by tembo/voxl)
// ---------------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct SessionRegistry {
    sessions: Mutex<HashMap<String, Arc<ViewerSession>>>,
}

impl SessionRegistry {
    fn insert(&self, session: Arc<ViewerSession>) {
        self.sessions
            .lock()
            .expect("viewer sessions")
            .insert(session.id.clone(), session);
    }
    fn get(&self, id: &str) -> Option<Arc<ViewerSession>> {
        self.sessions
            .lock()
            .expect("viewer sessions")
            .get(id)
            .cloned()
    }
    fn remove(&self, id: &str) {
        self.sessions.lock().expect("viewer sessions").remove(id);
    }
    fn matching(&self, pred: impl Fn(&ViewerSession) -> bool) -> Vec<Arc<ViewerSession>> {
        self.sessions
            .lock()
            .expect("viewer sessions")
            .values()
            .filter(|session| pred(session))
            .cloned()
            .collect()
    }
    fn for_tab(&self, tab: &str) -> Vec<Arc<ViewerSession>> {
        self.matching(|session| session.tab == tab)
    }
    pub(crate) fn route(&self, value: &Value) {
        let Some(session) = value["viewer"].as_str().and_then(|id| self.get(id)) else {
            return;
        };
        let id = value["id"].clone();
        let message = match value["event"].as_str() {
            Some("viewer_input_complete") => json!({
                "t": "inputComplete", "id": id,
                "payload": {
                    "inputSeq": value["inputSeq"], "ok": value["ok"],
                    "result": value.get("result"), "error": value.get("error"),
                    "dispatchMs": value.get("dispatchMs"),
                }
            }),
            Some("viewer_focus") => json!({
                "t": "focus", "id": id,
                "payload": { "inputSeq": value["inputSeq"], "focus": value["focus"] }
            }),
            Some("viewer_control") => json!({
                "t": "control", "id": id,
                "payload": { "inputSeq": value["inputSeq"], "control": value["control"] }
            }),
            _ => return,
        };
        session.send_text(message.to_string(), true);
    }
    pub(crate) fn capture_error(&self, value: &Value) {
        let Some(tab) = value["tab"].as_str() else {
            return;
        };
        for session in self.for_tab(tab) {
            session.send_text(
                json!({
                    "t": "error",
                    "payload": { "code": value["code"], "message": value["message"] }
                })
                .to_string(),
                true,
            );
        }
    }
    pub(crate) fn revoke(&self, tab: Option<&str>, scope: &str) {
        for session in self.matching(|s| s.scope == scope && tab.is_none_or(|tab| tab == s.tab)) {
            session.close(SCOPE_REVOKED_CODE, "scope_revoked");
        }
    }
    pub(crate) fn close_all(&self, code: u16, reason: &'static str) {
        for session in self.matching(|_| true) {
            session.close(code, reason);
        }
    }
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
struct Display {
    display_width: f64,
    display_height: f64,
    dpr: f64,
}

impl Display {
    fn valid(&self) -> bool {
        (0.0..=16_384.0).contains(&self.display_width)
            && (0.0..=16_384.0).contains(&self.display_height)
            && (0.25..=8.0).contains(&self.dpr)
    }
    fn pixel_bounds(&self) -> (u32, u32) {
        // Hardware VideoToolbox on macOS handles crisp 1920x1200 in ~2 ms;
        // never downscale below 1280x720 on desktop just because a sidebar is open.
        let (dpr_cap, min_w, min_h, cap_w, cap_h) = if cfg!(target_os = "macos") {
            (1.5, 1280, 720, 1920, 1200)
        } else if crate::util::low_ram_host() {
            (1.0, 640, 360, 1280, 800)
        } else {
            (1.25, 1280, 720, 1440, 900)
        };
        let effective_dpr = self.dpr.min(dpr_cap);
        let w = (self.display_width * effective_dpr).round() as u32;
        let h = (self.display_height * effective_dpr).round() as u32;
        (w.clamp(min_w, cap_w), h.clamp(min_h, cap_h))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientHello {
    #[serde(flatten)]
    display: Display,
    #[serde(default)]
    h264: bool,
    #[serde(default)]
    h264_reason: Option<String>,
}

struct Inflight {
    id: u32,
    sent: Instant,
    bytes: usize,
}

/// Send -> ack delay tracking: `base_ms` expires every 10s so geographic RTT is
/// absorbed cleanly while any excess over it measures real queueing.
struct DelayEst {
    base_ms: f64,
    base_at: Instant,
    queue_ms: f64,
}

impl Default for DelayEst {
    fn default() -> Self {
        Self {
            base_ms: f64::MAX,
            base_at: Instant::now(),
            queue_ms: 0.0,
        }
    }
}

struct RateEst {
    window_start: Instant,
    bytes: usize,
    rate_bps: f64,
}

impl Default for RateEst {
    fn default() -> Self {
        Self {
            window_start: Instant::now(),
            bytes: 0,
            rate_bps: 0.0,
        }
    }
}

/// Delay-based bitrate adaptation: ramps smoothly during slow start, backs off
/// toward measured delivery rate the instant `queue_ms > 30 ms` so TCP buffers
/// never bloat, and probes gently upward only while traffic presses the cap.
struct RateCtl {
    target_kbps: f64,
    last_eval: Instant,
    last_dec: Instant,
    last_inc: Instant,
    slow_start: bool,
    ceiling_kbps: f64,
    ceiling_at: Instant,
}

impl RateCtl {
    fn new(local: bool) -> Self {
        let past = Instant::now() - Duration::from_secs(10);
        Self {
            target_kbps: if local {
                START_LOCAL_KBPS
            } else {
                START_REMOTE_KBPS
            },
            last_eval: past,
            last_dec: past,
            last_inc: past,
            slow_start: true,
            ceiling_kbps: f64::MAX,
            ceiling_at: past,
        }
    }

    fn update(
        &mut self,
        queue_ms: f64,
        oldest_ms: u128,
        min_rtt_ms: f64,
        delivered_kbps: f64,
    ) -> u32 {
        if self.last_eval.elapsed() < Duration::from_millis(100) {
            return self.target_kbps as u32;
        }
        self.last_eval = Instant::now();
        let congested = queue_ms > 30.0 || oldest_ms as f64 > min_rtt_ms + 80.0;
        let clear = queue_ms <= 15.0;
        let now = Instant::now();

        if congested && self.last_dec.elapsed() >= Duration::from_millis(300) {
            let mut next = self.target_kbps * 0.85;
            if delivered_kbps > 0.0 && delivered_kbps >= self.target_kbps * 0.5 {
                self.ceiling_kbps = delivered_kbps;
                self.ceiling_at = now;
                next = next.min(delivered_kbps * 0.85);
            }
            self.target_kbps = next.max(MIN_KBPS);
            self.last_dec = now;
            self.slow_start = false;
        } else if self.slow_start
            && !congested
            && clear
            && self.last_inc.elapsed() >= Duration::from_millis(250)
            && delivered_kbps >= self.target_kbps * 0.5
        {
            self.target_kbps = (self.target_kbps * 1.5).min(MAX_KBPS);
            self.last_inc = now;
        } else if !congested
            && clear
            && self.last_dec.elapsed() >= Duration::from_secs(1)
            && delivered_kbps >= self.target_kbps * 0.5
        {
            if self.ceiling_at.elapsed() >= Duration::from_secs(15) {
                self.ceiling_kbps = f64::MAX;
            }
            if self.target_kbps < self.ceiling_kbps * 0.9
                && self.last_inc.elapsed() >= Duration::from_millis(200)
            {
                self.target_kbps = (self.target_kbps * 1.06 + 100.0)
                    .min(self.ceiling_kbps * 0.9)
                    .min(MAX_KBPS);
                self.last_inc = now;
            } else if self.target_kbps >= self.ceiling_kbps * 0.9
                && self.last_inc.elapsed() >= Duration::from_millis(1000)
            {
                self.target_kbps = (self.target_kbps * 1.02).min(MAX_KBPS);
                self.last_inc = now;
            }
        }
        self.target_kbps as u32
    }
}

struct Flow {
    display: Option<Display>,
    h264: bool,
    exact: bool,
    started: bool,
    inflight: VecDeque<Inflight>,
    delay: DelayEst,
    delivered: RateEst,
    rate: RateCtl,
}

impl Flow {
    fn new(local: bool) -> Self {
        Self {
            display: None,
            h264: false,
            exact: false,
            started: false,
            inflight: VecDeque::new(),
            delay: DelayEst::default(),
            delivered: RateEst::default(),
            rate: RateCtl::new(local),
        }
    }

    fn min_rtt_ms(&self) -> f64 {
        if self.delay.base_ms.is_finite() && self.delay.base_ms < 10_000.0 {
            self.delay.base_ms.max(10.0)
        } else {
            40.0
        }
    }

    /// True if another frame may be pushed without bloating TCP/yamux queues.
    fn flow_ok(&mut self) -> (bool, bool) {
        let n = self.inflight.len();
        if n == 0 {
            return (true, false);
        }
        let age = self
            .inflight
            .front()
            .map(|f| f.sent.elapsed().as_millis())
            .unwrap_or(0);
        if age > 4000 {
            self.inflight.clear();
            self.started = false;
            return (false, true);
        }
        let rtt = self.min_rtt_ms();
        let max_n = (((rtt + 60.0) / TARGET_INTERVAL_MS).ceil() as usize + 3).clamp(5, 32);
        let max_age = rtt as u128 + 150;
        (n < max_n && age <= max_age, false)
    }

    fn on_sent(&mut self, id: u32, bytes: usize) {
        self.inflight.push_back(Inflight {
            id,
            sent: Instant::now(),
            bytes,
        });
    }

    fn on_ack(&mut self, id: u32) -> u32 {
        let mut acked = 0usize;
        let mut sample = None;
        while let Some(front) = self.inflight.front() {
            if wrapping_le(front.id, id) {
                acked += front.bytes;
                if front.id == id {
                    sample = Some(front.sent.elapsed().as_secs_f64() * 1000.0);
                }
                self.inflight.pop_front();
            } else {
                break;
            }
        }
        if let Some(ms) = sample {
            if ms < self.delay.base_ms || self.delay.base_at.elapsed().as_secs() >= 10 {
                self.delay.base_ms = ms;
                self.delay.base_at = Instant::now();
            }
            let qd = (ms - self.delay.base_ms).max(0.0);
            self.delay.queue_ms = self.delay.queue_ms * 0.7 + qd * 0.3;
        }
        self.delivered.bytes += acked;
        let elapsed = self.delivered.window_start.elapsed().as_secs_f64();
        if elapsed >= 0.5 {
            let rate = self.delivered.bytes as f64 * 8.0 / elapsed;
            self.delivered.rate_bps = if self.delivered.rate_bps == 0.0 {
                rate
            } else {
                self.delivered.rate_bps * 0.6 + rate * 0.4
            };
            self.delivered.bytes = 0;
            self.delivered.window_start = Instant::now();
        }
        let oldest_ms = self
            .inflight
            .front()
            .map(|f| f.sent.elapsed().as_millis())
            .unwrap_or(0);
        let rtt = self.min_rtt_ms();
        let delivered_kbps = self.delivered.rate_bps / 1000.0;
        self.rate
            .update(self.delay.queue_ms, oldest_ms, rtt, delivered_kbps)
    }
}

fn wrapping_le(a: u32, b: u32) -> bool {
    b.wrapping_sub(a) < 0x8000_0000
}

struct InputItem {
    id: Value,
    seq: Option<u32>,
    geometry: Option<u32>,
    action: &'static str,
    event: Option<Value>,
    motion: bool,
}

pub(crate) struct ViewerSession {
    id: String,
    scope: String,
    tab: String,
    cancel: CancellationToken,
    reason: Mutex<Option<(u16, &'static str)>>,
    priority: mpsc::Sender<String>,
    normal: mpsc::Sender<String>,
    flow: Mutex<Flow>,
    wake: Notify,
    input: Mutex<VecDeque<InputItem>>,
    input_ready: Notify,
    alive: Mutex<Instant>,
    target_kbps: AtomicU32,
    h264_enabled: AtomicBool,
    congested: AtomicBool,
    frame_counter: AtomicU32,
    _lease: ViewerLease,
}

impl ViewerSession {
    fn send_text(&self, text: String, priority: bool) {
        let channel = if priority {
            &self.priority
        } else {
            &self.normal
        };
        if channel.try_send(text).is_err() {
            self.close(POLICY_CODE, "control_backlog");
        }
    }
    fn close(&self, code: u16, reason: &'static str) {
        {
            let mut slot = self.reason.lock().expect("session reason");
            if slot.is_none() {
                *slot = Some((code, reason));
            }
        }
        self.cancel.cancel();
    }
    fn close_reason(&self) -> (u16, &'static str) {
        self.reason
            .lock()
            .expect("session reason")
            .unwrap_or((1000, "closed"))
    }
    fn touch(&self) {
        *self.alive.lock().expect("session liveness") = Instant::now();
    }
    fn idle(&self) -> Duration {
        self.alive.lock().expect("session liveness").elapsed()
    }
    fn next_fallback_id(&self) -> u32 {
        // Reserve high bit for JPEG/PNG fallback/exact frames so ACK ids never collide with H.264 ids.
        0x8000_0000 | (self.frame_counter.fetch_add(1, Ordering::Relaxed) & 0x7fff_ffff)
    }
}

/// Owns the Node viewer reference from start until session drop.
pub(crate) struct ViewerLease {
    id: String,
    browser: Arc<crate::browser::BrowserService>,
}

impl Drop for ViewerLease {
    fn drop(&mut self) {
        let browser = self.browser.clone();
        let id = self.id.clone();
        tokio::spawn(async move {
            let _ = browser
                .viewer_request(json!({"action":"stop", "viewer":id}))
                .await;
        });
    }
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/browser/active-conversations", get(active_conversations))
        .route("/browser/tabs", get(shared_tabs))
        .route("/browser/:kind/:id/tabs", get(tabs))
        .route("/browser/:kind/:id/tabs/:tab/close", post(close_tab))
        .route("/browser/:kind/:id/tabs/:tab/live", get(live_socket))
}

fn require_origin(headers: &HeaderMap) -> Option<Response> {
    let present = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| !value.is_empty() && value != "null");
    (!present).then(|| json_error(StatusCode::FORBIDDEN, "missing_origin"))
}

fn valid_scope_id(kind: &str, id: &str) -> bool {
    match kind {
        "conversation" => {
            !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_digit())
        }
        "thread" => id.len() == 12 && id.bytes().all(|b| b.is_ascii_hexdigit()),
        _ => false,
    }
}

async fn scope(state: &AppState, kind: &str, id: &str) -> Option<String> {
    if !valid_scope_id(kind, id) {
        return None;
    }
    let state = state.clone();
    let id = id.to_string();
    let kind = kind.to_string();
    tokio::task::spawn_blocking(move || {
        let exists = match kind.as_str() {
            "conversation" => crate::conversations::get(&state, &id)
                .ok()
                .flatten()
                .is_some(),
            "thread" => crate::connections::thread_exists(&state, &id).unwrap_or(false),
            _ => false,
        };
        exists.then(|| format!("{kind}:{id}"))
    })
    .await
    .ok()
    .flatten()
}

async fn scope_exists(state: &AppState, scope: &str) -> bool {
    let Some((kind, id)) = scope.split_once(':') else {
        return false;
    };
    self::scope(state, kind, id).await.is_some()
}

async fn active_conversations(State(state): State<AppState>) -> Response {
    Json(state.browser.viewer_presence()).into_response()
}

async fn tabs(State(state): State<AppState>, Path((kind, id)): Path<(String, String)>) -> Response {
    let Some(scope) = scope(&state, &kind, &id).await else {
        return unavailable();
    };
    match state
        .browser
        .viewer_request(json!({"action":"list", "scope":scope}))
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(_) => Json(json!({"tabs":[]})).into_response(),
    }
}

/// Who a scope is, for labelling its tabs: a conversation's title and current
/// model, or a Connection thread's title and client. `None` when it is gone.
fn scope_owner(state: &AppState, scope: &str) -> Option<Value> {
    let (kind, id) = scope.split_once(':')?;
    if !valid_scope_id(kind, id) {
        return None;
    }
    match kind {
        "conversation" => {
            let conversation = crate::conversations::get(state, id).ok().flatten()?;
            Some(json!({
                "kind": kind,
                "id": id,
                "title": conversation.title,
                "model": conversation.current_model,
            }))
        }
        "thread" => {
            let thread = crate::connections::thread_info(state, id).ok().flatten()?;
            Some(json!({
                "kind": kind,
                "id": id,
                "title": thread.title,
                "client": thread.client,
            }))
        }
        _ => None,
    }
}

/// Resolves raw scope strings on each tab into validated owner descriptors,
/// caching each distinct scope once and dropping tabs with no valid owners.
fn resolve_shared_tabs(
    tabs: Value,
    mut resolve_owner: impl FnMut(&str) -> Option<Value>,
) -> Vec<Value> {
    let Value::Array(items) = tabs else {
        return Vec::new();
    };
    let mut owners = HashMap::<String, Option<Value>>::new();
    let mut out = Vec::with_capacity(items.len());
    for mut tab in items {
        let scopes = std::mem::take(&mut tab["scopes"]);
        let list: Vec<Value> = scopes
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|scope| {
                owners
                    .entry(scope.to_owned())
                    .or_insert_with(|| resolve_owner(scope))
                    .clone()
            })
            .collect();
        if list.is_empty() {
            continue;
        }
        if let Some(object) = tab.as_object_mut() {
            object.remove("scopes");
            object.insert("owners".into(), Value::Array(list));
        }
        out.push(tab);
    }
    out
}

/// Every tab of the one shared browser, each with the conversations and threads
/// that own it. Owners are validated here exactly as a scoped route would, so a
/// tab is reachable afterwards only through one of the owners listed for it.
async fn shared_tabs(State(state): State<AppState>) -> Response {
    let Ok(mut value) = state
        .browser
        .viewer_request(json!({"action":"list", "all":true}))
        .await
    else {
        return Json(json!({"tabs":[]})).into_response();
    };
    let tabs = std::mem::take(&mut value["tabs"]);
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_shared_tabs(tabs, |scope| scope_owner(&state, scope))
    })
    .await
    .unwrap_or_default();
    Json(json!({"tabs": resolved})).into_response()
}

async fn close_tab(
    State(state): State<AppState>,
    Path((kind, id, tab)): Path<(String, String, String)>,
) -> Response {
    let Some(scope) = scope(&state, &kind, &id).await else {
        return unavailable();
    };
    match state
        .browser
        .viewer_request(json!({"action":"close", "scope":scope, "tab":tab}))
        .await
    {
        Ok(value) => Json(value).into_response(),
        Err(_) => unavailable(),
    }
}

fn unavailable() -> Response {
    json_error(StatusCode::NOT_FOUND, "Browser tab unavailable")
}

fn owner_label(owner: Option<&str>, session: &str) -> &'static str {
    match owner {
        None => "none",
        Some(owner) if owner == session => "self",
        Some(_) => "other",
    }
}

/// Recomputes display-aware capture demand and encoder bitrate cap across all
/// active viewers of `tab`.
fn sync_demand(state: &AppState, tab: &str, fallback_scope: Option<&str>) {
    let sessions = state.browser.viewer_sessions().for_tab(tab);
    if sessions.is_empty() {
        state.browser.viewer_reset_inactive(tab);
        return;
    }
    let Some(scope) = sessions
        .first()
        .map(|s| s.scope.clone())
        .or(fallback_scope.map(str::to_owned))
    else {
        return;
    };
    let mut max_w = 0u32;
    let mut max_h = 0u32;
    let mut exact = false;
    let mut any_h264 = false;
    let mut min_kbps = u32::MAX;
    for s in &sessions {
        let flow = s.flow.lock().expect("viewer flow");
        exact |= flow.exact;
        any_h264 |= flow.h264;
        if let Some(display) = flow.display {
            let (w, h) = display.pixel_bounds();
            max_w = max_w.max(w);
            max_h = max_h.max(h);
        }
        drop(flow);
        min_kbps = min_kbps.min(s.target_kbps.load(Ordering::Relaxed));
    }
    if any_h264 && min_kbps < u32::MAX {
        state
            .browser
            .with_encoder(tab, |enc| enc.set_target_kbps(min_kbps));
    } else if !any_h264 {
        state.browser.viewer_stop_encoder(tab);
    }
    if max_w == 0 || max_h == 0 {
        max_w = 1440;
        max_h = 900;
    }
    if exact {
        max_w = max_w.max(2560);
        max_h = max_h.max(1600);
    }
    let quality = if any_h264 {
        // Keep screencast input crisp (82 desktop / 76 low-RAM VM) so settled
        // paintover frames sharpen cleanly without JPEG ringing artifacts.
        if crate::util::low_ram_host() {
            76
        } else {
            82
        }
    } else if min_kbps < 2_500 {
        60
    } else if min_kbps < 6_000 {
        70
    } else {
        80
    };
    let demand = json!({
        "maxWidth": max_w,
        "maxHeight": max_h,
        "quality": quality,
        "exact": exact,
    });
    if !state.browser.viewer_set_demand(tab, &demand) {
        return;
    }
    let browser = state.browser.clone();
    let tab = tab.to_owned();
    tokio::spawn(async move {
        let _ = browser
            .viewer_request(json!({"action":"demand", "scope":scope, "tab":tab, "demand":demand}))
            .await;
    });
}

// ---------------------------------------------------------------------------
// Single-WebSocket Live Stream (`/browser/:kind/:id/tabs/:tab/live`)
// ---------------------------------------------------------------------------

async fn live_socket(
    State(state): State<AppState>,
    Path((kind, id, tab)): Path<(String, String, String)>,
    tunnelled: Option<Extension<crate::desktop::Tunnelled>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if let Some(rejection) = require_origin(&headers) {
        return rejection;
    }
    let Some(scope) = scope(&state, &kind, &id).await else {
        return unavailable();
    };
    let local = tunnelled.is_none();

    let session_id = hex(&rand::random::<[u8; 16]>());
    let lease = ViewerLease {
        id: session_id.clone(),
        browser: state.browser.clone(),
    };
    match state
        .browser
        .viewer_request(json!({
            "action": "start",
            "scope": scope,
            "tab": tab,
            "viewer": session_id,
        }))
        .await
    {
        Ok(_) => {}
        Err(error) if error == "too_many_browser_viewers" => {
            return json_error(StatusCode::TOO_MANY_REQUESTS, "Too many browser viewers");
        }
        Err(_) => return unavailable(),
    }
    if !state.browser.viewer_tab_attached(&tab, &scope) {
        return unavailable();
    }

    let (priority, priority_rx) = mpsc::channel(64);
    let (normal, normal_rx) = mpsc::channel(64);
    let initial_kbps = if local {
        START_LOCAL_KBPS as u32
    } else {
        START_REMOTE_KBPS as u32
    };
    let session = Arc::new(ViewerSession {
        id: session_id,
        scope,
        tab,
        cancel: CancellationToken::new(),
        reason: Mutex::new(None),
        priority,
        normal,
        flow: Mutex::new(Flow::new(local)),
        wake: Notify::new(),
        input: Mutex::new(VecDeque::new()),
        input_ready: Notify::new(),
        alive: Mutex::new(Instant::now()),
        target_kbps: AtomicU32::new(initial_kbps),
        h264_enabled: AtomicBool::new(false),
        congested: AtomicBool::new(false),
        frame_counter: AtomicU32::new(1),
        _lease: lease,
    });

    ws.max_message_size(MAX_CONTROL_BYTES)
        .max_frame_size(MAX_CONTROL_BYTES)
        .on_upgrade(move |socket| async move {
            run_live(socket, state, session, priority_rx, normal_rx).await;
        })
        .into_response()
}

fn pack_media(kind: u8, flags: u8, id: u32, frame: &MediaFrame) -> Vec<u8> {
    browser_media::pack_viewer_frame(
        kind,
        flags,
        id,
        frame.meta.geometry_epoch,
        frame.meta.css_width,
        frame.meta.css_height,
        frame.meta.pixel_width,
        frame.meta.pixel_height,
        &frame.bytes,
    )
}

async fn run_live(
    socket: WebSocket,
    state: AppState,
    session: Arc<ViewerSession>,
    mut priority: mpsc::Receiver<String>,
    mut normal: mpsc::Receiver<String>,
) {
    state.browser.viewer_sessions().insert(session.clone());
    let Some((mut latest, mut capture, mut owner)) = state.browser.viewer_watch(&session.tab)
    else {
        let (mut sink, _) = socket.split();
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: TAB_CLOSED_CODE,
                reason: "tab_closed".into(),
            })))
            .await;
        cleanup_session(&state, &session);
        return;
    };

    let (mut sink, mut stream) = socket.split();
    let initial_capture = capture
        .borrow_and_update()
        .clone()
        .map(|v| (*v).clone())
        .unwrap_or(Value::Null);
    let initial_owner = owner_label(owner.borrow_and_update().as_deref(), &session.id);
    session.send_text(
        json!({
            "t": "hello",
            "v": PROTOCOL,
            "session": session.id,
            "capture": initial_capture,
            "inputOwner": initial_owner,
        })
        .to_string(),
        true,
    );

    let dispatcher = tokio::spawn(dispatch_input(state.clone(), session.clone()));
    let mut reader = ControlReader::default();

    let mut video_rx: Option<broadcast::Receiver<Arc<EncodedVideoFrame>>> = None;
    let mut last_jpeg_id: Option<(u32, u32)> = None;
    let mut last_png_id: Option<(u32, u32)> = None;
    let mut last_geometry: Option<u64> = None;

    let stats_on = std::env::var("SQUIRE_BROWSER_STREAM_STATS").as_deref() == Ok("1");
    let mut stats_at = Instant::now();

    let mut ping = tokio::time::interval(PING_EVERY);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    ping.tick().await;
    let mut watchdog = tokio::time::interval(Duration::from_secs(1));
    watchdog.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    watchdog.tick().await;

    loop {
        // Lazily subscribe to the tab's native H.264 encoder once client enables H.264.
        if session.h264_enabled.load(Ordering::Acquire) && video_rx.is_none() {
            if let Some(enc) = state.browser.viewer_ensure_encoder(&session.tab) {
                enc.set_target_kbps(session.target_kbps.load(Ordering::Relaxed));
                video_rx = Some(enc.subscribe());
                enc.request_keyframe();
                // Seed immediately from the latest cached JPEG only if its
                // geometryEpoch matches the latest capture announcement so a
                // newly joining viewer never paints a stale geometry frame.
                let min_geo = capture
                    .borrow()
                    .as_deref()
                    .and_then(|v| v["geometryEpoch"].as_u64())
                    .unwrap_or(0) as u32;
                if let Some(frame) = latest.borrow().clone() {
                    if frame.meta.codec == Codec::Jpeg && frame.meta.geometry_epoch >= min_geo {
                        enc.push(frame);
                    }
                }
            }
        } else if !session.h264_enabled.load(Ordering::Acquire) && video_rx.is_some() {
            video_rx = None;
        }

        // Send an exact-detail PNG immediately whenever one arrives and exact is enabled.
        let pending_exact_png = {
            let exact = session.flow.lock().expect("viewer flow").exact;
            if exact {
                latest
                    .borrow()
                    .clone()
                    .filter(|f| f.meta.codec == Codec::Png && f.meta.still)
                    .filter(|f| last_png_id.is_none_or(|last| f.meta.identity() > last))
            } else {
                None
            }
        };
        if let Some(png) = pending_exact_png {
            last_png_id = Some(png.meta.identity());
            let packet = pack_media(browser_media::BIN_PNG, 0, session.next_fallback_id(), &png);
            if !send_or_close(&mut sink, &session, Message::Binary(packet)).await {
                break;
            }
            continue;
        }

        // For non-WebCodecs clients, stream JPEG frames with flow control.
        if !session.h264_enabled.load(Ordering::Acquire) {
            let next_jpeg = {
                let mut flow = session.flow.lock().expect("viewer flow");
                (flow.display.is_some() && flow.flow_ok().0)
                    .then(|| {
                        latest
                            .borrow()
                            .clone()
                            .filter(|f| f.meta.codec == Codec::Jpeg)
                            .filter(|f| last_jpeg_id.is_none_or(|last| f.meta.identity() > last))
                    })
                    .flatten()
            };
            if let Some(jpeg) = next_jpeg {
                last_jpeg_id = Some(jpeg.meta.identity());
                let frame_id = session.next_fallback_id();
                let packet = pack_media(browser_media::BIN_JPEG, 1, frame_id, &jpeg);
                let byte_len = packet.len();
                session
                    .flow
                    .lock()
                    .expect("viewer flow")
                    .on_sent(frame_id, byte_len);
                if !send_or_close(&mut sink, &session, Message::Binary(packet)).await {
                    break;
                }
                continue;
            }
        }

        tokio::select! {
            biased;
            () = session.cancel.cancelled() => break,
            Some(text) = priority.recv() => {
                if !send_or_close(&mut sink, &session, Message::Text(text)).await {
                    break;
                }
            }
            incoming = stream.next() => {
                let Some(Ok(message)) = incoming else { break };
                session.touch();
                match message {
                    Message::Text(text) => {
                        if !reader.handle(&state, &session, &text) {
                            session.close(POLICY_CODE, "invalid_messages");
                            break;
                        }
                        if stats_on && stats_at.elapsed() >= Duration::from_secs(2) && text.starts_with("a,") {
                            let flow = session.flow.lock().expect("viewer flow");
                            tracing::info!(
                                "[browser_viewer] tab={} h264={} rttMs={:.1} queueMs={:.1} inflight={} deliveredKbps={:.0} targetKbps={:.0}",
                                session.tab,
                                flow.h264,
                                flow.min_rtt_ms(),
                                flow.delay.queue_ms,
                                flow.inflight.len(),
                                flow.delivered.rate_bps / 1000.0,
                                flow.rate.target_kbps,
                            );
                            stats_at = Instant::now();
                        }
                    }
                    Message::Close(_) => break,
                    Message::Pong(_) => {}
                    Message::Binary(_) => {
                        reader.invalid += 1;
                        if reader.invalid > MAX_INVALID {
                            session.close(POLICY_CODE, "invalid_messages");
                            break;
                        }
                    }
                    _ => {}
                }
            }
            video_msg = async {
                match video_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match video_msg {
                    Ok(frame) => {
                        let (should_send, need_key, is_congested) = {
                            let mut flow = session.flow.lock().expect("viewer flow");
                            if !flow.started {
                                if !frame.keyframe {
                                    (false, true, false)
                                } else {
                                    flow.started = true;
                                    flow.inflight.clear();
                                    (true, false, false)
                                }
                            } else {
                                // Never drop an already-encoded H.264 P-frame on transient
                                // bursts (which would break the delta chain and cause IDR
                                // storms). Instead, signal pre-encode backpressure to the
                                // encoder and only resync on a true > 4s stall.
                                let (ok, stalled) = flow.flow_ok();
                                if stalled && !frame.keyframe {
                                    (false, true, false)
                                } else {
                                    (true, false, !ok)
                                }
                            }
                        };
                        if need_key {
                            state.browser.with_encoder(&session.tab, |e| e.request_keyframe());
                        }
                        if should_send {
                            let flags = (frame.keyframe as u8) | if frame.paintover { 2 } else { 0 };
                            let packet = browser_media::pack_viewer_frame(
                                browser_media::BIN_H264,
                                flags,
                                frame.id,
                                frame.geometry_epoch,
                                frame.css_width,
                                frame.css_height,
                                frame.pixel_width,
                                frame.pixel_height,
                                &frame.bytes,
                            );
                            let byte_len = packet.len();
                            let next_congested = {
                                let mut flow = session.flow.lock().expect("viewer flow");
                                flow.on_sent(frame.id, byte_len);
                                !flow.flow_ok().0
                            };
                            let now_congested = is_congested || next_congested;
                            if session.congested.swap(now_congested, Ordering::AcqRel)
                                != now_congested
                            {
                                sync_encoder_backpressure(&state, &session.tab);
                            }
                            if !send_or_close(&mut sink, &session, Message::Binary(packet)).await {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        session.flow.lock().expect("viewer flow").started = false;
                        state.browser.with_encoder(&session.tab, |e| e.request_keyframe());
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        video_rx = None;
                    }
                }
            }
            changed = latest.changed() => {
                if changed.is_err() {
                    session.close(TAB_CLOSED_CODE, "tab_closed");
                    break;
                }
                if latest.borrow().is_none() {
                    session.close(HOST_UNAVAILABLE_CODE, "browser_host_unavailable");
                    break;
                }
            }
            changed = capture.changed() => {
                if changed.is_err() {
                    session.close(TAB_CLOSED_CODE, "tab_closed");
                    break;
                }
                let Some(value) = capture.borrow_and_update().clone() else { continue };
                let geometry = value["geometryEpoch"].as_u64();
                if geometry != last_geometry {
                    last_geometry = geometry;
                    session.send_text(
                        json!({
                            "t": "geometry",
                            "payload": {
                                "geometryEpoch": value["geometryEpoch"],
                                "captureEpoch": value["captureEpoch"],
                                "cssWidth": value["cssWidth"],
                                "cssHeight": value["cssHeight"],
                                "pixelWidth": value["pixelWidth"],
                                "pixelHeight": value["pixelHeight"],
                                "dpr": value["dpr"],
                                "reducedDetail": value["reducedDetail"],
                            }
                        })
                        .to_string(),
                        true,
                    );
                }
            }
            changed = owner.changed() => {
                if changed.is_err() {
                    session.close(TAB_CLOSED_CODE, "tab_closed");
                    break;
                }
                let label = owner_label(owner.borrow_and_update().as_deref(), &session.id);
                session.send_text(json!({ "t": "owner", "owner": label }).to_string(), false);
            }
            Some(text) = normal.recv() => {
                if !send_or_close(&mut sink, &session, Message::Text(text)).await {
                    break;
                }
            }
            () = session.wake.notified() => {}
            _ = watchdog.tick() => {
                // Guarantee pre-encode backpressure can never deadlock if a client
                // resets its decoder without ACKing dropped in-flight frames.
                if session.flow.lock().expect("viewer flow").flow_ok().1 {
                    session.congested.store(false, Ordering::Release);
                    sync_encoder_backpressure(&state, &session.tab);
                    state.browser.with_encoder(&session.tab, |e| e.request_keyframe());
                }
            }
            _ = ping.tick() => {
                if session.idle() > LIVENESS {
                    session.close(1001, "liveness");
                    break;
                }
                if !scope_exists(&state, &session.scope).await
                    || !state.browser.viewer_tab_attached(&session.tab, &session.scope)
                {
                    session.close(SCOPE_REVOKED_CODE, "scope_revoked");
                    break;
                }
                if !send_or_close(&mut sink, &session, Message::Ping(Vec::new())).await {
                    break;
                }
            }
        }
    }

    dispatcher.abort();
    let (code, reason) = session.close_reason();
    let closed = json!({ "t": "closed", "reason": reason }).to_string();
    let _ = tokio::time::timeout(Duration::from_secs(1), async {
        let _ = sink.send(Message::Text(closed)).await;
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            })))
            .await;
    })
    .await;
    cleanup_session(&state, &session);
}

fn sync_encoder_backpressure(state: &AppState, tab: &str) {
    let sessions = state.browser.viewer_sessions().for_tab(tab);
    let mut any_h264 = false;
    let mut all_congested = true;
    for s in &sessions {
        if s.h264_enabled.load(Ordering::Acquire) {
            any_h264 = true;
            if !s.congested.load(Ordering::Acquire) {
                all_congested = false;
                break;
            }
        }
    }
    state
        .browser
        .with_encoder(tab, |e| e.set_paused(any_h264 && all_congested));
}

fn cleanup_session(state: &AppState, session: &ViewerSession) {
    state.browser.viewer_sessions().remove(&session.id);
    sync_encoder_backpressure(state, &session.tab);
    sync_demand(state, &session.tab, Some(&session.scope));
}

async fn send_or_close(
    sink: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    session: &ViewerSession,
    message: Message,
) -> bool {
    let ok = matches!(
        tokio::time::timeout(SEND_DEADLINE, sink.send(message)).await,
        Ok(Ok(()))
    );
    if !ok {
        session.close(1001, "send_failed");
    }
    ok
}

// ---------------------------------------------------------------------------
// Control & input admission
// ---------------------------------------------------------------------------

#[derive(Default)]
struct ControlReader {
    invalid: u32,
    last_seq: Option<u32>,
    window_start: Option<Instant>,
    motion: u32,
    discrete: u32,
}

fn error_message(id: &Value, code: &str, message: &str) -> String {
    json!({
        "t": "error",
        "id": id,
        "payload": { "code": code, "message": message }
    })
    .to_string()
}

const MOTION: [&str; 2] = ["pointerMove", "wheel"];
const DISCRETE: [&str; 14] = [
    "pointerDown",
    "pointerUp",
    "keyDown",
    "keyUp",
    "key",
    "text",
    "composition",
    "clipboard",
    "control",
    "click",
    "back",
    "forward",
    "reload",
    "resize",
];

impl ControlReader {
    fn handle(&mut self, state: &AppState, session: &Arc<ViewerSession>, text: &str) -> bool {
        // Fast-path compact text commands from the Web Worker: `a,<frame_id>` and `kf`.
        if let Some(rest) = text.strip_prefix("a,") {
            if let Ok(frame_id) = rest.parse::<u32>() {
                let (kbps, congested) = {
                    let mut flow = session.flow.lock().expect("viewer flow");
                    let kbps = flow.on_ack(frame_id);
                    let congested = !flow.flow_ok().0;
                    (kbps, congested)
                };
                if session.congested.swap(congested, Ordering::AcqRel) != congested {
                    sync_encoder_backpressure(state, &session.tab);
                }
                if session.target_kbps.swap(kbps, Ordering::Relaxed) != kbps {
                    let min_kbps = state
                        .browser
                        .viewer_sessions()
                        .for_tab(&session.tab)
                        .iter()
                        .map(|s| s.target_kbps.load(Ordering::Relaxed))
                        .min()
                        .unwrap_or(kbps);
                    state
                        .browser
                        .with_encoder(&session.tab, |e| e.set_target_kbps(min_kbps));
                }
                session.wake.notify_one();
                return true;
            }
            self.invalid += 1;
            return self.invalid <= MAX_INVALID;
        }
        if text == "kf" {
            session.flow.lock().expect("viewer flow").started = false;
            state
                .browser
                .with_encoder(&session.tab, |e| e.request_keyframe());
            return true;
        }

        let parsed = serde_json::from_str::<Value>(text)
            .ok()
            .filter(|v| v["t"].is_string());
        let Some(message) = parsed else {
            self.invalid += 1;
            return self.invalid <= MAX_INVALID;
        };
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let payload = &message["payload"];
        let outcome: Result<(), (&str, &str)> = match message["t"].as_str().unwrap_or_default() {
            "hello" => match serde_json::from_value::<ClientHello>(payload.clone()) {
                Ok(hello) if hello.display.valid() => {
                    {
                        let mut flow = session.flow.lock().expect("viewer flow");
                        flow.display = Some(hello.display);
                        flow.h264 = hello.h264;
                        flow.started = false;
                    }
                    session.h264_enabled.store(hello.h264, Ordering::Release);
                    let reason = hello.h264_reason.as_deref().unwrap_or("unspecified");
                    if !hello.h264
                        || std::env::var("SQUIRE_BROWSER_STREAM_STATS").as_deref() == Ok("1")
                    {
                        tracing::info!(
                            "[browser_viewer] hello tab={} h264={} reason={reason} display={}x{}@{}x",
                            session.tab,
                            hello.h264,
                            hello.display.display_width as u32,
                            hello.display.display_height as u32,
                            hello.display.dpr,
                        );
                    }
                    sync_demand(state, &session.tab, None);
                    session.wake.notify_one();
                    Ok(())
                }
                _ => Err(("invalid_hello", "Invalid display description.")),
            },
            "viewport" => match serde_json::from_value::<Display>(payload.clone()) {
                Ok(display) if display.valid() => {
                    session.flow.lock().expect("viewer flow").display = Some(display);
                    sync_demand(state, &session.tab, None);
                    Ok(())
                }
                _ => Err(("invalid_viewport", "Invalid display description.")),
            },
            "exactDetail" => match payload["enabled"].as_bool() {
                Some(enabled) => {
                    session.flow.lock().expect("viewer flow").exact = enabled;
                    sync_demand(state, &session.tab, None);
                    session.wake.notify_one();
                    Ok(())
                }
                None => Err(("invalid_payload", "exactDetail requires enabled.")),
            },
            "input" => self.input(session, &id, payload),
            "claimInput" => self.queue(session, &id, "claim_input", None, None, None, false),
            "releaseInput" => self.queue(session, &id, "release_input", None, None, None, false),
            "ping" => {
                session.send_text(json!({ "t": "pong", "id": id }).to_string(), true);
                Ok(())
            }
            "close" => {
                session.close(1000, "client_closed");
                Ok(())
            }
            _ => Err(("unknown_type", "Unknown control message type.")),
        };
        if let Err((code, text)) = outcome {
            self.invalid += 1;
            session.send_text(error_message(&id, code, text), true);
            return self.invalid <= MAX_INVALID;
        }
        true
    }

    fn input(
        &mut self,
        session: &ViewerSession,
        id: &Value,
        payload: &Value,
    ) -> Result<(), (&'static str, &'static str)> {
        let seq = payload["inputSeq"]
            .as_u64()
            .filter(|seq| *seq <= u32::MAX as u64);
        let geometry = payload["geometryEpoch"]
            .as_u64()
            .filter(|epoch| *epoch <= u32::MAX as u64);
        let event = &payload["event"];
        let kind = event["type"].as_str().unwrap_or_default();
        let (Some(seq), Some(geometry)) = (seq, geometry) else {
            return Err((
                "invalid_input",
                "Input requires inputSeq and geometryEpoch.",
            ));
        };
        if !event.is_object() || (!MOTION.contains(&kind) && !DISCRETE.contains(&kind)) {
            return Err(("invalid_input", "Unsupported browser input."));
        }
        if event["text"]
            .as_str()
            .is_some_and(|text| text.chars().count() > MAX_TEXT)
        {
            return Err(("invalid_input", "Text is too large."));
        }
        if self.last_seq.is_some_and(|last| seq as u32 <= last) {
            return Err(("input_order", "inputSeq must increase."));
        }
        self.last_seq = Some(seq as u32);
        let now = Instant::now();
        if self
            .window_start
            .is_none_or(|start| now - start >= Duration::from_secs(1))
        {
            self.window_start = Some(now);
            self.motion = 0;
            self.discrete = 0;
        }
        let motion = MOTION.contains(&kind);
        if motion {
            self.motion += 1;
        } else {
            self.discrete += 1;
            if self.discrete > DISCRETE_PER_SECOND {
                session.send_text(
                    error_message(id, "rate_limited", "Too much browser input."),
                    true,
                );
                return Ok(());
            }
        }
        let over_rate = motion && self.motion > MOTION_PER_SECOND;
        self.queue(
            session,
            id,
            "input",
            Some(seq as u32),
            Some(geometry as u32),
            Some(event.clone()),
            over_rate,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn queue(
        &mut self,
        session: &ViewerSession,
        id: &Value,
        action: &'static str,
        seq: Option<u32>,
        geometry: Option<u32>,
        event: Option<Value>,
        over_rate: bool,
    ) -> Result<(), (&'static str, &'static str)> {
        let motion = event
            .as_ref()
            .and_then(|event| event["type"].as_str())
            .is_some_and(|kind| MOTION.contains(&kind));
        let item = InputItem {
            id: id.clone(),
            seq,
            geometry,
            action,
            event,
            motion,
        };
        let mut queue = session.input.lock().expect("input queue");
        if motion {
            if let Some(last) = queue
                .back_mut()
                .filter(|last| last.motion && same_segment(last, &item))
            {
                let replaced = std::mem::replace(last, item);
                if let (Some(previous), Some(current)) =
                    (replaced.event.as_ref(), last.event.as_mut())
                {
                    if current["type"] == "wheel" {
                        for axis in ["dx", "dy"] {
                            let sum = previous[axis].as_f64().unwrap_or(0.0)
                                + current[axis].as_f64().unwrap_or(0.0);
                            current[axis] = json!(sum.clamp(-3000.0, 3000.0));
                        }
                    }
                }
                return Ok(());
            }
            if over_rate {
                return Ok(());
            }
        } else if queue.iter().filter(|item| !item.motion).count() >= MAX_DISCRETE_QUEUE {
            return Err(("input_busy", "Browser input is busy."));
        }
        queue.push_back(item);
        drop(queue);
        session.input_ready.notify_one();
        Ok(())
    }
}

fn same_segment(a: &InputItem, b: &InputItem) -> bool {
    let (Some(left), Some(right)) = (a.event.as_ref(), b.event.as_ref()) else {
        return false;
    };
    left["type"] == right["type"]
        && a.geometry == b.geometry
        && left["modifiers"] == right["modifiers"]
        && left["buttons"] == right["buttons"]
}

async fn dispatch_input(state: AppState, session: Arc<ViewerSession>) {
    let mut inflight = FuturesOrdered::new();
    loop {
        while inflight.len() < MAX_INFLIGHT_INPUT {
            let Some(item) = session.input.lock().expect("input queue").pop_front() else {
                break;
            };
            let mut request = json!({
                "action": item.action,
                "scope": session.scope,
                "tab": session.tab,
                "viewer": session.id,
                "correlation": item.id,
            });
            if let Some(event) = item.event {
                request["input"] = event;
                request["inputSeq"] = json!(item.seq);
                request["geometryEpoch"] = json!(item.geometry);
            }
            let id = item.id;
            match state.browser.viewer_submit(request).await {
                Ok(response) => inflight.push_back(async move {
                    let result = tokio::time::timeout(Duration::from_secs(10), response).await;
                    (id, result)
                }),
                Err(_) => session.send_text(
                    error_message(&id, "browser_unavailable", "Browser unavailable."),
                    true,
                ),
            }
        }
        tokio::select! {
            () = session.cancel.cancelled() => break,
            Some((id, result)) = inflight.next(), if !inflight.is_empty() => {
                match result {
                    Ok(Ok(Ok(value))) if value["ok"] == true => {}
                    Ok(Ok(Ok(value))) => {
                        let code = value["error"].as_str().unwrap_or("browser_viewer_unavailable");
                        session.send_text(error_message(&id, code, input_error_text(code)), true);
                    }
                    _ => session.send_text(
                        error_message(&id, "browser_unavailable", "Browser unavailable."),
                        true,
                    ),
                }
            }
            () = session.input_ready.notified(), if inflight.len() < MAX_INFLIGHT_INPUT => {}
        }
    }
}

fn input_error_text(code: &str) -> &'static str {
    match code {
        "tab_busy" => "The agent is using this tab.",
        "input_owned" => "Another viewer is controlling this tab.",
        "input_busy" => "Browser input is busy.",
        "stale_geometry" => "Viewport changed. Retry after the next frame.",
        "input_order" => "Input arrived out of order.",
        "invalid_input" => "Unsupported browser input.",
        _ => "Action unavailable. The page or viewport may have changed.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_shared_tabs_caches_owners_strips_scopes_and_drops_unowned() {
        let mut lookups = HashMap::<String, usize>::new();
        let raw = json!([
            { "tab": "tab-1", "scopes": ["conversation:1", "thread:aaaaaaaaaaaa"], "working": true },
            { "tab": "tab-2", "scopes": ["conversation:1", "conversation:999"], "working": false },
            { "tab": "tab-3", "scopes": ["conversation:999"], "working": false },
        ]);
        let resolved = resolve_shared_tabs(raw, |scope| {
            *lookups.entry(scope.to_owned()).or_default() += 1;
            match scope {
                "conversation:1" => {
                    Some(json!({"kind": "conversation", "id": "1", "title": "Chat"}))
                }
                "thread:aaaaaaaaaaaa" => {
                    Some(json!({"kind": "thread", "id": "aaaaaaaaaaaa", "title": "Thread"}))
                }
                _ => None,
            }
        });
        assert_eq!(resolved.len(), 2);
        assert_eq!(resolved[0]["tab"], "tab-1");
        assert!(resolved[0].get("scopes").is_none());
        assert_eq!(resolved[0]["owners"].as_array().map(Vec::len), Some(2));
        assert_eq!(resolved[1]["tab"], "tab-2");
        assert!(resolved[1].get("scopes").is_none());
        assert_eq!(resolved[1]["owners"].as_array().map(Vec::len), Some(1));
        assert_eq!(lookups.get("conversation:1"), Some(&1));
        assert_eq!(lookups.get("conversation:999"), Some(&1));
    }

    #[test]
    fn resolve_shared_tabs_handles_non_array_input() {
        assert!(resolve_shared_tabs(Value::Null, |_| None).is_empty());
    }
}
