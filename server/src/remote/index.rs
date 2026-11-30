//! The controller's index: one task per paired computer keeps a local copy of
//! that computer's conversation and thread summaries current, so one window
//! reads every computer at local speed (plan 041, section 3).
//!
//! Two rules shape everything here. The index is **local**: its routes are in
//! `local_only_routes`, and its events never go down a tunnel. And it only
//! runs **while someone is looking**: a local `/desktop/events` socket whose
//! window is visible keeps the tasks and their long-polls alive, so a tunnel is
//! awake on purpose exactly as long as a window needs it.
use crate::{
    remote::{
        manager::REMOTE_EVENT,
        now_ms,
        proxy::{Proxy, Refused},
    },
    routines::types::RoutineTab,
    state::AppState,
    store::{
        connections::ThreadSearch,
        paired_devices,
        remote_index::{self, ConversationRow, Cursor, Device, RoutineRow, ThreadRow},
        Store,
    },
    util::json_error,
};
use anyhow::Result;
use axum::{
    body::Body,
    extract::{Query, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use http_body_util::BodyExt;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, value::RawValue, Value};
use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{broadcast, watch, Mutex},
    time::{sleep_until, Instant},
};
use tokio_util::sync::CancellationToken;

/// This computer's routes on the computer being indexed.
const SYNC: &str = "/desktop/sync/changes";
const CONVERSATIONS: &str = "/desktop/conversations";
const THREADS: &str = "/desktop/connections/threads";
const ROUTINES: &str = "/desktop/routines";
/// The protocol the change feed announces (plan 041, section 2).
const PROTOCOL: u8 = 1;

/// A request with no wait of its own: the anchor, and the list pages.
const REQUEST_WAIT: Duration = Duration::from_secs(15);
/// A long-poll: the feed answers at its own 25 seconds, so 40 is generous.
const FOLLOW_WAIT: Duration = Duration::from_secs(40);
const LONG_POLL_SECONDS: i64 = 25;
const CONVERSATION_PAGE: usize = 200;
const THREAD_PAGE: usize = 1000;
const ROUTINE_PAGE: usize = 200;
/// Answers are read into memory before they are parsed.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// One local index search, with no remote tunnel fan-out.
const SEARCH_LIMIT: i64 = 100;
const CONVERSATION_LIMIT: i64 = 50;
const THREAD_LIMIT: i64 = 20;
const ROUTINE_LIMIT: i64 = 50;
/// Older computers without a change feed need short, visible-window polling:
/// otherwise a new chat or read marker can remain stale for up to a minute.
const LIST_POLL: Duration = Duration::from_secs(5);
const LIST_RESYNC_MS: i64 = 15 * 60 * 1000;
/// Pairing changes are re-read after any `remote` event, and at least this
/// often, because a pairing can also end on the other computer.
const RESCAN: Duration = Duration::from_secs(30);
/// Every window hidden or closed: stop this long after, so a switch between
/// windows does not tear the tunnels down.
const STOP_AFTER: Duration = Duration::from_secs(60);
/// Offline backoff, held at the last step.
const BACKOFF: [Duration; 5] = [
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(40),
    Duration::from_secs(60),
];
/// A backstop on the number of pages in one list read. A cursor that fails to
/// advance is caught on its own, and memory is bounded by `MAX_FULL_SYNC_BYTES`,
/// so this only has to be larger than any real history.
const MAX_PAGES: usize = 500;
/// Bounds a full resync's memory: past it, only the newest rows are kept. It
/// counts everything a row holds, not just its summary.
const MAX_FULL_SYNC_BYTES: usize = 32 * 1024 * 1024;

/// Sentences the controller hands to the person as they are.
const UNREACHABLE: &str = "Couldn't reach that computer. Try again.";
const SLOW: &str = "That computer is taking too long to answer.";

/// The index, and everything one task needs from it.
pub struct RemoteIndex {
    inner: Arc<Inner>,
}

struct Inner {
    store: Arc<Store>,
    proxy: Arc<Proxy>,
    events: broadcast::Sender<Arc<str>>,
    /// How many local windows are visible. Drives whether tasks run at all.
    viewers: watch::Receiver<usize>,
    tasks: Mutex<HashMap<String, Task>>,
}

/// One running computer: a wake for `refresh`, and a stop for unpairing or for
/// the moment every window has been hidden for a minute.
struct Task {
    wake: watch::Sender<u64>,
    stop: CancellationToken,
}

impl RemoteIndex {
    pub fn new(
        store: Arc<Store>,
        proxy: Arc<Proxy>,
        events: broadcast::Sender<Arc<str>>,
        viewers: watch::Receiver<usize>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Inner {
                store,
                proxy,
                events,
                viewers,
                tasks: Mutex::new(HashMap::new()),
            }),
        })
    }

    /// Starts the supervisor with the server, as pairing is started, and stops
    /// every task when the server shuts down.
    pub fn start(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        let inner = self.inner.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = supervise(inner.clone()) => {}
                () = async {
                    let _ = shutdown.wait_for(|done| *done).await;
                } => stop_tasks(&inner).await,
            }
        });
    }

    /// Drops everything the index holds for a computer that is no longer
    /// paired, and stops its task.
    pub async fn forget(&self, device: &str) {
        if let Some(task) = self.inner.tasks.lock().await.remove(device) {
            task.stop.cancel();
        }
        let name = device.to_owned();
        if let Err(error) = self
            .inner
            .store
            .write(move |db| remote_index::forget(db, &name))
            .await
        {
            tracing::error!("Clearing the index of {device} failed: {error:#}");
        }
        self.inner.reset(device);
        self.inner.emit_devices();
    }

    /// Wakes one computer's task, or every task.
    pub async fn refresh(&self, device: Option<&str>) {
        let tasks = self.inner.tasks.lock().await;
        match device {
            Some(device) => {
                if let Some(task) = tasks.get(device) {
                    task.wake.send_modify(|count| *count += 1);
                }
            }
            None => {
                for task in tasks.values() {
                    task.wake.send_modify(|count| *count += 1);
                }
            }
        }
    }
}

/// One local window's contribution to `local_viewers`: whether it counts as
/// visible, withdrawn when its socket ends.
pub(crate) struct Viewer {
    viewers: watch::Sender<usize>,
    visible: bool,
}

impl Viewer {
    /// A new local socket counts as visible: the web says otherwise as soon as
    /// it knows, and a window that never speaks is a window that is open.
    pub(crate) fn new(viewers: watch::Sender<usize>) -> Self {
        adjust(&viewers, 1);
        Self {
            viewers,
            visible: true,
        }
    }

    pub(crate) fn set(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            adjust(&self.viewers, if visible { 1 } else { -1 });
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if self.visible {
            adjust(&self.viewers, -1);
        }
    }
}

fn adjust(viewers: &watch::Sender<usize>, by: isize) {
    viewers.send_modify(|count| *count = count.saturating_add_signed(by));
}

/// Runs the tasks while a window is looking, and once at startup so a
/// controller that has just been opened has an index to show.
async fn supervise(inner: Arc<Inner>) {
    let mut viewers = inner.viewers.clone();
    loop {
        run_while_watched(inner.clone(), &mut viewers).await;
        // Nothing to do until a window says it is visible again.
        if viewers.wait_for(|count| *count > 0).await.is_err() {
            return;
        }
    }
}

/// One stretch of work: until every window has been hidden for [`STOP_AFTER`].
/// The event subscription lives exactly this long, so events are built for
/// nobody only during the startup pass.
async fn run_while_watched(inner: Arc<Inner>, viewers: &mut watch::Receiver<usize>) {
    let mut events = inner.events.subscribe();
    let mut stop_at = (*viewers.borrow_and_update() == 0).then(|| Instant::now() + STOP_AFTER);
    let mut rescan_at = Instant::now();
    loop {
        let now = Instant::now();
        if now >= rescan_at {
            scan(&inner).await;
            rescan_at = Instant::now() + RESCAN;
        }
        if stop_at.is_some_and(|at| now >= at) {
            stop_tasks(&inner).await;
            return;
        }
        let next = stop_at.map_or(rescan_at, |at| at.min(rescan_at));
        tokio::select! {
            _ = sleep_until(next) => {}
            changed = viewers.changed() => {
                if changed.is_err() {
                    stop_tasks(&inner).await;
                    return;
                }
                stop_at = (*viewers.borrow_and_update() == 0).then(|| Instant::now() + STOP_AFTER);
            }
            event = events.recv() => {
                if event.ok().is_some_and(|event| event.as_ref() == REMOTE_EVENT.as_ref()) {
                    scan(&inner).await;
                    rescan_at = Instant::now() + RESCAN;
                }
            }
        }
    }
}

/// The computers to index: each pinned target that has an account device ID.
/// A target without one cannot be reached through the proxy at all.
async fn scan(inner: &Arc<Inner>) {
    let listing = match paired_devices::list(&inner.store).await {
        Ok(listing) => listing,
        Err(error) => {
            tracing::error!("Reading the paired computers failed: {error:#}");
            return;
        }
    };
    let pinned: Vec<String> = listing
        .targets
        .into_iter()
        .filter_map(|target| target.id)
        .collect();
    let mut tasks = inner.tasks.lock().await;
    // A target removed without unpairing keeps its rows until it is unpaired;
    // only its task ends here.
    tasks.retain(|device, task| {
        let keep = pinned.contains(device);
        if !keep {
            task.stop.cancel();
        }
        keep
    });
    for device in pinned {
        if tasks.contains_key(&device) {
            continue;
        }
        let (wake, receiver) = watch::channel(0u64);
        let stop = CancellationToken::new();
        tasks.insert(
            device.clone(),
            Task {
                wake,
                stop: stop.clone(),
            },
        );
        tokio::spawn(run(inner.clone(), device, receiver, stop));
    }
}

async fn stop_tasks(inner: &Inner) {
    for (_, task) in inner.tasks.lock().await.drain() {
        task.stop.cancel();
    }
}

/// One computer, for as long as it stays pinned: connect, keep up, and back off
/// when it cannot be reached.
async fn run(
    inner: Arc<Inner>,
    device: String,
    mut wake: watch::Receiver<u64>,
    stop: CancellationToken,
) {
    let mut backoff = 0;
    loop {
        if stop.is_cancelled() {
            return;
        }
        let connected = tokio::select! {
            biased;
            () = stop.cancelled() => return,
            result = connect(&inner, &device, &mut wake, &stop, &mut backoff) => result,
        };
        match connected {
            Ok(()) => backoff = 0,
            Err(offline) => {
                tracing::info!("Indexing {device} paused: {}", offline.detail);
                if stop.is_cancelled() {
                    return;
                }
                inner.offline(&device, offline.sentence, &stop).await;
                let wait = BACKOFF[backoff.min(BACKOFF.len() - 1)];
                backoff += 1;
                let waited = tokio::select! {
                    biased;
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(wait) => true,
                    changed = wake.changed() => changed.is_ok(),
                };
                if !waited {
                    return;
                }
            }
        }
    }
}

/// The anchor's answer: where this computer's feed stands, or that it has none.
enum Anchor {
    Feed { boot_id: String, latest: i64 },
    Missing,
}

/// What to do after following or polling stopped.
enum Next {
    /// Ask for the anchor again: a mode switch, a restart, or a refresh.
    Reanchor,
    /// The rows must be read in full before following again.
    Resync,
    Stop,
}

async fn connect(
    inner: &Arc<Inner>,
    device: &str,
    wake: &mut watch::Receiver<u64>,
    stop: &CancellationToken,
    backoff: &mut usize,
) -> Result<(), Offline> {
    let mut forced = false;
    loop {
        let anchor = inner.anchor(device).await?;
        let stored = inner.stored(device).await?;
        let resync = forced || needs_resync(stored.as_ref(), &anchor);
        forced = false;
        let cursor = if resync {
            inner.resync(device, &anchor).await?
        } else {
            stored.as_ref().and_then(|row| row.cursor)
        };
        let synced_at = if resync {
            Some(now_ms())
        } else {
            stored.as_ref().and_then(|row| row.synced_at)
        };
        inner.reachable(device).await;
        // Reached: the next time it goes away, waiting starts from the first step.
        *backoff = 0;
        let next = match &anchor {
            // The resync already read everything up to the anchor's `latest`,
            // so following starts there; a change re-read is harmless.
            Anchor::Feed { boot_id, latest } => {
                follow(inner, device, boot_id, cursor.unwrap_or(*latest), stop).await?
            }
            Anchor::Missing => poll(inner, device, synced_at, wake, stop).await?,
        };
        match next {
            Next::Stop => return Ok(()),
            Next::Reanchor => {}
            Next::Resync => forced = true,
        }
    }
}

fn needs_resync(stored: Option<&Device>, anchor: &Anchor) -> bool {
    let Some(row) = stored else {
        return true;
    };
    match anchor {
        Anchor::Feed { boot_id, .. } => {
            row.mode != remote_index::CHANGES
                || row.boot_id.as_deref() != Some(boot_id.as_str())
                || row.cursor.is_none()
        }
        Anchor::Missing => {
            // A computer that has just come back is read in full: that is what
            // removes rows it deleted while it was away.
            row.mode != remote_index::LIST
                || !row.online
                || row
                    .synced_at
                    .is_none_or(|at| now_ms() - at >= LIST_RESYNC_MS)
        }
    }
}

/// Follows the change feed for ever, one long-poll at a time.
async fn follow(
    inner: &Arc<Inner>,
    device: &str,
    boot_id: &str,
    mut cursor: i64,
    stop: &CancellationToken,
) -> Result<Next, Offline> {
    loop {
        let answer = tokio::select! {
            biased;
            () = stop.cancelled() => return Ok(Next::Stop),
            answer = inner.changes(device, cursor) => answer?,
        };
        match answer {
            Followed::Page(page) => {
                if page.boot_id != boot_id {
                    // The computer restarted: its cursor meant another boot.
                    return Ok(Next::Reanchor);
                }
                inner.apply(device, &page).await?;
                cursor = page.next_since;
            }
            Followed::Expired => return Ok(Next::Resync),
            Followed::Missing => return Ok(Next::Reanchor),
        }
    }
}

/// Reads a computer without the feed: its newest page every five seconds while
/// visible, everything every fifteen minutes, and checks for a feed on every pass.
async fn poll(
    inner: &Arc<Inner>,
    device: &str,
    synced_at: Option<i64>,
    wake: &mut watch::Receiver<u64>,
    stop: &CancellationToken,
) -> Result<Next, Offline> {
    let due = synced_at.map_or(0, |at| at + LIST_RESYNC_MS);
    let mut first = true;
    loop {
        // A computer updated since it was anchored now has a feed: follow it
        // from the next pass on rather than at the next full read. The anchor
        // is one small request.
        if !first && matches!(inner.anchor(device).await?, Anchor::Feed { .. }) {
            return Ok(Next::Reanchor);
        }
        first = false;
        let pages = inner.lists(device).await?;
        inner.apply_list(device, pages).await?;
        let until = Duration::from_millis((due - now_ms()).max(0) as u64);
        let slept = tokio::select! {
            biased;
            () = stop.cancelled() => return Ok(Next::Stop),
            () = tokio::time::sleep(LIST_POLL.min(until)) => true,
            changed = wake.changed() => {
                if changed.is_err() {
                    return Ok(Next::Stop);
                }
                false
            }
        };
        // The fifteen minutes are up: read the anchor again, which may now
        // find a feed, and resync from it.
        if slept && until <= LIST_POLL {
            return Ok(Next::Reanchor);
        }
    }
}

impl Inner {
    fn emit(&self, value: Value) {
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(Arc::from(value.to_string()));
        }
    }

    fn emit_devices(&self) {
        self.emit(json!({ "type": "remote.devices" }));
    }

    fn emit_entries(&self, kind: &str, device: &str, reset: bool, entries: Vec<Value>) {
        if !reset && entries.is_empty() {
            return;
        }
        let mut msg =
            json!({ "type": format!("remote.{kind}"), "device": device, "entries": entries });
        if reset {
            msg["reset"] = Value::Bool(true);
        }
        self.emit(msg);
    }

    /// Drops a computer's rows on the client side too.
    fn reset(&self, device: &str) {
        self.emit_entries("conversations", device, true, vec![]);
        self.emit_entries("threads", device, true, vec![]);
        self.emit_entries("routines", device, true, vec![]);
    }

    async fn anchor(&self, device: &str) -> Result<Anchor, Offline> {
        let answer = self.get(device, SYNC.to_owned(), REQUEST_WAIT).await?;
        match answer.status {
            StatusCode::OK => {
                let anchor: AnchorBody = parse(&answer.body)?;
                if anchor.protocol != PROTOCOL {
                    return Err(Offline::new(
                        UNREACHABLE,
                        format!("the feed speaks protocol {}", anchor.protocol),
                    ));
                }
                Ok(Anchor::Feed {
                    boot_id: anchor.boot_id,
                    latest: anchor.latest,
                })
            }
            // A computer from before the feed answers no anchor at all.
            StatusCode::NOT_FOUND => Ok(Anchor::Missing),
            status => Err(Offline::new(
                UNREACHABLE,
                format!("the anchor answered {status}"),
            )),
        }
    }

    async fn changes(&self, device: &str, since: i64) -> Result<Followed, Offline> {
        let path = format!("{SYNC}?since={since}&wait={LONG_POLL_SECONDS}");
        let answer = self.get(device, path, FOLLOW_WAIT).await?;
        match answer.status {
            StatusCode::OK => Ok(Followed::Page(parse(&answer.body)?)),
            StatusCode::GONE => Ok(Followed::Expired),
            StatusCode::NOT_FOUND => Ok(Followed::Missing),
            status => Err(Offline::new(
                UNREACHABLE,
                format!("the change feed answered {status}"),
            )),
        }
    }

    /// One request over the tunnel to `device`, with its body in memory.
    async fn get(&self, device: &str, path: String, wait: Duration) -> Result<Answer, Offline> {
        let request = axum::extract::Request::builder()
            .method(Method::GET)
            .uri(path.as_str())
            .body(Body::empty())
            .map_err(|error| Offline::new(UNREACHABLE, error))?;
        // Headers alone do not mean the remote answered. Share one deadline
        // across both the tunnel request and the complete body read.
        let deadline = Instant::now() + wait;
        let response = tokio::time::timeout_at(deadline, self.proxy.forward(device, path, request))
            .await
            .map_err(|_| Offline::new(SLOW, "the request did not answer in time"))?
            .map_err(|refused: Refused| Offline::new(refused.sentence(), refused))?;
        read_answer(response, deadline).await
    }

    async fn get_ok<T: DeserializeOwned>(
        &self,
        device: &str,
        path: String,
        what: &str,
    ) -> Result<T, Offline> {
        let answer = self.get(device, path, REQUEST_WAIT).await?;
        if answer.status != StatusCode::OK {
            return Err(Offline::new(
                UNREACHABLE,
                format!("the {what} list answered {}", answer.status),
            ));
        }
        parse(&answer.body)
    }

    async fn stored(&self, device: &str) -> Result<Option<Device>, Offline> {
        let name = device.to_owned();
        self.store
            .read(move |db| remote_index::device(db, &name))
            .await
            .map_err(failed)
    }

    /// A computer answered: nothing changes unless it had been unreachable.
    async fn reachable(&self, device: &str) {
        let name = device.to_owned();
        match self
            .store
            .write(move |db| remote_index::mark_online(db, &name))
            .await
        {
            Ok(true) => self.emit_devices(),
            Ok(false) => {}
            Err(error) => tracing::error!("Recording a reachable computer failed: {error:#}"),
        }
    }

    async fn offline(&self, device: &str, sentence: &'static str, stop: &CancellationToken) {
        let (name, stop) = (device.to_owned(), stop.clone());
        match self
            .store
            .write(move |db| {
                if stop.is_cancelled() {
                    return Ok(false);
                }
                remote_index::mark_offline(db, &name, sentence)
            })
            .await
        {
            Ok(true) => self.emit_devices(),
            Ok(false) => {}
            Err(error) => tracing::error!("Recording an unreachable computer failed: {error:#}"),
        }
    }

    /// Reads a computer's lists in full and replaces its rows with them. The
    /// answer is the cursor to follow from, when the computer has a feed.
    async fn resync(&self, device: &str, anchor: &Anchor) -> Result<Option<i64>, Offline> {
        let conversations = self.conversations(device).await?;
        let threads = self.threads(device).await?;
        let routines = self.routines(device).await?;
        let (mode, cursor, boot_id) = match anchor {
            Anchor::Feed { boot_id, latest } => {
                (remote_index::CHANGES, Some(*latest), Some(boot_id.clone()))
            }
            Anchor::Missing => (remote_index::LIST, None, None),
        };
        let (at, name) = (now_ms(), device.to_owned());
        self.store
            .write(move |db| {
                remote_index::replace(db, &name, &conversations, &threads, &routines)?;
                remote_index::save_device(db, &name, mode, cursor, boot_id.as_deref(), at)?;
                Ok(())
            })
            .await
            .map_err(failed)?;
        self.reset(device);
        self.emit_devices();
        tracing::info!("Indexed {device} in full");
        Ok(cursor)
    }

    async fn paginate<P, R, C, K>(
        &self,
        device: &str,
        kind: &str,
        plural: &str,
        build_path: impl Fn(Option<&C>) -> String,
        extract: impl Fn(P) -> Result<(Vec<R>, bool, Option<C>), Offline>,
        row_bytes: impl Fn(&R) -> usize,
        key_of: impl Fn(&R) -> K,
    ) -> Result<Vec<R>, Offline>
    where
        P: DeserializeOwned,
        C: PartialEq,
        K: Eq + Hash,
    {
        let mut rows = Vec::new();
        let mut cursor: Option<C> = None;
        let mut bytes = 0usize;
        let mut complete = false;
        'pages: for _ in 0..MAX_PAGES {
            let page: P = self
                .get_ok(device, build_path(cursor.as_ref()), kind)
                .await?;
            let (batch, raw_empty, next) = extract(page)?;
            if raw_empty {
                complete = true;
                break;
            }
            for row in batch {
                bytes = bytes.saturating_add(row_bytes(&row));
                if bytes > MAX_FULL_SYNC_BYTES {
                    break 'pages;
                }
                rows.push(row);
            }
            match next {
                Some(next_cursor) if cursor.as_ref() == Some(&next_cursor) => {
                    return Err(Offline::new(
                        UNREACHABLE,
                        format!("the {kind} cursor did not advance"),
                    ));
                }
                Some(next_cursor) => cursor = Some(next_cursor),
                None => {
                    complete = true;
                    break;
                }
            }
        }
        // Past the bound, the newest rows are kept and the older ones are not indexed:
        // they would sit below every shown row anyway, and failing instead would mark a
        // reachable computer offline and read it all again at every retry.
        if !complete {
            tracing::warn!(
                "Indexed only the newest {} {plural} of {device}: its history is past the bound",
                rows.len()
            );
        }
        // A page boundary can name a row twice; the last reading wins.
        dedupe_last_wins(&mut rows, key_of);
        Ok(rows)
    }

    /// Every conversation of one computer, newest first, page by page.
    async fn conversations(&self, device: &str) -> Result<Vec<ConversationRow>, Offline> {
        self.paginate::<ConversationsPage, _, String, _>(
            device,
            "conversation",
            "conversations",
            |after| match after {
                Some(c) => format!(
                    "{CONVERSATIONS}?limit={CONVERSATION_PAGE}&after={}",
                    encode(c)
                ),
                None => format!("{CONVERSATIONS}?limit={CONVERSATION_PAGE}"),
            },
            |page| {
                let raw_empty = page.conversations.is_empty();
                let batch = page
                    .conversations
                    .iter()
                    .filter_map(|summary| conversation_row(device, summary))
                    .collect();
                Ok((batch, raw_empty, page.next_cursor))
            },
            |row| row.title.len() + row.preview.as_ref().map_or(0, String::len) + row.summary.len(),
            |row| row.id,
        )
        .await
    }

    /// Every thread of one computer, most recent activity first.
    async fn threads(&self, device: &str) -> Result<Vec<ThreadRow>, Offline> {
        self.paginate::<ThreadsPage, _, (String, String), _>(
            device,
            "thread",
            "threads",
            |before| match before {
                Some((at, id)) => format!(
                    "{THREADS}?limit={THREAD_PAGE}&beforeLastActivityAt={}&beforeId={}",
                    encode(at),
                    encode(id)
                ),
                None => format!("{THREADS}?limit={THREAD_PAGE}"),
            },
            |page| {
                let raw_empty = page.threads.is_empty();
                let short = page.threads.len() < THREAD_PAGE;
                let last = page.threads.last().and_then(|s| thread_cursor(s));
                let at = now_ms();
                let batch = page
                    .threads
                    .iter()
                    .filter_map(|summary| thread_row(device, summary, None, at))
                    .collect();
                let next =
                    if short || raw_empty {
                        None
                    } else {
                        Some(last.ok_or_else(|| {
                            Offline::new(UNREACHABLE, "the thread cursor is missing")
                        })?)
                    };
                Ok((batch, raw_empty, next))
            },
            |row| row.title.len() + row.client.len() + row.summary.len(),
            |row| row.id.clone(),
        )
        .await
    }

    /// Every routine of one computer (both active/paused and archived tabs).
    async fn routines(&self, device: &str) -> Result<Vec<RoutineRow>, Offline> {
        let mut rows: Vec<RoutineRow> = Vec::new();
        let mut bytes = 0usize;
        for tab in ["active", "archived"] {
            let mut offset: usize = 0;
            for _ in 0..MAX_PAGES {
                let path = format!("{ROUTINES}?tab={tab}&limit={ROUTINE_PAGE}&offset={offset}");
                let answer = self.get(device, path, REQUEST_WAIT).await?;
                // A computer on a Squire from before routines has no routine
                // list, and so no routines. Reading it as unreachable stopped
                // its chats and threads from being indexed and marked it
                // offline, which the web then believed without asking it.
                if answer.status == StatusCode::NOT_FOUND {
                    return Ok(Vec::new());
                }
                if answer.status != StatusCode::OK {
                    return Err(Offline::new(
                        UNREACHABLE,
                        format!("the routine list answered {}", answer.status),
                    ));
                }
                let page: RoutinesPage = parse(&answer.body)?;
                if page.routines.is_empty() {
                    break;
                }
                for summary in &page.routines {
                    if let Some(row) = routine_row(device, summary) {
                        bytes = bytes.saturating_add(row.name.len() + row.summary.len());
                        if bytes > MAX_FULL_SYNC_BYTES {
                            dedupe_last_wins(&mut rows, |r| r.id);
                            return Ok(rows);
                        }
                        rows.push(row);
                    }
                }
                match page.next_offset {
                    Some(next) if next > offset => offset = next,
                    _ => break,
                }
            }
        }
        dedupe_last_wins(&mut rows, |r| r.id);
        Ok(rows)
    }

    /// The newest page of each list: what a computer without the feed is asked
    /// for on every pass.
    async fn lists(&self, device: &str) -> Result<NewestPages, Offline> {
        let conv_page: ConversationsPage = self
            .get_ok(
                device,
                format!("{CONVERSATIONS}?limit={CONVERSATION_PAGE}"),
                "conversation",
            )
            .await?;
        let conversations: Vec<ConversationRow> = conv_page
            .conversations
            .iter()
            .filter_map(|summary| conversation_row(device, summary))
            .collect();
        let conversations_floor = conv_page.next_cursor.is_some().then(|| {
            conversations
                .iter()
                .filter(|row| row.pinned_at == 0)
                .map(|row| row.updated_at)
                .min()
                .unwrap_or(i64::MAX)
        });
        let thread_page: ThreadsPage = self
            .get_ok(device, format!("{THREADS}?limit={THREAD_PAGE}"), "thread")
            .await?;
        let full = thread_page.threads.len() >= THREAD_PAGE;
        let at = now_ms();
        let threads: Vec<ThreadRow> = thread_page
            .threads
            .iter()
            .filter_map(|summary| thread_row(device, summary, None, at))
            .collect();
        let threads_floor = full.then(|| {
            threads
                .iter()
                .map(|row| row.last_activity_at)
                .min()
                .unwrap_or(i64::MAX)
        });
        let routines = self.routines(device).await?;
        Ok(NewestPages {
            conversations,
            conversations_floor,
            threads,
            threads_floor,
            routines,
        })
    }

    /// Applies one page of the feed: what it carries replaces the stored rows,
    /// and what it no longer lists is dropped. One write transaction covers the
    /// rows, the cursor and the online flag.
    async fn apply(&self, device: &str, page: &FeedPage) -> Result<(), Offline> {
        let mut ops: Vec<Op> = Vec::new();
        let mut conversation_entries: Vec<Value> = Vec::new();
        let mut thread_entries: Vec<Value> = Vec::new();
        let mut routine_entries: Vec<Value> = Vec::new();
        let at = now_ms();
        for change in &page.changes {
            match change.kind.as_str() {
                "conversation" => {
                    let row = (!change.deleted)
                        .then(|| page.conversations.get(&change.id).map(Box::as_ref))
                        .flatten()
                        .and_then(|summary| conversation_row(device, summary));
                    match (row, change.id.parse::<i64>()) {
                        (Some(row), _) => {
                            conversation_entries.push(conversation_event(&row));
                            ops.push(Op::UpsertConversation(row));
                        }
                        (None, Ok(id)) => {
                            conversation_entries.push(conversation_gone(&change.id, change.rev));
                            ops.push(Op::ForgetConversation(id));
                        }
                        (None, Err(_)) => continue,
                    }
                }
                "thread" => {
                    let row = (!change.deleted)
                        .then(|| page.threads.get(&change.id).map(Box::as_ref))
                        .flatten()
                        .and_then(|summary| thread_row(device, summary, Some(change.rev), at));
                    match row {
                        Some(row) => {
                            thread_entries.push(thread_event(&row));
                            ops.push(Op::UpsertThread(row));
                        }
                        None => {
                            thread_entries.push(thread_gone(&change.id, change.rev));
                            ops.push(Op::ForgetThread(change.id.clone()));
                        }
                    }
                }
                "routine" => {
                    let row = (!change.deleted)
                        .then(|| page.routines.get(&change.id).map(Box::as_ref))
                        .flatten()
                        .and_then(|summary| routine_row(device, summary));
                    match (row, change.id.parse::<i64>()) {
                        (Some(row), _) => {
                            routine_entries.push(routine_event(&row));
                            ops.push(Op::UpsertRoutine(row));
                        }
                        (None, Ok(id)) => {
                            routine_entries.push(routine_gone(&change.id, change.rev));
                            ops.push(Op::ForgetRoutine(id));
                        }
                        (None, Err(_)) => continue,
                    }
                }
                _ => {}
            }
        }
        let (name, cursor) = (device.to_owned(), page.next_since);
        self.store
            .write(move |db| {
                for op in ops {
                    match op {
                        Op::UpsertConversation(row) => {
                            remote_index::upsert_conversations(db, &[row])?
                        }
                        Op::ForgetConversation(id) => {
                            remote_index::delete_conversation(db, &name, id)?
                        }
                        Op::UpsertThread(row) => remote_index::upsert_threads(db, &[row])?,
                        Op::ForgetThread(id) => remote_index::delete_thread(db, &name, &id)?,
                        Op::UpsertRoutine(row) => remote_index::upsert_routines(db, &[row])?,
                        Op::ForgetRoutine(id) => remote_index::delete_routine(db, &name, id)?,
                    }
                }
                remote_index::advance(db, &name, cursor, at)?;
                Ok(())
            })
            .await
            .map_err(failed)?;
        self.emit_entries("conversations", device, false, conversation_entries);
        self.emit_entries("threads", device, false, thread_entries);
        self.emit_entries("routines", device, false, routine_entries);
        Ok(())
    }

    /// Upserts the rows of a computer's newest page whose revision moved, adds
    /// the ones the index does not hold yet, and drops the ones the page
    /// proves are gone: a row newer than the page's oldest that the page does
    /// not list, or any row the page does not list when it is the whole list.
    async fn apply_list(&self, device: &str, pages: NewestPages) -> Result<(), Offline> {
        let NewestPages {
            conversations,
            conversations_floor,
            threads,
            threads_floor,
            routines,
        } = pages;
        let conv_ids: Vec<i64> = conversations.iter().map(|row| row.id).collect();
        let thread_ids: Vec<String> = threads.iter().map(|row| row.id.clone()).collect();
        let routine_ids: Vec<i64> = routines.iter().map(|row| row.id).collect();
        let name = device.to_owned();
        let (
            known_convs,
            known_threads,
            known_routines,
            covered_convs,
            covered_threads,
            covered_routines,
        ) = self
            .store
            .read(move |db| {
                Ok((
                    remote_index::conversation_revs(db, &name, &conv_ids)?,
                    remote_index::thread_revs(db, &name, &thread_ids)?,
                    remote_index::routine_revs(db, &name, &routine_ids)?,
                    remote_index::conversations_since(db, &name, conversations_floor)?,
                    remote_index::threads_since(db, &name, threads_floor)?,
                    remote_index::routines_for_device(db, &name)?,
                ))
            })
            .await
            .map_err(failed)?;
        let (changed_convs, gone_convs, conv_entries) = diff_page(
            conversations,
            &known_convs,
            covered_convs,
            |r| r.id,
            |r| r.rev,
            conversation_event,
            |id, rev| conversation_gone(&id.to_string(), rev),
        );
        let (changed_threads, gone_threads, thread_entries) = diff_page(
            threads,
            &known_threads,
            covered_threads,
            |r| r.id.clone(),
            |r| r.rev,
            thread_event,
            |id, rev| thread_gone(id, rev),
        );
        let (changed_routines, gone_routines, routine_entries) = diff_page(
            routines,
            &known_routines,
            covered_routines,
            |r| r.id,
            |r| r.rev,
            routine_event,
            |id, rev| routine_gone(&id.to_string(), rev),
        );
        if conv_entries.is_empty() && thread_entries.is_empty() && routine_entries.is_empty() {
            return Ok(());
        }
        let name = device.to_owned();
        self.store
            .write(move |db| {
                remote_index::upsert_conversations(db, &changed_convs)?;
                remote_index::upsert_threads(db, &changed_threads)?;
                remote_index::upsert_routines(db, &changed_routines)?;
                for id in &gone_convs {
                    remote_index::delete_conversation(db, &name, *id)?;
                }
                for id in &gone_threads {
                    remote_index::delete_thread(db, &name, id)?;
                }
                for id in &gone_routines {
                    remote_index::delete_routine(db, &name, *id)?;
                }
                Ok(())
            })
            .await
            .map_err(failed)?;
        self.emit_entries("conversations", device, false, conv_entries);
        self.emit_entries("threads", device, false, thread_entries);
        self.emit_entries("routines", device, false, routine_entries);
        Ok(())
    }
}

fn diff_page<R, K: Eq + Hash>(
    rows: Vec<R>,
    known: &HashMap<K, i64>,
    covered: HashMap<K, i64>,
    id_of: impl Fn(&R) -> K,
    rev_of: impl Fn(&R) -> i64,
    on_changed: impl Fn(&R) -> Value,
    on_gone: impl Fn(&K, i64) -> Value,
) -> (Vec<R>, Vec<K>, Vec<Value>) {
    let listed: HashSet<K> = rows.iter().map(&id_of).collect();
    let gone: Vec<(K, i64)> = covered
        .into_iter()
        .filter(|(id, _)| !listed.contains(id))
        .collect();
    let changed: Vec<R> = rows
        .into_iter()
        .filter(|row| known.get(&id_of(row)) != Some(&rev_of(row)))
        .collect();
    let mut entries: Vec<Value> = changed.iter().map(on_changed).collect();
    entries.extend(gone.iter().map(|(id, rev)| on_gone(id, *rev)));
    let gone_ids = gone.into_iter().map(|(id, _)| id).collect();
    (changed, gone_ids, entries)
}

/// The newest page of each list of a computer without the feed. A floor is
/// the oldest time its page reaches back to; none means the page is the whole
/// list.
struct NewestPages {
    conversations: Vec<ConversationRow>,
    conversations_floor: Option<i64>,
    threads: Vec<ThreadRow>,
    threads_floor: Option<i64>,
    routines: Vec<RoutineRow>,
}

/// One row change, applied in the order the feed reported it.
enum Op {
    UpsertConversation(ConversationRow),
    ForgetConversation(i64),
    UpsertThread(ThreadRow),
    ForgetThread(String),
    UpsertRoutine(RoutineRow),
    ForgetRoutine(i64),
}

/// What one request to the feed answered.
enum Followed {
    Page(FeedPage),
    /// The cursor's rows are gone; read everything instead.
    Expired,
    /// The computer no longer serves a feed.
    Missing,
}

struct Answer {
    status: StatusCode,
    body: bytes::Bytes,
}

/// The remote has sent headers, but may stall before finishing its body.
/// The original request deadline still applies while collecting its answer.
async fn read_answer(response: Response, deadline: Instant) -> Result<Answer, Offline> {
    let status = response.status();
    let (_, body) = response.into_parts();
    let body = tokio::time::timeout_at(
        deadline,
        http_body_util::Limited::new(body, MAX_BODY).collect(),
    )
    .await
    .map_err(|_| Offline::new(SLOW, "the request did not answer in time"))?
    .map_err(|error| Offline::new(UNREACHABLE, format!("unreadable answer: {error}")))?;
    Ok(Answer {
        status,
        body: body.to_bytes(),
    })
}

/// Why a computer could not be reached: the person's sentence, and the log's
/// reason.
struct Offline {
    sentence: &'static str,
    detail: String,
}

impl Offline {
    fn new(sentence: &'static str, detail: impl std::fmt::Display) -> Self {
        Self {
            sentence,
            detail: detail.to_string(),
        }
    }
}

fn failed(error: anyhow::Error) -> Offline {
    Offline::new(UNREACHABLE, format!("{error:#}"))
}

fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Offline> {
    serde_json::from_slice(body)
        .map_err(|error| Offline::new(UNREACHABLE, format!("unreadable answer: {error}")))
}

/// The answer to a request without `since`: where the feed is now.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnchorBody {
    protocol: u8,
    boot_id: String,
    latest: i64,
}

/// One change of a feed page.
#[derive(Deserialize)]
struct Change {
    kind: String,
    id: String,
    rev: i64,
    #[serde(default)]
    deleted: bool,
}

/// A page of changes with the summaries it names, each kept as it arrived.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedPage {
    boot_id: String,
    next_since: i64,
    #[serde(default)]
    changes: Vec<Change>,
    #[serde(default)]
    conversations: HashMap<String, Box<RawValue>>,
    #[serde(default)]
    threads: HashMap<String, Box<RawValue>>,
    #[serde(default)]
    routines: HashMap<String, Box<RawValue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConversationsPage {
    #[serde(default)]
    conversations: Vec<Box<RawValue>>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
struct ThreadsPage {
    #[serde(default)]
    threads: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RoutinesPage {
    #[serde(default)]
    routines: Vec<Box<RawValue>>,
    next_offset: Option<usize>,
}

/// A conversation summary as the index stores it: the fields it is ordered and
/// searched by, and the computer's own JSON.
fn conversation_row(device: &str, summary: &RawValue) -> Option<ConversationRow> {
    let value: Value = serde_json::from_str(summary.get()).ok()?;
    let id = value.get("id").and_then(Value::as_str)?.parse().ok()?;
    Some(ConversationRow {
        device: device.to_owned(),
        id,
        rev: value.get("rev").and_then(Value::as_i64)?,
        pinned_at: value
            .get("pinnedAt")
            .and_then(Value::as_str)
            .and_then(millis)
            .unwrap_or(0),
        updated_at: millis(value.get("updatedAt").and_then(Value::as_str)?)?,
        title: text(value.get("title")),
        preview: value
            .get("preview")
            .and_then(Value::as_str)
            .map(str::to_owned),
        summary: summary.get().to_owned(),
    })
}

/// A thread summary as the index stores it. `rev` is the change's revision
/// where the feed gives one; a computer without a feed reports no revision at
/// all, so its own `lastActivityAt` stands in for one: it moves with every
/// activity the thread has.
fn thread_row(
    device: &str,
    summary: &RawValue,
    rev: Option<i64>,
    fetched_at: i64,
) -> Option<ThreadRow> {
    let value: Value = serde_json::from_str(summary.get()).ok()?;
    let id = value.get("id").and_then(Value::as_str)?.to_owned();
    let last_activity_at = millis(value.get("lastActivityAt").and_then(Value::as_str)?)?;
    Some(ThreadRow {
        device: device.to_owned(),
        id,
        rev: rev.unwrap_or(last_activity_at),
        last_activity_at,
        title: text(value.get("title")),
        client: text(value.get("client")),
        working_until: value
            .get("workingRemainingMs")
            .and_then(Value::as_i64)
            .map(|remaining| fetched_at + remaining),
        summary: summary.get().to_owned(),
    })
}

/// A routine summary as the index stores it.
fn routine_row(device: &str, summary: &RawValue) -> Option<RoutineRow> {
    let value: Value = serde_json::from_str(summary.get()).ok()?;
    let id = value.get("id").and_then(Value::as_str)?.parse().ok()?;
    let state = value.get("state").and_then(Value::as_str)?;
    if !matches!(state, "active" | "paused" | "archived") {
        return None;
    }
    Some(RoutineRow {
        device: device.to_owned(),
        id,
        rev: value.get("rev").and_then(Value::as_i64)?,
        state: state.to_owned(),
        name: text(value.get("name")),
        summary: summary.get().to_owned(),
        next_fire_at: value
            .get("nextFireAt")
            .and_then(Value::as_str)
            .and_then(millis),
        updated_at: millis(value.get("updatedAt").and_then(Value::as_str)?)?,
    })
}

/// The page cursor of a thread list: the last row's activity time and row id,
/// which is what the endpoint pages by.
fn thread_cursor(summary: &RawValue) -> Option<(String, String)> {
    let value: Value = serde_json::from_str(summary.get()).ok()?;
    let at = value.get("lastActivityAt").and_then(Value::as_str)?;
    let id = value.get("cursorId").and_then(Value::as_str)?;
    Some((at.to_owned(), id.to_owned()))
}

fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn millis(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_millis())
}

fn dedupe_last_wins<T, K: Eq + Hash>(rows: &mut Vec<T>, key: impl Fn(&T) -> K) {
    let mut seen = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        seen.insert(key(row), index);
    }
    let mut kept = Vec::with_capacity(rows.len());
    for (index, row) in rows.drain(..).enumerate() {
        if seen.get(&key(&row)) == Some(&index) {
            kept.push(row);
        }
    }
    *rows = kept;
}

/// One row of an API answer about conversations.
fn conversation_row_entry(row: &ConversationRow) -> Value {
    json!({
        "device": row.device,
        "revision": row.rev,
        "conversation": summary(&row.summary),
    })
}

/// One row of an API answer about threads.
fn thread_row_entry(row: &ThreadRow) -> Value {
    json!({
        "device": row.device,
        "revision": row.rev,
        "thread": summary(&row.summary),
        "workingUntil": row.working_until,
    })
}

/// One row of an API answer about routines.
fn routine_row_entry(row: &RoutineRow) -> Value {
    json!({
        "device": row.device,
        "revision": row.rev,
        "routine": summary(&row.summary),
    })
}

/// One entry of a `remote.conversations` event: the event names the computer,
/// so its entries name only the conversation.
fn conversation_event(row: &ConversationRow) -> Value {
    json!({
        "id": row.id.to_string(),
        "revision": row.rev,
        "conversation": summary(&row.summary),
    })
}

fn conversation_gone(id: &str, revision: i64) -> Value {
    json!({ "id": id, "revision": revision, "conversation": Value::Null })
}

/// One entry of a `remote.threads` event.
fn thread_event(row: &ThreadRow) -> Value {
    json!({
        "id": row.id,
        "revision": row.rev,
        "thread": summary(&row.summary),
        "workingUntil": row.working_until,
    })
}

fn thread_gone(id: &str, revision: i64) -> Value {
    json!({
        "id": id,
        "revision": revision,
        "thread": Value::Null,
        "workingUntil": Value::Null,
    })
}

/// One entry of a `remote.routines` event.
fn routine_event(row: &RoutineRow) -> Value {
    json!({
        "id": row.id.to_string(),
        "revision": row.rev,
        "routine": summary(&row.summary),
    })
}

fn routine_gone(id: &str, revision: i64) -> Value {
    json!({ "id": id, "revision": revision, "routine": Value::Null })
}

/// The stored summary, back into JSON for an event.
fn summary(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

/// A query value, percent-encoded.
fn encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn pattern(query: &str) -> Option<String> {
    ThreadSearch::new(query).map(|search| search.pattern().to_owned())
}

#[derive(Deserialize)]
pub(crate) struct IndexQuery {
    limit: Option<usize>,
    /// The previous page's `nextCursor`.
    after: Option<String>,
    /// A search instead of a page.
    q: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ThreadQuery {
    limit: Option<usize>,
    #[serde(default)]
    q: String,
}

#[derive(Deserialize)]
pub(crate) struct RoutineQuery {
    #[serde(default = "default_routine_tab")]
    tab: RoutineTab,
    limit: Option<usize>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    q: String,
}

fn default_routine_tab() -> RoutineTab {
    RoutineTab::Active
}

#[derive(Deserialize)]
pub(crate) struct RefreshBody {
    device: Option<String>,
}

fn respond_json(result: Result<Value>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(error) => {
            tracing::error!("The remote index failed: {error:#}");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The index could not be read.",
            )
        }
    }
}

/// The computers this one indexes, whether each is reachable, and how its
/// index is kept current.
pub(crate) async fn devices(State(state): State<AppState>) -> Response {
    respond_json(device_list(&state).await.map(|d| json!({ "devices": d })))
}

async fn device_list(state: &AppState) -> Result<Vec<Value>> {
    let index = &state.remote_index.inner;
    let listing = paired_devices::list(&index.store).await?;
    let cached: HashMap<String, Device> = index
        .store
        .read(remote_index::devices)
        .await?
        .into_iter()
        .map(|device| (device.device_id.clone(), device))
        .collect();
    Ok(listing
        .targets
        .into_iter()
        .filter_map(|target| {
            let id = target.id?;
            let row = cached.get(&id);
            Some(json!({
                "id": id,
                "name": target.name,
                "kind": target.kind,
                "online": row.is_some_and(|row| row.online),
                "mode": row.map(|row| row.mode.clone()),
                "syncedAt": row.and_then(|row| row.synced_at),
                "error": row.and_then(|row| row.error.clone()),
            }))
        })
        .collect())
}

/// One page of every computer's conversations, or a search across them.
pub(crate) async fn conversations(
    State(state): State<AppState>,
    Query(query): Query<IndexQuery>,
) -> Response {
    let index = &state.remote_index;
    let search = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|query| !query.is_empty());
    let answer = match search {
        Some(query) => index.search(query).await,
        None => {
            let after = match query.after.as_deref().filter(|text| !text.is_empty()) {
                Some(text) => match decode_cursor(text) {
                    Some(cursor) => Some(cursor),
                    None => return json_error(StatusCode::BAD_REQUEST, "Invalid index cursor"),
                },
                None => None,
            };
            let limit = query
                .limit
                .unwrap_or(CONVERSATION_LIMIT as usize)
                .clamp(1, 200);
            index.page(limit as i64, after).await
        }
    };
    respond_json(answer)
}

/// Every computer's threads, most recent activity first.
pub(crate) async fn threads(
    State(state): State<AppState>,
    Query(query): Query<ThreadQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(THREAD_LIMIT as usize).clamp(1, 1000);
    let search = pattern(&query.q);
    respond_json(
        state
            .remote_index
            .thread_page(limit as i64, search.as_deref())
            .await,
    )
}

/// Every computer's routines for one tab, newest updated first.
pub(crate) async fn routines(
    State(state): State<AppState>,
    Query(query): Query<RoutineQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(ROUTINE_LIMIT as usize).clamp(1, 200);
    let search = pattern(&query.q);
    respond_json(
        state
            .remote_index
            .routine_page(
                query.tab,
                search.as_deref(),
                limit as i64,
                query.offset as i64,
            )
            .await,
    )
}

/// Asks for a computer's index to be brought up to date now.
pub(crate) async fn refresh(
    State(state): State<AppState>,
    body: Option<Json<RefreshBody>>,
) -> Response {
    let device = body.and_then(|Json(body)| body.device);
    state.remote_index.refresh(device.as_deref()).await;
    Json(json!({})).into_response()
}

impl RemoteIndex {
    /// One page of the conversation index, in its own order.
    async fn page(&self, limit: i64, after: Option<Cursor>) -> Result<Value> {
        let mut rows = self
            .inner
            .store
            .read(move |db| remote_index::recent_conversations(db, after.as_ref(), limit + 1))
            .await?;
        let more = rows.len() as i64 > limit;
        rows.truncate(limit as usize);
        let next = more
            .then(|| rows.last().map(Cursor::after))
            .flatten()
            .map(|cursor| encode_cursor(&cursor));
        Ok(json!({
            "conversations": rows.iter().map(conversation_row_entry).collect::<Vec<_>>(),
            "nextCursor": next,
        }))
    }

    /// Search the synchronized local index, not every remote computer.
    /// This is immediate even when a paired device is asleep or unreachable. It matches
    /// titles and previews only, and rows carry no highlight markers; the chat search row
    /// falls back to the plain title when `titleHighlight` is absent.
    async fn search(&self, query: &str) -> Result<Value> {
        let Some(pattern) = pattern(query) else {
            return Ok(json!({"conversations": [], "nextCursor": Value::Null}));
        };
        let rows = self
            .inner
            .store
            .read(move |db| remote_index::search_conversations(db, &pattern, SEARCH_LIMIT))
            .await?;
        Ok(json!({
            "conversations": rows.iter().map(conversation_row_entry).collect::<Vec<_>>(),
            "nextCursor": Value::Null,
        }))
    }

    /// Every computer's threads, and how many match.
    async fn thread_page(&self, limit: i64, pattern: Option<&str>) -> Result<Value> {
        let pattern = pattern.map(str::to_owned);
        let (rows, total) = self
            .inner
            .store
            .read(move |db| remote_index::recent_threads(db, pattern.as_deref(), limit))
            .await?;
        Ok(json!({
            "threads": rows.iter().map(thread_row_entry).collect::<Vec<_>>(),
            "total": total,
        }))
    }

    /// Every computer's routines for one tab, and how many match.
    async fn routine_page(
        &self,
        tab: RoutineTab,
        pattern: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Value> {
        let pattern = pattern.map(str::to_owned);
        let (rows, total) = self
            .inner
            .store
            .read(move |db| remote_index::list_routines(db, tab, pattern.as_deref(), limit, offset))
            .await?;
        let fetched = offset + rows.len() as i64;
        let next_offset = (fetched < total).then_some(fetched);
        Ok(json!({
            "routines": rows.iter().map(routine_row_entry).collect::<Vec<_>>(),
            "total": total,
            "nextOffset": next_offset,
        }))
    }
}

/// The page cursor: `"<pinnedAtMs>.<updatedAtMs>.<device>.<id>"`, base64url,
/// compared as the same tuple the index is ordered by.
fn encode_cursor(cursor: &Cursor) -> String {
    URL_SAFE_NO_PAD.encode(format!(
        "{}.{}.{}.{}",
        cursor.pinned_at, cursor.updated_at, cursor.device, cursor.id
    ))
}

fn decode_cursor(text: &str) -> Option<Cursor> {
    let decoded = String::from_utf8(URL_SAFE_NO_PAD.decode(text).ok()?).ok()?;
    let mut parts = decoded.split('.');
    let pinned_at = parts.next()?.parse().ok()?;
    let updated_at = parts.next()?.parse().ok()?;
    let device = parts.next().filter(|device| !device.is_empty())?.to_owned();
    let id = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some(Cursor {
        pinned_at,
        updated_at,
        device,
        id,
    })
}
