use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use icebow_link::{Code, DialCancel, DialError, Doors, Given, Invitation, Line, PortProbe};
use icebow_proto::{
    Answer, Call, CanvasScope, CompactMode, CompactionStatus, ContextUsage, Event, Feature, Frame, Hello, HostId, Item,
    ProjectId, Reader, Seq, SessionId, Shell, TerminalId, agree, try_encode_wire,
};

use crate::{
    link::{By, CanvasRef, CompactionRef, Link, PluginCardRef, Printed, RoleRef, Said, SpawnedRef, Step, Update},
    outbox::Outbox,
    pair,
    sessions::{Heard, Sessions},
};

fn compaction_label(
    status: CompactionStatus,
    before_tokens: Option<u64>,
    after_tokens: Option<u64>,
    error: Option<&str>,
) -> String {
    match status {
        CompactionStatus::InProgress => "Compacting context\u{2026}".to_owned(),
        CompactionStatus::Completed => match (before_tokens, after_tokens) {
            (Some(before), Some(after)) => format!(
                "Compacted \u{00b7} {} \u{2192} {}",
                ContextUsage::format_tokens(before),
                ContextUsage::format_tokens(after),
            ),
            (None, Some(after)) => format!("Compacted \u{00b7} {} tokens", ContextUsage::format_tokens(after)),
            _ => "Compacted".to_owned(),
        },
        CompactionStatus::Failed => match error.map(str::trim).filter(|e| !e.is_empty()) {
            Some(why) => format!("Compaction failed: {why}"),
            None => "Compaction failed".to_owned(),
        },
        CompactionStatus::Cancelled => "Compaction cancelled".to_owned(),
        CompactionStatus::Unknown => "Compacted".to_owned(),
    }
}

const RETRY: Duration = Duration::from_millis(1000);
const RETRY_MAX_FOREGROUND: Duration = Duration::from_secs(30);
const RETRY_BACKGROUND: Duration = Duration::from_secs(10);
const RETRY_MAX_BACKGROUND: Duration = Duration::from_secs(120);
const ANSWERS: Duration = Duration::from_secs(6);
const HELLO_TIMEOUT: Duration = Duration::from_secs(15);
const LOCAL_HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const SUBSCRIBE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const LOCAL_SUBSCRIBE_IDLE_TIMEOUT: Duration = Duration::from_secs(12);
const KEEPALIVE_IDLE: Duration = Duration::from_secs(45);
const KEEPALIVE_IDLE_BACKGROUND: Duration = Duration::from_secs(180);
const LOCAL_KEEPALIVE_IDLE: Duration = Duration::from_secs(300);
const KEEPALIVE_RESPONSE: Duration = Duration::from_secs(10);
const SLEEP_JUMP_THRESHOLD: Duration = Duration::from_secs(5);
const WATCHDOG_POLL: Duration = Duration::from_millis(100);
const MAX_WATCHED: usize = 96;

fn retry_backoff(consecutive_failures: u32, background: bool) -> Duration {
    let (base, cap) = if background { (RETRY_BACKGROUND, RETRY_MAX_BACKGROUND) } else { (RETRY, RETRY_MAX_FOREGROUND) };
    let shift = consecutive_failures.saturating_sub(1).min(6);
    base.saturating_mul(1u32 << shift).min(cap)
}

fn wall_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

#[derive(Clone, Copy)]
struct WatchdogConfig {
    hello_timeout: Duration,
    subscribe_idle_timeout: Duration,
    keepalive_idle: Duration,
    keepalive_response: Duration,
    poll_interval: Duration,
    wall_now_ms: fn() -> u64,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            hello_timeout: HELLO_TIMEOUT,
            subscribe_idle_timeout: SUBSCRIBE_IDLE_TIMEOUT,
            keepalive_idle: KEEPALIVE_IDLE,
            keepalive_response: KEEPALIVE_RESPONSE,
            poll_interval: WATCHDOG_POLL,
            wall_now_ms,
        }
    }
}

impl WatchdogConfig {
    fn for_host(host: &Host) -> Self {
        match host {
            Host::Here(_) => Self {
                hello_timeout: LOCAL_HELLO_TIMEOUT,
                subscribe_idle_timeout: LOCAL_SUBSCRIBE_IDLE_TIMEOUT,
                keepalive_idle: LOCAL_KEEPALIVE_IDLE,
                ..Self::default()
            },
            Host::Linked { .. } => Self::default(),
        }
    }
}

struct TrackingRead {
    inner: Box<dyn Read + Send>,
    epoch: Instant,
    last_read_ms: Arc<AtomicU64>,
    last_read_wall_ms: Arc<AtomicU64>,
    wall_now_ms: fn() -> u64,
    read_activity: Arc<AtomicU64>,
    shared: Arc<Shared>,
}

impl Read for TrackingRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            let ms = self.epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
            self.last_read_ms.store(ms.max(1), Ordering::Release);
            self.last_read_wall_ms.store((self.wall_now_ms)(), Ordering::Release);
            self.read_activity.fetch_add(1, Ordering::Release);
            // Only wake the watchdog thread while a keepalive or `look_again` probe is actively
            // waiting for a reply; normal streaming lets the watchdog sleep to its deadline.
            if self.shared.watchdog_probing.load(Ordering::Acquire) > 0 {
                self.shared.notify_watchdog();
            }
        }
        Ok(n)
    }
}

struct SetOnDrop {
    flag: Arc<AtomicBool>,
    shared: Arc<Shared>,
}

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Release);
        self.shared.notify_watchdog();
    }
}

struct ClearDialCancel<'a>(&'a Mutex<Option<DialCancel>>);

impl Drop for ClearDialCancel<'_> {
    fn drop(&mut self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

struct ClearProbeGen<'a>(&'a AtomicU64, u64);

impl Drop for ClearProbeGen<'_> {
    fn drop(&mut self) {
        let _ = self.0.compare_exchange(self.1, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

pub(crate) const VERSIONS: &str = "This app and this host speak different versions of Icebow. Update the older one.";
const UNANSWERED: &str = "The connection to the host was lost before it answered.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Here(PathBuf),
    Linked { home: PathBuf, code: Option<String>, name: String },
}

/// How a [`Client`] subscribes to shell state on connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscribeMode {
    /// Full UI subscription: full session snapshot, devices, terminals, and live updates.
    Full,
    /// Lightweight errand subscription: live `Event::Session` stream without downloading the full
    /// historical session snapshot (optionally seeding just `session` when targeting an existing
    /// session), and without devices/terminals. Falls back to full subscribe on older hosts.
    Light { session: Option<SessionId> },
    /// No shell/devices/terminals subscription at all (e.g., `run_on_computer` or `list_agents`).
    None,
}

struct Out {
    send: Option<std::sync::mpsc::SyncSender<Vec<u8>>>,
    hang_up: Arc<dyn Fn() + Send + Sync>,
}

struct Shared {
    out: Mutex<Option<Out>>,
    code: Mutex<Option<String>>,
    next_id: AtomicU64,
    watched: Mutex<Vec<SessionId>>,
    /// Highest delivered timeline item sequence per session (kept in lockstep with `Keeper::timelines`),
    /// so re-watching an evicted session resumes from its cursor instead of replaying from zero.
    cursors: Mutex<HashMap<SessionId, Seq>>,
    /// Highest delivered shell event sequence (kept in lockstep with `Keeper::sessions`), used for
    /// lightweight foreground resyncs on live connections.
    shell_cursor: Mutex<Option<Seq>>,
    subscribe_full: AtomicBool,
    subscribe_synced: AtomicBool,
    following: Mutex<Vec<TerminalId>>,
    /// The push token this device gave (`Call::Push`), or that it took back (`Call::Unpush`),
    /// said again on each connection.
    pushed: Mutex<Option<Call>>,
    asked: Mutex<Vec<Asked>>,
    /// What the person said that the host has not answered, kept across connections.
    outbox: Outbox,
    /// Whether the host of the current connection takes what is said with a `once` key at most once.
    said_once: AtomicBool,
    closed: AtomicBool,
    doors: Doors,
    heard: AtomicU64,
    read_activity: Arc<AtomicU64>,
    conn_gen: AtomicU64,
    probing_gen: AtomicU64,
    again: AtomicBool,
    compress: AtomicBool,
    light_errand: AtomicBool,
    background: AtomicBool,
    wake_lock: Mutex<u64>,
    wake_cv: Condvar,
    wd_lock: Mutex<u64>,
    wd_cv: Condvar,
    /// Number of active keepalive / `look_again` probe waiters that need immediate wakeup on read.
    watchdog_probing: AtomicU64,
    dial_cancel: Mutex<Option<DialCancel>>,
}

struct ProbingGuard<'a>(&'a AtomicU64);

impl<'a> ProbingGuard<'a> {
    fn enter(counter: &'a AtomicU64) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ProbingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DroppedPluginCall {
    scope: CanvasScope,
    plugin: String,
    canvas: String,
    call_id: String,
}
/// A call the host is to answer on this connection, and what it is.
struct Asked {
    id: u64,
    asking: Asking,
}

#[derive(Debug)]
enum Asking {
    /// Initial shell subscription; an error must tear down and reconnect instead of leaving the
    /// client marked connected with zero sessions.
    Subscribe,
    /// It carries what the person said.
    Said,
    /// It gives (or takes back) the push token of this device, which a host that does not push
    /// refuses.
    Push,
    /// It subscribes to a session's timeline; its `Answer::Ok` confirms sync even for empty sessions,
    /// and an error quietly drops the session from `watched` instead of surfacing a toast.
    Watch(SessionId),
    JobFiles,
    StartJob,
    ForgeRepos {
        search_remote: bool,
    },
    ManagedProjectStatus(ProjectId),
    RemoveManagedProject(ProjectId),
    Look,
    RexList,
    RexRead,
    RexSend,
    RexStart,
    RexAddPane,
    RexClosePane,
    RexRenameSession,
    RexDeleteSession,
    PluginCall {
        scope: CanvasScope,
        plugin: String,
        canvas: String,
        call_id: String,
    },
    /// A request-reply call awaited directly by a caller on the already-open connection.
    Reply(std::sync::mpsc::SyncSender<Result<serde_json::Value, String>>),
    /// Opens a terminal (`Call::OpenTerminal`, `Call::Run`, `Call::SignIn`) tagged for a pane so
    /// host-side failures surface on that pane instead of leaving it stuck on `"Starting…"`.
    OpenTerminal {
        tag: Option<String>,
    },
    Other,
}

enum BestEffortSend {
    Sent,
    Full,
    Disconnected,
}

impl Shared {
    fn encode_req(&self, id: u64, call: Call) -> Option<Vec<u8>> {
        let value = serde_json::to_value(Frame::Req { id, call }).ok()?;
        try_encode_wire(&value, self.compress.load(Ordering::Relaxed)).ok()
    }

    fn ask_with_id(&self, id: u64, call: Call) -> bool {
        let Some(bytes) = self.encode_req(id, call) else { return false };
        let out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(out) = out.as_ref() else { return false };
        let Some(send) = &out.send else { return false };
        match send.try_send(bytes) {
            Ok(()) => true,
            Err(_) => {
                (out.hang_up)();
                false
            }
        }
    }

    fn ask_with_id_best_effort(&self, id: u64, call: Call) -> BestEffortSend {
        let Some(bytes) = self.encode_req(id, call) else { return BestEffortSend::Disconnected };
        let out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(out) = out.as_ref() else { return BestEffortSend::Disconnected };
        let Some(send) = &out.send else { return BestEffortSend::Disconnected };
        match send.try_send(bytes) {
            Ok(()) => BestEffortSend::Sent,
            Err(std::sync::mpsc::TrySendError::Full(_)) => BestEffortSend::Full,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                (out.hang_up)();
                BestEffortSend::Disconnected
            }
        }
    }

    fn awaited_best_effort(&self, call: Call, asking: Asking) -> BestEffortSend {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut pending = self.asked();
        let sent = self.ask_with_id_best_effort(id, call);
        if matches!(sent, BestEffortSend::Sent) {
            pending.push(Asked { id, asking });
        }
        sent
    }

    fn ask(&self, call: Call) -> bool {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.ask_with_id(id, call)
    }

    fn act(&self, call: Call) -> bool {
        let asking = match &call {
            Call::Push { .. } | Call::Unpush {} => Asking::Push,
            Call::JobFiles { .. } => Asking::JobFiles,
            Call::StartJob { .. } => Asking::StartJob,
            Call::ForgeRepos { search_remote, .. } => Asking::ForgeRepos { search_remote: *search_remote },
            Call::ManagedProjectStatus { project } => Asking::ManagedProjectStatus(project.clone()),
            Call::RemoveManagedProject { project, .. } => Asking::RemoveManagedProject(project.clone()),
            Call::Look { .. } => Asking::Look,
            Call::RexList { .. } => Asking::RexList,
            Call::RexRead { .. } => Asking::RexRead,
            Call::RexSend { .. } => Asking::RexSend,
            Call::RexStart { .. } => Asking::RexStart,
            Call::RexAddPane { .. } => Asking::RexAddPane,
            Call::RexClosePane { .. } => Asking::RexClosePane,
            Call::RexRenameSession { .. } => Asking::RexRenameSession,
            Call::RexDeleteSession { .. } => Asking::RexDeleteSession,
            Call::PluginCall { plugin, session, canvas: Some(canvas), call_id, .. }
            | Call::SetPluginProjectConfig { plugin, session, canvas: Some(canvas), call_id, .. }
                if !call_id.is_empty() =>
            {
                Asking::PluginCall {
                    scope: match session {
                        Some(s) => CanvasScope::session(s.clone()),
                        None => CanvasScope::Host,
                    },
                    plugin: plugin.clone(),
                    canvas: canvas.clone(),
                    call_id: call_id.clone(),
                }
            }
            Call::OpenTerminal { tag, .. } | Call::Run { tag, .. } | Call::SignIn { tag, .. } => {
                Asking::OpenTerminal { tag: tag.clone() }
            }
            _ => Asking::Other,
        };
        self.awaited(call, asking).is_some()
    }

    /// Asks `call` and keeps its id until the host answers it or the connection goes; none when
    /// there is no connection to ask it on.
    fn awaited(&self, call: Call, asking: Asking) -> Option<u64> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.awaited_as(id, call, asking).then_some(id)
    }

    fn awaited_as(&self, id: u64, call: Call, asking: Asking) -> bool {
        let mut pending = self.asked();
        if !self.ask_with_id(id, call) {
            return false;
        }
        pending.push(Asked { id, asking });
        true
    }

    /// Gives the host the kept message `id`, or every kept one when none, that was not given on
    /// the current connection yet; what cannot be given waits for the next connection.
    fn give_said(&self, id: Option<u64>) {
        let takes_once = self.said_once.load(Ordering::Relaxed);
        self.outbox.give(id, takes_once, |id, call| self.awaited_as(id, call, Asking::Said));
    }

    fn asked(&self) -> MutexGuard<'_, Vec<Asked>> {
        self.asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The call `id` the host has answered, if it was asked on this connection.
    fn answered(&self, id: u64) -> Option<Asked> {
        let mut asked = self.asked();
        let at = asked.iter().position(|kept| kept.id == id)?;
        Some(asked.swap_remove(at))
    }

    /// What the person said or a Canvas asked that the host had not answered when the connection
    /// went. What was said and may not be given again is given back; the rest stays in the outbox.
    fn unanswered(&self) -> (Vec<Said>, Vec<DroppedPluginCall>) {
        let mut plugin_calls = Vec::new();
        for asked in self.asked().drain(..) {
            match asked.asking {
                Asking::PluginCall { scope, plugin, canvas, call_id } => {
                    plugin_calls.push(DroppedPluginCall { scope, plugin, canvas, call_id });
                }
                Asking::Reply(reply) => {
                    let _ = reply.send(Err(UNANSWERED.to_owned()));
                }
                _ => {}
            }
        }
        (self.outbox.dropped(), plugin_calls)
    }

    fn follow(&self, terminal: &TerminalId, following: bool) {
        let mut all = self.following.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        all.retain(|kept| kept != terminal);
        if following {
            all.push(terminal.clone());
        }
    }

    fn watch(&self, session: &SessionId) -> bool {
        let mut watched = self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = watched.iter().position(|s| s == session) {
            let kept = watched.remove(pos);
            watched.push(kept);
            return true;
        }
        if watched.len() >= MAX_WATCHED {
            watched.remove(0);
        }
        watched.push(session.clone());
        drop(watched);
        let cursor = self.cursors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(session).copied();
        match self.awaited_best_effort(Call::Watch { session: session.clone(), cursor }, Asking::Watch(session.clone()))
        {
            BestEffortSend::Sent => true,
            // Keep queued in `watched` while disconnected so `run_line` sends it once connected.
            BestEffortSend::Disconnected => true,
            // Channel is momentarily full: drop from `watched` without hanging up so a later call retries.
            BestEffortSend::Full => {
                self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|s| s != session);
                false
            }
        }
    }

    fn hang_up(&self, again: bool) {
        let out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        if let Some(out) = out {
            self.again.store(again, Ordering::Relaxed);
            (out.hang_up)();
        }
    }

    fn hang_up_gen(&self, expected_gen: u64, again: bool) {
        let out = {
            let mut slot = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.conn_gen.load(Ordering::Acquire) != expected_gen {
                return;
            }
            slot.take()
        };
        if let Some(out) = out {
            self.again.store(again, Ordering::Relaxed);
            (out.hang_up)();
        }
    }

    fn notify_watchdog(&self) {
        {
            let mut epoch = self.wd_lock.lock().unwrap_or_else(|p| p.into_inner());
            *epoch = epoch.wrapping_add(1);
        }
        self.wd_cv.notify_all();
    }

    fn wait_watchdog(&self, duration: Duration, mut stop: impl FnMut() -> bool) {
        if duration.is_zero() || stop() {
            return;
        }
        let guard = self.wd_lock.lock().unwrap_or_else(|p| p.into_inner());
        let seen = *guard;
        if stop() {
            return;
        }
        let _ = self.wd_cv.wait_timeout_while(guard, duration, |epoch| *epoch == seen && !stop());
    }

    fn wake_keeper(&self, cancel_dial: bool) {
        if cancel_dial {
            self.again.store(true, Ordering::Relaxed);
            if let Some(cancel) = self.dial_cancel.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                cancel.cancel();
            }
        }
        {
            let mut epoch = self.wake_lock.lock().unwrap_or_else(|p| p.into_inner());
            *epoch = epoch.wrapping_add(1);
        }
        self.wake_cv.notify_all();
        self.notify_watchdog();
    }

    /// Probes whether the current connection is alive. When `resync` is set on a synced full-UI
    /// subscription, sends an idempotent `Call::Subscribe { cursor }` plus a `Call::Watch` for the
    /// most-recently-focused session so any shell or timeline updates missed while suspended catch
    /// up immediately even if the underlying socket survived.
    fn probe_connection(&self, resync: bool) -> bool {
        if resync && self.subscribe_full.load(Ordering::Acquire) && self.subscribe_synced.load(Ordering::Acquire) {
            let cursor = *self.shell_cursor.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if self.awaited(Call::Subscribe { cursor }, Asking::Subscribe).is_none() {
                return false;
            }
            let active = self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).last().cloned();
            if let Some(session) = active {
                let cursor =
                    self.cursors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&session).copied();
                let _ =
                    self.awaited_best_effort(Call::Watch { session: session.clone(), cursor }, Asking::Watch(session));
            }
            return true;
        }
        self.ask(Call::Devices {})
    }

    fn look_again(&self) {
        self.look_again_within(ANSWERS);
    }

    fn look_again_within(&self, budget: Duration) {
        let (conn_gen, has_out, has_send) = {
            let out = self.out.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let conn_gen = self.conn_gen.load(Ordering::Acquire);
            match out.as_ref() {
                Some(o) => (conn_gen, true, o.send.is_some()),
                None => (conn_gen, false, false),
            }
        };
        if !has_out {
            self.wake_keeper(true);
            return;
        }
        if self.probing_gen.swap(conn_gen, Ordering::AcqRel) == conn_gen {
            return;
        }
        let _clear_probe = ClearProbeGen(&self.probing_gen, conn_gen);
        let heard = self.heard.load(Ordering::Relaxed);
        let read_activity = self.read_activity.load(Ordering::Acquire);
        let sent_probe = if has_send { self.probe_connection(true) } else { false };
        if has_send && !sent_probe {
            if self.conn_gen.load(Ordering::Acquire) == conn_gen {
                self.wake_keeper(true);
            }
            return;
        }
        let _probing = ProbingGuard::enter(&self.watchdog_probing);
        let asked = Instant::now();
        let retry_at = budget / 2;
        let mut retried = !sent_probe;
        loop {
            if self.conn_gen.load(Ordering::Acquire) != conn_gen {
                return;
            }
            if self.heard.load(Ordering::Relaxed) != heard
                || self.read_activity.load(Ordering::Acquire) != read_activity
            {
                return;
            }
            let elapsed = asked.elapsed();
            if elapsed >= budget {
                break;
            }
            if !retried && elapsed >= retry_at {
                retried = true;
                let _ = self.probe_connection(false);
            }
            let next_target = if !retried { retry_at } else { budget };
            let wait = next_target.saturating_sub(asked.elapsed());
            self.wait_watchdog(wait, || {
                self.conn_gen.load(Ordering::Acquire) != conn_gen
                    || self.heard.load(Ordering::Relaxed) != heard
                    || self.read_activity.load(Ordering::Acquire) != read_activity
            });
        }
        self.hang_up_gen(conn_gen, true);
    }
}

pub struct Client {
    host: Host,
    shared: Arc<Shared>,
}

impl Client {
    pub fn connect(host: Host, hear: impl FnMut(Update) + Send + 'static) -> Self {
        Self::connect_with(host, SubscribeMode::Full, hear)
    }

    pub fn connect_with(host: Host, subscribe: SubscribeMode, hear: impl FnMut(Update) + Send + 'static) -> Self {
        let code = match &host {
            Host::Linked { code, .. } => code.clone(),
            Host::Here(_) => None,
        };
        let shared = Arc::new(Shared {
            out: Mutex::new(None),
            code: Mutex::new(code),
            next_id: AtomicU64::new(1),
            watched: Mutex::new(Vec::new()),
            cursors: Mutex::new(HashMap::new()),
            shell_cursor: Mutex::new(None),
            subscribe_full: AtomicBool::new(matches!(subscribe, SubscribeMode::Full)),
            subscribe_synced: AtomicBool::new(false),
            following: Mutex::new(Vec::new()),
            pushed: Mutex::new(None),
            asked: Mutex::new(Vec::new()),
            outbox: Outbox::default(),
            said_once: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            doors: Doors::default(),
            heard: AtomicU64::new(0),
            read_activity: Arc::new(AtomicU64::new(0)),
            conn_gen: AtomicU64::new(1),
            probing_gen: AtomicU64::new(0),
            again: AtomicBool::new(false),
            compress: AtomicBool::new(false),
            light_errand: AtomicBool::new(false),
            background: AtomicBool::new(false),
            wake_lock: Mutex::new(0),
            wake_cv: Condvar::new(),
            wd_lock: Mutex::new(0),
            wd_cv: Condvar::new(),
            watchdog_probing: AtomicU64::new(0),
            dial_cancel: Mutex::new(None),
        });
        let watchdog = WatchdogConfig::for_host(&host);
        let keeper = Keeper {
            host: host.clone(),
            subscribe,
            shared: shared.clone(),
            hear: Arc::new(Mutex::new(Box::new(hear))),
            sessions: Sessions::default(),
            timelines: HashMap::new(),
            dialed: None,
            watchdog,
            subscribe_synced: None,
            last_link: None,
        };
        std::thread::spawn(move || keeper.keep());
        Self { host, shared }
    }

    /// Whether the connected peer advertised lightweight errand RPCs (`host.overview`,
    /// `host.brief_settings`, `shell.subscribe_light`) in its `Hello` handshake.
    pub fn supports_light_errand(&self) -> bool {
        self.shared.light_errand.load(Ordering::Relaxed)
    }

    pub fn pair(&self, code: &str) {
        *self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(code.trim().to_owned());
    }

    pub fn ask(&self, call: Call) -> bool {
        match call {
            Call::Subscribe { .. } | Call::SubscribeLight { .. } => false,
            Call::Watch { session, .. } => self.shared.watch(&session),
            Call::SettleHelper { .. } | Call::InFront {} | Call::Draft { .. } => self.shared.ask(call),
            Call::AttachTerminal { ref terminal } => {
                self.shared.follow(terminal, true);
                self.shared.act(call)
            }
            Call::DetachTerminal { ref terminal } | Call::CloseTerminal { ref terminal } => {
                self.shared.follow(terminal, false);
                self.shared.act(call)
            }
            Call::Push { .. } | Call::Unpush {} => {
                *self.shared.pushed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(call.clone());
                self.shared.act(call)
            }
            call => self.shared.act(call),
        }
    }

    /// Gives the host what the person said, as a `Call::Send` or a `Call::Rewind` that goes on
    /// with it. What becomes of it is heard as `Update::Taken` or `Update::Unsent` with what this
    /// gives back, or it is none when this client is closed. Said while there is no connection, it
    /// is given on the next one; said again after a drop to a host that takes it only once.
    pub fn say(&self, call: Call) -> Option<Said> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return None;
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        self.shared.outbox.keep(id, call);
        self.shared.give_said(Some(id));
        Some(Said(id))
    }

    pub fn compact(&self, session: SessionId, instructions: Option<String>, mode: CompactMode) -> bool {
        self.ask(Call::Compact { session, instructions, mode })
    }
}

impl Client {
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        self.shared.hang_up(false);
        self.shared.wake_keeper(true);
    }

    pub fn forget(&self) {
        if let Host::Linked { home, .. } = &self.host {
            icebow_link::unpair(home);
            self.shared.hang_up(false);
        }
    }

    /// Monotonic generation of the current (or latest) connection attempt.
    pub fn connection_generation(&self) -> u64 {
        self.shared.conn_gen.load(Ordering::Acquire)
    }

    pub fn awake(&self) {
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            shared.doors.reopen();
            shared.look_again();
        });
    }

    /// Tells the client whether the host UI is currently backgrounded so reconnect backoff and
    /// idle keepalives relax while backgrounded and snap back to responsive timing on foreground.
    pub fn set_background(&self, background: bool) {
        let was = self.shared.background.swap(background, Ordering::AcqRel);
        if was != background {
            self.shared.notify_watchdog();
            if !background {
                // Returning to foreground: interrupt any long background retry backoff.
                let mut epoch = self.shared.wake_lock.lock().unwrap_or_else(|p| p.into_inner());
                *epoch = epoch.wrapping_add(1);
                drop(epoch);
                self.shared.wake_cv.notify_all();
            }
        }
    }

    /// Opens a local loopback port forwarding to `remote_port` on this host, returning the local port.
    pub fn forward(&self, remote_port: u16) -> Result<u16, String> {
        match &self.host {
            Host::Here(_) => Ok(remote_port),
            Host::Linked { .. } => self
                .shared
                .doors
                .forward(remote_port)
                .map_err(|why| format!("Could not forward port {remote_port}: {why}")),
        }
    }

    /// Stops forwarding `remote_port` on this host.
    pub fn stop_forward(&self, remote_port: u16) {
        self.shared.doors.close(remote_port);
    }

    /// Returns a `Send` handle that probes whether a loopback TCP port is listening on this host.
    pub fn port_prober(&self) -> PortProber {
        match &self.host {
            Host::Here(_) => PortProber(PortProberKind::Local),
            Host::Linked { .. } => PortProber(PortProberKind::Linked(self.shared.clone())),
        }
    }

    /// Returns a `Send` handle that sends request-reply calls directly over this client's existing
    /// connection without dialing a new link.
    pub fn asker(&self) -> Asker {
        Asker(self.shared.clone())
    }

    /// Probes whether a loopback TCP port is listening on this host.
    pub fn probe_port(&self, remote_port: u16) -> PortProbe {
        self.port_prober().probe(remote_port)
    }
}

/// Thread-safe handle for sending request-reply calls over a [`Client`]'s live connection.
#[derive(Clone)]
pub struct Asker(Arc<Shared>);

impl Asker {
    pub fn ask(&self, call: Call, timeout: Duration) -> Result<serde_json::Value, String> {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if self.0.awaited(call, Asking::Reply(tx)).is_none() {
            return Err("The connection to the host is not open.".to_owned());
        }
        rx.recv_timeout(timeout).map_err(|_| "The other computer did not answer.".to_owned())?
    }
}

#[derive(Clone)]
enum PortProberKind {
    Local,
    Linked(Arc<Shared>),
}

/// Thread-safe handle for checking whether a loopback TCP port is listening on a host.
#[derive(Clone)]
pub struct PortProber(PortProberKind);

impl PortProber {
    pub fn probe(&self, port: u16) -> PortProbe {
        match &self.0 {
            PortProberKind::Local => icebow_link::probe_local(port),
            PortProberKind::Linked(shared) => shared.doors.probe(port),
        }
    }

    pub fn probe_many(&self, ports: &[u16]) -> Vec<(u16, PortProbe)> {
        match &self.0 {
            PortProberKind::Local => ports.iter().map(|&port| (port, icebow_link::probe_local(port))).collect(),
            PortProberKind::Linked(shared) => shared.doors.probe_many(ports),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Default)]
struct Timeline {
    replaying: bool,
    synced: bool,
    cursor: Option<Seq>,
    steps: Vec<Step>,
}

type Hear = Arc<Mutex<Box<dyn FnMut(Update) + Send>>>;

fn emit(hear: &Hear, update: Update) {
    (hear.lock().unwrap_or_else(|p| p.into_inner()))(update);
}

struct Keeper {
    host: Host,
    subscribe: SubscribeMode,
    shared: Arc<Shared>,
    hear: Hear,
    sessions: Sessions,
    timelines: HashMap<SessionId, Timeline>,
    dialed: Option<HostId>,
    watchdog: WatchdogConfig,
    subscribe_synced: Option<Arc<AtomicBool>>,
    last_link: Option<Link>,
}

impl Keeper {
    fn emit_link(&mut self, link: Link) {
        if self.last_link.as_ref() != Some(&link) {
            emit(&self.hear, Update::Link(link.clone()));
            self.last_link = Some(link);
        }
    }

    fn closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// Gives what was said back to the person, unsent.
    fn give_back(&self, said: Vec<Said>) {
        for said in said {
            emit(&self.hear, Update::Unsent { said, why: UNANSWERED.to_owned() });
        }
    }

    fn kept(&self) -> Option<&PathBuf> {
        match &self.host {
            Host::Linked { home, .. } => Some(home),
            Host::Here(_) => None,
        }
    }

    fn named(&mut self, name: Option<String>) {
        let Some(name) = name.filter(|name| !name.trim().is_empty()) else { return };
        if let Some(home) = self.kept() {
            icebow_link::keep_host_name(home, &name);
        }
        emit(&self.hear, Update::Host(name));
    }

    fn moved(&self, reach: &[String]) {
        if let (Some(home), Some(host)) = (self.kept(), &self.dialed) {
            icebow_link::keep_reach(home, host, reach);
        }
    }

    fn keep(mut self) {
        if let Some(name) = self.kept().and_then(|home| icebow_link::host_name(home)) {
            emit(&self.hear, Update::Host(name));
        }
        self.emit_link(Link::Connecting);
        let mut consecutive_failures: u32 = 0;
        while !self.closed() {
            let before_heard = self.shared.heard.load(Ordering::Relaxed);
            let link = self.connection().unwrap_or_else(Link::Lost);
            let was_connected = self.shared.heard.load(Ordering::Relaxed) != before_heard;
            if was_connected {
                consecutive_failures = 0;
            } else {
                consecutive_failures = consecutive_failures.saturating_add(1);
            }
            for (session, timeline) in &mut self.timelines {
                if std::mem::take(&mut timeline.replaying) {
                    emit(&self.hear, Update::Steps { session: session.clone(), steps: timeline.steps.clone() });
                }
            }
            if let Some(out) = self.shared.out.lock().unwrap_or_else(|p| p.into_inner()).take() {
                (out.hang_up)();
            }
            emit(&self.hear, Update::Transport(None));
            let (unsent, dropped_calls) = self.shared.unanswered();
            self.give_back(unsent);
            for dropped in dropped_calls {
                emit(
                    &self.hear,
                    Update::PluginAnswered {
                        scope: dropped.scope,
                        plugin: dropped.plugin,
                        canvas: dropped.canvas,
                        call_id: dropped.call_id,
                        result: Err(UNANSWERED.to_owned()),
                    },
                );
            }
            if self.closed() {
                self.give_back(self.shared.outbox.clear());
                return;
            }
            let again = self.shared.again.swap(false, Ordering::Relaxed);
            if again {
                consecutive_failures = 0;
            }
            let link = if again { Link::Connecting } else { link };
            self.emit_link(link);
            if !again {
                let background = self.shared.background.load(Ordering::Acquire);
                let delay = retry_backoff(consecutive_failures, background);
                let guard = self.shared.wake_lock.lock().unwrap_or_else(|p| p.into_inner());
                let seen_epoch = *guard;
                let (guard, _) = self
                    .shared
                    .wake_cv
                    .wait_timeout_while(guard, delay, |epoch| {
                        *epoch == seen_epoch && !self.closed() && !self.shared.again.load(Ordering::Relaxed)
                    })
                    .unwrap_or_else(|p| p.into_inner());
                if *guard != seen_epoch {
                    consecutive_failures = 0;
                }
            }
        }
    }

    fn reach(&mut self) -> Result<Line, Link> {
        match &self.host {
            Host::Here(home) => icebow_link::reach_locally(home).map_err(|_| Link::NoHost),
            Host::Linked { home, name, .. } => {
                let code = self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
                if let Some(code) = code {
                    let paired = pair::given(&code).and_then(|given| pair::pair(&given, name, |_| Ok(home.clone())));
                    if let Err(why) = paired {
                        emit(&self.hear, Update::Refused(why));
                    }
                }
                let now = icebow_link::host_of(home);
                if self.dialed.is_some() && self.dialed != now {
                    self.give_back(self.shared.outbox.clear());
                    self.sessions = Sessions::default();
                    *self.shared.shell_cursor.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    self.timelines.clear();
                    self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).clear();
                    self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).clear();
                }
                self.dialed = now;
                let cancel = DialCancel::new();
                {
                    let mut slot = self.shared.dial_cancel.lock().unwrap_or_else(|p| p.into_inner());
                    if self.closed() {
                        return Err(Link::Unreachable);
                    }
                    *slot = Some(cancel.clone());
                }
                let _clear_cancel = ClearDialCancel(&self.shared.dial_cancel);
                match icebow_link::dial_until(home, &cancel) {
                    Ok(line) => Ok(line),
                    Err(DialError::Unpaired) => {
                        self.give_back(self.shared.outbox.clear());
                        self.sessions = Sessions::default();
                        *self.shared.shell_cursor.lock().unwrap_or_else(|p| p.into_inner()) = None;
                        self.timelines.clear();
                        self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).clear();
                        self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).clear();
                        Err(Link::Unpaired)
                    }
                    Err(DialError::Unreachable) => Err(Link::Unreachable),
                    Err(DialError::Device(why)) => Err(Link::Lost(format!("This device could not start: {why}."))),
                }
            }
        }
    }

    fn connection(&mut self) -> Result<Link, String> {
        let line = match self.reach() {
            Ok(line) => line,
            Err(link) => return Ok(link),
        };
        self.run_line(line)
    }

    fn run_line(&mut self, line: Line) -> Result<Link, String> {
        let Line { read: raw_stream, write, hang_up, way } = line;
        let epoch = Instant::now();
        let last_read_ms = Arc::new(AtomicU64::new(0));
        let last_read_wall_ms = Arc::new(AtomicU64::new(0));
        let mut stream = TrackingRead {
            inner: raw_stream,
            epoch,
            last_read_ms: Arc::clone(&last_read_ms),
            last_read_wall_ms: Arc::clone(&last_read_wall_ms),
            wall_now_ms: self.watchdog.wall_now_ms,
            read_activity: Arc::clone(&self.shared.read_activity),
            shared: Arc::clone(&self.shared),
        };
        let hang_up: Arc<dyn Fn() + Send + Sync> = hang_up.into();
        let mut write = write;
        let (send, queued) = std::sync::mpsc::sync_channel::<Vec<u8>>(256);
        let stop = hang_up.clone();
        let conn_done = Arc::new(AtomicBool::new(false));
        let _mark_conn_done = SetOnDrop { flag: Arc::clone(&conn_done), shared: Arc::clone(&self.shared) };
        let subscribe_synced = Arc::new(AtomicBool::new(matches!(self.subscribe, SubscribeMode::None)));
        self.subscribe_synced = Some(Arc::clone(&subscribe_synced));
        self.shared.subscribe_full.store(matches!(self.subscribe, SubscribeMode::Full), Ordering::Release);
        self.shared.subscribe_synced.store(false, Ordering::Release);
        let conn_gen = {
            let mut out = self.shared.out.lock().unwrap_or_else(|p| p.into_inner());
            if self.closed() {
                hang_up();
                return Err(UNANSWERED.into());
            }
            let next_gen = self.shared.conn_gen.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
            // Publish the shutdown handle before waiting for the handshake.
            *out = Some(Out { send: None, hang_up: hang_up.clone() });
            next_gen
        };
        let is_local = matches!(self.host, Host::Here(_));
        let ours = Hello::ours(env!("CARGO_PKG_VERSION"));
        let hello = serde_json::to_value(Frame::Hello(ours.clone())).map_err(|e| e.to_string())?;
        let hello_bytes = try_encode_wire(&hello, false).map_err(|e| e.to_string())?;
        if write.write_all(&hello_bytes).is_err() {
            hang_up();
            return if is_local { Ok(Link::NoHost) } else { Err("The connection to the host was lost.".to_owned()) };
        }
        let handshake_done = Arc::new(AtomicBool::new(false));
        let subscribe_stalled = Arc::new(AtomicBool::new(false));
        {
            let shared = Arc::clone(&self.shared);
            let done = Arc::clone(&handshake_done);
            let synced = Arc::clone(&subscribe_synced);
            let stalled = Arc::clone(&subscribe_stalled);
            let finished = Arc::clone(&conn_done);
            let last_read = Arc::clone(&last_read_ms);
            let last_read_wall = Arc::clone(&last_read_wall_ms);
            let timeout_hangup = hang_up.clone();
            let cfg = self.watchdog;
            let custom_clock = !std::ptr::fn_addr_eq(cfg.wall_now_ms, wall_now_ms as fn() -> u64);
            let mut baseline_wall_ms = (cfg.wall_now_ms)();
            let mut last_tick_mono = Instant::now();
            let mut last_tick_wall_ms = baseline_wall_ms;
            std::thread::spawn(move || {
                let deadline = Instant::now() + cfg.hello_timeout;
                while !done.load(Ordering::Acquire) && !finished.load(Ordering::Acquire) {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    shared
                        .wait_watchdog(remaining, || done.load(Ordering::Acquire) || finished.load(Ordering::Acquire));
                }
                if !done.load(Ordering::Acquire) {
                    if !finished.load(Ordering::Acquire) {
                        timeout_hangup();
                    }
                    return;
                }
                let mut baseline_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                while !finished.load(Ordering::Acquire) {
                    let now_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                    let last_ms = last_read.load(Ordering::Acquire).max(baseline_ms);
                    let mono_idle = Duration::from_millis(now_ms.saturating_sub(last_ms));

                    // `Instant` pauses during iOS/macOS OS sleep (`CLOCK_UPTIME_RAW`), so compare
                    // both wall-clock idle and per-tick wall-vs-monotonic drift to detect sleep
                    // even if a stale buffered byte arrived on wake.
                    let now_wall_ms = (cfg.wall_now_ms)();
                    let tick_mono = last_tick_mono.elapsed();
                    let tick_wall = Duration::from_millis(now_wall_ms.saturating_sub(last_tick_wall_ms));
                    last_tick_mono = Instant::now();
                    last_tick_wall_ms = now_wall_ms;
                    let sleep_jump = tick_wall.saturating_sub(tick_mono) >= SLEEP_JUMP_THRESHOLD;

                    let last_wall = last_read_wall.load(Ordering::Acquire).max(baseline_wall_ms);
                    let wall_idle = Duration::from_millis(now_wall_ms.saturating_sub(last_wall));

                    let idle = mono_idle.max(wall_idle);

                    if !synced.load(Ordering::Acquire) {
                        if idle >= cfg.subscribe_idle_timeout {
                            stalled.store(true, Ordering::Release);
                            shared.hang_up_gen(conn_gen, !is_local);
                            return;
                        }
                        let wait = cfg.subscribe_idle_timeout.saturating_sub(idle);
                        let wait = if custom_clock { wait.min(cfg.poll_interval) } else { wait };
                        shared
                            .wait_watchdog(wait, || finished.load(Ordering::Acquire) || synced.load(Ordering::Acquire));
                        continue;
                    }

                    let effective_keepalive = if !is_local && shared.background.load(Ordering::Acquire) {
                        cfg.keepalive_idle.max(KEEPALIVE_IDLE_BACKGROUND)
                    } else {
                        cfg.keepalive_idle
                    };

                    if sleep_jump || idle >= effective_keepalive {
                        let woke_from_sleep = sleep_jump
                            || (wall_idle >= effective_keepalive
                                && wall_idle.saturating_sub(mono_idle) >= SLEEP_JUMP_THRESHOLD);
                        let _probing = ProbingGuard::enter(&shared.watchdog_probing);
                        let before_activity = shared.read_activity.load(Ordering::Acquire);
                        if !shared.probe_connection(woke_from_sleep) {
                            return;
                        }
                        let probe_started = Instant::now();
                        let probe_deadline = probe_started + cfg.keepalive_response;
                        let retry_at = cfg.keepalive_response / 2;
                        let mut retried = false;
                        let mut answered = false;
                        loop {
                            if finished.load(Ordering::Acquire) {
                                return;
                            }
                            if shared.read_activity.load(Ordering::Acquire) != before_activity {
                                answered = true;
                                break;
                            }
                            let now = Instant::now();
                            if now >= probe_deadline {
                                break;
                            }
                            if !retried && probe_started.elapsed() >= retry_at {
                                retried = true;
                                if !shared.probe_connection(false) {
                                    return;
                                }
                            }
                            let next_at = if !retried { probe_started + retry_at } else { probe_deadline };
                            let wait = next_at.saturating_duration_since(Instant::now());
                            shared.wait_watchdog(wait, || {
                                finished.load(Ordering::Acquire)
                                    || shared.read_activity.load(Ordering::Acquire) != before_activity
                            });
                        }
                        if !answered && !finished.load(Ordering::Acquire) {
                            shared.hang_up_gen(conn_gen, true);
                            return;
                        }
                        baseline_ms = epoch.elapsed().as_millis().min(u64::MAX as u128) as u64;
                        baseline_wall_ms = (cfg.wall_now_ms)();
                        last_tick_mono = Instant::now();
                        last_tick_wall_ms = baseline_wall_ms;
                        continue;
                    }

                    let wait = effective_keepalive.saturating_sub(idle);
                    let wait = if custom_clock { wait.min(cfg.poll_interval) } else { wait };
                    shared.wait_watchdog(wait, || finished.load(Ordering::Acquire));
                }
            });
        }
        let mut reader = Reader::default();
        let hello_frame = next(&mut stream, &mut reader);
        handshake_done.store(true, Ordering::Release);
        self.shared.notify_watchdog();
        match hello_frame {
            Ok(Frame::Hello(theirs)) if agree(&ours, &theirs).is_some() => {
                self.shared.compress.store(theirs.has(Feature::Deflate), Ordering::Relaxed);
                self.shared.light_errand.store(theirs.has(Feature::LightErrand), Ordering::Relaxed);
                self.shared.said_once.store(theirs.has(Feature::SaidOnce), Ordering::Relaxed);
                if let Some(way) = way {
                    let hear = self.hear.clone();
                    way.watch_transport(move |transport| {
                        (hear.lock().unwrap_or_else(|p| p.into_inner()))(Update::Transport(Some(transport)));
                    });
                    self.shared.doors.go(way);
                }
                emit(&self.hear, Update::ShowsScreen(theirs.has(Feature::Screen)));
                emit(&self.hear, Update::ScreenControl(theirs.has(Feature::ScreenControl)));
                emit(&self.hear, Update::ChoosesBranches(theirs.has(Feature::Branches)));
                emit(&self.hear, Update::RunsJobs(theirs.has(Feature::Jobs)));
                emit(&self.hear, Update::SupportsBoard(theirs.has(Feature::Board)));
                emit(&self.hear, Update::SupportsManagedRepos(theirs.has(Feature::ManagedRepos)));
                self.named(theirs.name);
                if let Some(home) = theirs.home {
                    emit(&self.hear, Update::Home(home));
                }
            }
            Ok(Frame::Bye { reason }) => {
                hang_up();
                return Err(reason);
            }
            Ok(_) => {
                hang_up();
                return Err(VERSIONS.into());
            }
            Err(why) => {
                hang_up();
                return if is_local { Ok(Link::NoHost) } else { Err(why) };
            }
        }
        std::thread::Builder::new()
            .name("icebow writer".into())
            .spawn(move || {
                for bytes in queued {
                    if write.write_all(&bytes).is_err() {
                        stop();
                        break;
                    }
                }
            })
            .map_err(|why| why.to_string())?;
        {
            let mut out = self.shared.out.lock().unwrap_or_else(|p| p.into_inner());
            let Some(out) = out.as_mut() else { return Err(UNANSWERED.into()) };
            out.send = Some(send);
        }
        self.shared.heard.fetch_add(1, Ordering::Relaxed);
        match &self.subscribe {
            SubscribeMode::Full => {
                if self.shared.awaited(Call::Subscribe { cursor: self.sessions.cursor() }, Asking::Subscribe).is_none()
                {
                    return Err("The connection to the host was lost.".to_owned());
                }
                self.shared.act(Call::Devices {});
                self.shared.act(Call::Terminals {});
                let following = self.shared.following.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                for terminal in following {
                    self.shared.act(Call::AttachTerminal { terminal });
                }
                let pushed = self.shared.pushed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
                if let Some(pushed) = pushed {
                    self.shared.act(pushed);
                }
            }
            SubscribeMode::Light { session } => {
                let subscribed = if self.shared.light_errand.load(Ordering::Relaxed) {
                    self.shared.awaited(Call::SubscribeLight { session: session.clone() }, Asking::Subscribe).is_some()
                } else {
                    self.shared.awaited(Call::Subscribe { cursor: self.sessions.cursor() }, Asking::Subscribe).is_some()
                };
                if !subscribed {
                    return Err("The connection to the host was lost.".to_owned());
                }
            }
            SubscribeMode::None => {}
        }
        let watched = self.shared.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone();
        let watched_set: std::collections::HashSet<&SessionId> = watched.iter().collect();
        self.timelines.retain(|s, _| watched_set.contains(s));
        self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).retain(|s, _| watched_set.contains(s));
        let mut unsent_watched: Vec<SessionId> = Vec::new();
        let mut queue_full = false;
        for session in watched.iter().rev() {
            if queue_full {
                unsent_watched.push(session.clone());
                continue;
            }
            let cursor = self.timelines.get(session).and_then(|timeline| timeline.cursor);
            match self
                .shared
                .awaited_best_effort(Call::Watch { session: session.clone(), cursor }, Asking::Watch(session.clone()))
            {
                BestEffortSend::Sent => {}
                BestEffortSend::Full => {
                    queue_full = true;
                    unsent_watched.push(session.clone());
                }
                BestEffortSend::Disconnected => {
                    return Err("The connection to the host was lost.".to_owned());
                }
            }
        }
        if !unsent_watched.is_empty() {
            let drop_set: std::collections::HashSet<&SessionId> = unsent_watched.iter().collect();
            self.shared
                .watched
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .retain(|s| !drop_set.contains(s));
            self.timelines.retain(|s, _| !drop_set.contains(s));
            self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).retain(|s, _| !drop_set.contains(s));
        }
        self.shared.give_said(None);
        self.emit_link(Link::Connected);
        loop {
            let frame = match next(&mut stream, &mut reader) {
                Ok(frame) => frame,
                Err(why) => {
                    if is_local && subscribe_stalled.load(Ordering::Acquire) {
                        return Ok(Link::NoHost);
                    }
                    return Err(why);
                }
            };
            self.shared.heard.fetch_add(1, Ordering::Relaxed);
            match frame {
                Frame::Event(event) => {
                    let gone_id = match &event {
                        Event::Gone { id, .. } => Some(id.clone()),
                        _ => None,
                    };
                    let heard = self.sessions.hear(event);
                    *self.shared.shell_cursor.lock().unwrap_or_else(|p| p.into_inner()) = self.sessions.cursor();
                    match heard {
                        Heard::Sessions => {
                            if let Some(gone) = gone_id {
                                self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).retain(|s| *s != gone);
                                self.timelines.remove(&gone);
                                self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).remove(&gone);
                            }
                            emit(&self.hear, Update::Sessions(self.sessions.list().to_vec()));
                        }
                        Heard::Projects => emit(&self.hear, Update::Projects(self.sessions.projects().to_vec())),
                        Heard::Devices(devices) => emit(&self.hear, Update::Devices(devices)),
                        Heard::Everything => {
                            if let Some(synced) = &self.subscribe_synced {
                                synced.store(true, Ordering::Release);
                            }
                            self.shared.subscribe_synced.store(true, Ordering::Release);
                            self.shared.notify_watchdog();
                            let known: std::collections::HashSet<&SessionId> =
                                self.sessions.list().iter().map(|s| &s.id).collect();
                            self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).retain(|s| known.contains(s));
                            self.timelines.retain(|s, _| known.contains(s));
                            self.shared
                                .cursors
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .retain(|s, _| known.contains(s));
                            emit(&self.hear, Update::Projects(self.sessions.projects().to_vec()));
                            emit(&self.hear, Update::Sessions(self.sessions.list().to_vec()));
                        }
                        Heard::Stale => {}
                        Heard::Gap => match &self.subscribe {
                            SubscribeMode::Light { session } if self.shared.light_errand.load(Ordering::Relaxed) => {
                                let _ = self
                                    .shared
                                    .awaited(Call::SubscribeLight { session: session.clone() }, Asking::Subscribe);
                            }
                            SubscribeMode::None => {}
                            _ => {
                                let _ = self.shared.awaited(Call::Subscribe { cursor: None }, Asking::Subscribe);
                            }
                        },
                    }
                }
                Frame::ResponsePart { .. } | Frame::EventPart { .. } => {
                    return Err("Incomplete event from the host.".into());
                }
                Frame::Replay { session, finished } => {
                    let timeline = self.timelines.entry(session.clone()).or_default();
                    timeline.replaying = !finished;
                    if finished {
                        timeline.synced = true;
                        emit(&self.hear, Update::Steps { session, steps: timeline.steps.clone() });
                    }
                }
                Frame::Item { session, seq, at, item } => {
                    let timeline = self.timelines.entry(session.clone()).or_default();
                    if timeline.cursor.is_none_or(|heard| seq > heard) {
                        timeline.cursor = Some(seq);
                        self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).insert(session.clone(), seq);
                        let step = |text: String, by: By| Step {
                            text,
                            by,
                            about: Vec::new(),
                            from: None,
                            drawn: None,
                            canvas: None,
                            plugin_card: None,
                            role: None,
                            spawned: None,
                            compacted: None,
                            detail: None,
                            files: Vec::new(),
                            mentions: Vec::new(),
                            todos: Vec::new(),
                            at,
                            seq: seq.0,
                            point: None,
                        };
                        match item {
                            Item::Step { text, moment, detail } => {
                                apply_step(&mut timeline.steps, text, moment, detail, at, seq.0);
                            }
                            Item::Withdrawn { held } => {
                                emit(&self.hear, Update::Delivery { session, held, turn: None });
                                continue;
                            }
                            Item::Said { delivery, text, about, from, files } => {
                                if let Some(delivery) = delivery {
                                    emit(
                                        &self.hear,
                                        Update::Delivery {
                                            session: session.clone(),
                                            held: delivery.held,
                                            turn: Some(delivery.turn),
                                        },
                                    );
                                }
                                timeline.steps.push(Step { about, from, files, ..step(text, By::Person) });
                            }
                            Item::Mentions { sessions } => {
                                timeline.steps.push(Step { mentions: sessions, ..step(String::new(), By::Mentions) });
                            }
                            Item::Note { text } => timeline.steps.push(step(text, By::AgentSaid)),
                            Item::Visual { title, svg } => {
                                timeline.steps.push(Step { drawn: Some(svg), ..step(title, By::Visual) });
                            }
                            Item::Canvas { producer, id, title, rev } => {
                                timeline.steps.push(Step {
                                    canvas: Some(CanvasRef { producer, id, rev }),
                                    ..step(title, By::Canvas)
                                });
                            }
                            Item::PluginCard { plugin, card_id, title, subtitle, body, blocks, tone, actions } => {
                                if let Some(existing) = timeline.steps.iter_mut().find(|s| {
                                    s.plugin_card.as_ref().is_some_and(|c| c.plugin == plugin && c.card_id == card_id)
                                }) {
                                    existing.text = title;
                                    existing.plugin_card =
                                        Some(PluginCardRef { plugin, card_id, subtitle, body, blocks, tone, actions });
                                } else {
                                    timeline.steps.push(Step {
                                        plugin_card: Some(PluginCardRef {
                                            plugin,
                                            card_id,
                                            subtitle,
                                            body,
                                            blocks,
                                            tone,
                                            actions,
                                        }),
                                        ..step(title, By::PluginCard)
                                    });
                                }
                            }
                            Item::Role { handle, label, agent, child, asked, host, computer } => {
                                timeline.steps.push(Step {
                                    role: Some(RoleRef { handle, label, agent, child, host, computer }),
                                    ..step(asked, By::Role)
                                });
                            }
                            Item::Spawned { child, computer, here, agent, model, effort, swapped_from, asked } => {
                                timeline.steps.push(Step {
                                    spawned: Some(SpawnedRef {
                                        child,
                                        computer,
                                        here,
                                        agent,
                                        model,
                                        effort,
                                        swapped_from,
                                    }),
                                    ..step(asked, By::Spawned)
                                });
                            }
                            Item::Todos { items } => {
                                timeline.steps.push(Step { todos: items, ..step(String::new(), By::Todos) });
                            }
                            Item::Proposal { text } => timeline.steps.push(step(text, By::Proposal)),
                            Item::Picture { file, step: of } => {
                                timeline.steps.push(Step {
                                    files: vec![file.clone()],
                                    detail: of.map(|id| icebow_proto::StepDetail { id, ..Default::default() }),
                                    ..step(file.name, By::Picture)
                                });
                            }
                            Item::Message { text, turn } => {
                                timeline.steps.push(step(text.clone(), By::Answer));
                                emit(&self.hear, Update::Message { session: session.clone(), text, turn });
                            }
                            Item::Point { of, point } => {
                                let said =
                                    timeline.steps.iter_mut().find(|step| step.seq == of && step.by == By::Person);
                                let Some(said) = said else { continue };
                                said.point = Some(point);
                            }
                            Item::Rewound { to } => timeline.steps.retain(|step| step.seq < to),
                            Item::Compacted { id, status, trigger, before_tokens, after_tokens, summary, error } => {
                                let label = compaction_label(status, before_tokens, after_tokens, error.as_deref());
                                let info = CompactionRef {
                                    id: id.clone(),
                                    status,
                                    trigger,
                                    before_tokens,
                                    after_tokens,
                                    summary,
                                    error,
                                };
                                if let Some(existing) =
                                    timeline.steps.iter_mut().find(|s| s.compacted.as_ref().is_some_and(|c| c.id == id))
                                {
                                    existing.text = label;
                                    existing.compacted = Some(info);
                                    existing.at = at;
                                } else {
                                    timeline.steps.push(Step { compacted: Some(info), ..step(label, By::Compacted) });
                                }
                            }
                            Item::CompletionReview { answer, accepted } => {
                                timeline.steps.push(step(String::new(), By::CompletionReview { answer, accepted }));
                            }
                            Item::Unknown => continue,
                        }
                        if !timeline.replaying {
                            timeline.synced = true;
                            emit(&self.hear, Update::Steps { session, steps: timeline.steps.clone() });
                        }
                    }
                }
                Frame::Saying { session, text } => emit(&self.hear, Update::Saying { session, text }),
                Frame::Busy { session, text } => emit(&self.hear, Update::Busy { session, text }),
                Frame::Res { id, answer } => self.answered(id, answer),
                Frame::Settings(settings) => emit(&self.hear, Update::Settings(settings)),
                Frame::Reach { reach } => self.moved(&reach),
                Frame::Asking { asking, at_computer } => emit(&self.hear, Update::Asking { asking, at_computer }),
                Frame::Activity(activity) => emit(&self.hear, Update::Activity(activity)),
                Frame::Output { terminal, data, fresh } => {
                    emit(&self.hear, Update::Output { terminal, data: data.0, fresh })
                }
                Frame::Copied { terminal, text } => emit(&self.hear, Update::Copied { terminal, text }),
                Frame::Terminals { terminals } => emit(&self.hear, Update::Terminals(terminals)),
                Frame::Simulators { simulators } => emit(&self.hear, Update::Simulators(simulators)),
                Frame::Canvas { canvas } => emit(&self.hear, Update::Canvas(canvas)),
                Frame::CanvasRemoved { scope, producer, id } => {
                    emit(&self.hear, Update::CanvasRemoved { scope, producer, id })
                }
                Frame::PreviewCommand { request_id, session, command } => {
                    emit(&self.hear, Update::PreviewCommand { request_id, session, command })
                }
                Frame::RexList(list) => emit(&self.hear, Update::RexList(list)),
                Frame::RexPane(pane) => emit(&self.hear, Update::RexPane(pane)),
                Frame::RexOutput { host_id, session_id, block_id, data, fresh, nonce } => {
                    emit(&self.hear, Update::RexOutput { host_id, session_id, block_id, data: data.0, fresh, nonce })
                }
                Frame::RexError { host_id, session_id, block_id, error } => {
                    emit(&self.hear, Update::RexError { host_id, session_id, block_id, error })
                }
                Frame::Team(snapshot) => emit(&self.hear, Update::Team(snapshot)),
                Frame::BoardPost { root, post } => emit(&self.hear, Update::BoardPost { root, post }),
                Frame::PluginHaptic(command) => emit(&self.hear, Update::PluginHaptic(command)),
                Frame::Bye { reason } => return Err(reason),
                Frame::Hello(_) | Frame::Req { .. } => {}
            }
        }
    }

    /// Points the pictures of `detail` where this device reaches them; one it cannot reach keeps
    /// the address it is written with.
    fn reach_pictures(&mut self, detail: &mut icebow_proto::GitHubDetail) {
        detail.pictures_mut().retain(|_, address| match self.result_address(address) {
            Some(reached) => {
                *address = reached;
                true
            }
            None => false,
        });
    }

    fn result_address(&mut self, address: &str) -> Option<String> {
        let resolve = || {
            let (port, path) = address.strip_prefix("http://127.0.0.1:")?.split_once('/')?;
            if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
                return None;
            }
            let port = port.parse().ok()?;
            let port = match &self.host {
                Host::Here(_) => port,
                Host::Linked { .. } => self.shared.doors.to(port).ok()?,
            };
            Some(format!("http://127.0.0.1:{port}/{path}"))
        };
        let reached = resolve();
        if reached.is_none() {
            emit(
                &self.hear,
                Update::Refused("Could not open a connection to this result. Try opening it again.".into()),
            );
        }
        reached
    }

    fn answered(&mut self, id: u64, answer: Answer) {
        let Some(asked) = self.shared.answered(id) else { return };
        if matches!(asked.asking, Asking::Said) {
            self.shared.outbox.answered(id);
        }
        if let Asking::Reply(reply) = asked.asking {
            let outcome = match answer {
                Answer::Ok(value) => Ok(value),
                Answer::Error(why) => Err(why),
            };
            let _ = reply.send(outcome);
            return;
        }
        match answer {
            Answer::Ok(value) => {
                if matches!(asked.asking, Asking::Subscribe) {
                    if let Some(synced) = &self.subscribe_synced {
                        synced.store(true, Ordering::Release);
                    }
                    self.shared.subscribe_synced.store(true, Ordering::Release);
                    self.shared.notify_watchdog();
                    return;
                }
                if let Asking::Watch(session) = asked.asking {
                    let timeline = self.timelines.entry(session.clone()).or_default();
                    if !timeline.synced {
                        timeline.synced = true;
                        emit(&self.hear, Update::Steps { session, steps: timeline.steps.clone() });
                    }
                    return;
                }
                if let Asking::PluginCall { scope, plugin, canvas, call_id } = asked.asking {
                    let result = value.get("result").cloned().unwrap_or(serde_json::Value::Null);
                    emit(&self.hear, Update::PluginAnswered { scope, plugin, canvas, call_id, result: Ok(result) });
                    return;
                }
                if matches!(asked.asking, Asking::Said) {
                    emit(&self.hear, Update::Taken(Said(id)));
                }
                if let Some(session) = value.get("session").and_then(|session| session.as_str()) {
                    let session = SessionId(session.to_owned());
                    self.shared.watch(&session);
                    emit(&self.hear, Update::Started(session.clone()));
                    let (turn, held) = (value["turn"].as_u64(), value["held"].as_str().map(str::to_owned));
                    if turn.is_some() || held.is_some() {
                        emit(
                            &self.hear,
                            Update::Sent { session, turn, held, tracks_delivery: value["tracks_delivery"] == true },
                        );
                    }
                }
                if let Some(of) = value["of"].as_str()
                    && value.get("openers").is_some()
                {
                    let openers = serde_json::from_value(value["openers"].clone()).unwrap_or_default();
                    let opener = value["opener"].as_str().map(str::to_owned);
                    emit(&self.hear, Update::Opened { session: SessionId(of.to_owned()), openers, opener });
                }
                if let Ok(shell) = serde_json::from_value::<Shell>(value["terminal"].clone()) {
                    self.shared.follow(&shell.id, true);
                    let tag = value["tag"].as_str().map(str::to_owned);
                    emit(&self.hear, Update::TerminalOpened { shell, tag });
                }
                if let Ok(terminals) = serde_json::from_value(value["terminals"].clone()) {
                    emit(&self.hear, Update::Terminals(terminals));
                }
                if let Ok(devices) = serde_json::from_value(value["devices"].clone()) {
                    emit(&self.hear, Update::Devices(devices));
                }
                let code = value["code"].as_str().and_then(Code::parse);
                let long = value["long"].as_str().and_then(|long| Given::parse(long).ok());
                if let (Some(code), Some(Given::Far(long))) = (code, long) {
                    emit(&self.hear, Update::Invited(Invitation { code, long }));
                }
                if let Some(pushes) = value["pushes"].as_bool() {
                    emit(&self.hear, Update::Pushes(pushes));
                }
                if let Some(relays) = value["relays"].as_str() {
                    emit(&self.hear, Update::Relays(relays.to_owned()));
                }
                if let Ok(settings) = serde_json::from_value(value["settings"].clone()) {
                    emit(&self.hear, Update::Settings(Box::new(settings)));
                }
                if let Some(plugins) = value.get("plugins")
                    && let Ok(plugins) = serde_json::from_value(plugins.clone())
                {
                    emit(&self.hear, Update::Plugins(plugins));
                }
                if let Some(preview) = value.get("preview")
                    && let Ok(preview) = serde_json::from_value(preview.clone())
                {
                    emit(&self.hear, Update::PluginUpdatePreview(Box::new(preview)));
                }
                if let Some(source_items) = value.get("source_items")
                    && let (Some(prefix), Some(query), Ok(items)) = (
                        value["prefix"].as_str(),
                        value["query"].as_str(),
                        serde_json::from_value(source_items.clone()),
                    )
                {
                    emit(
                        &self.hear,
                        Update::PluginSourceItems { prefix: prefix.to_owned(), query: query.to_owned(), items },
                    );
                }
                if let Ok(permissions) = serde_json::from_value(value["permissions"].clone()) {
                    emit(&self.hear, Update::Permissions(permissions));
                }
                if let (Ok(host), Ok(reach)) =
                    (serde_json::from_value(value["host"].clone()), serde_json::from_value(value["reach"].clone()))
                {
                    emit(&self.hear, Update::Reach { host, reach, name: value["name"].as_str().map(str::to_owned) });
                }
                if let Ok(screen) = serde_json::from_value(value["screen"].clone()) {
                    emit(&self.hear, Update::Joined { screen, name: value["name"].as_str().map(str::to_owned) });
                }
                if let (Some(by), Some(from), Ok(files)) =
                    (value["by"].as_str(), value["from"].as_str(), serde_json::from_value(value["attached"].clone()))
                    && let Some(from) = self.result_address(from)
                {
                    emit(&self.hear, Update::Attached { session: SessionId(by.to_owned()), from, files });
                }
                if let Some(team) = value.get("team")
                    && let Ok(team) = serde_json::from_value(team.clone())
                {
                    emit(&self.hear, Update::Team(Box::new(team)));
                }
                if let Some(patched) = value.get("patched")
                    && let Ok(patched) = serde_json::from_value(patched.clone())
                {
                    emit(&self.hear, Update::Patched(Box::new(patched)));
                }
                if let Some(found) = value.get("found")
                    && let Ok(found) = serde_json::from_value(found.clone())
                {
                    emit(&self.hear, Update::Found(found));
                }
                if let Some(listing) = value.get("listing")
                    && let Ok(listing) = serde_json::from_value(listing.clone())
                {
                    emit(&self.hear, Update::Folders(listing));
                }
                if let Some(listing) = value.get("files_listing")
                    && let Ok(listing) = serde_json::from_value(listing.clone())
                {
                    emit(&self.hear, Update::BrowsedFiles(listing));
                }
                if matches!(asked.asking, Asking::RexList)
                    && let Ok(list) = serde_json::from_value(value.clone())
                {
                    emit(&self.hear, Update::RexList(Box::new(list)));
                }
                if matches!(asked.asking, Asking::RexRead)
                    && let Ok(pane) = serde_json::from_value(value.clone())
                {
                    emit(&self.hear, Update::RexRead(Box::new(pane)));
                }
                if matches!(asked.asking, Asking::RexSend)
                    && let Ok(sent) = serde_json::from_value(value.clone())
                {
                    emit(&self.hear, Update::RexSent(Box::new(sent)));
                }
                if matches!(asked.asking, Asking::RexStart)
                    && let Ok(started) = serde_json::from_value(value.clone())
                {
                    emit(&self.hear, Update::RexStarted(Box::new(started)));
                }
                if matches!(asked.asking, Asking::RexAddPane)
                    && let Ok(added) = serde_json::from_value(value.clone())
                {
                    emit(&self.hear, Update::RexPaneAdded(Box::new(added)));
                }
                if matches!(asked.asking, Asking::RexClosePane) {
                    let host_id = value["host_id"].as_str().unwrap_or_default().to_owned();
                    let session_id = value["session_id"].as_str().unwrap_or_default().to_owned();
                    let block_id = value["block_id"].as_str().unwrap_or_default().to_owned();
                    if !session_id.is_empty() && !block_id.is_empty() {
                        emit(&self.hear, Update::RexPaneClosed { host_id, session_id, block_id });
                    }
                }
                if matches!(asked.asking, Asking::RexRenameSession) {
                    let host_id = value["host_id"].as_str().unwrap_or_default().to_owned();
                    let session_id = value["session_id"].as_str().unwrap_or_default().to_owned();
                    let label = value["label"].as_str().unwrap_or_default().to_owned();
                    if !session_id.is_empty() {
                        emit(&self.hear, Update::RexSessionRenamed { host_id, session_id, label });
                    }
                }
                if matches!(asked.asking, Asking::RexDeleteSession) {
                    let host_id = value["host_id"].as_str().unwrap_or_default().to_owned();
                    let session_id = value["session_id"].as_str().unwrap_or_default().to_owned();
                    if !session_id.is_empty() {
                        emit(&self.hear, Update::RexSessionDeleted { host_id, session_id });
                    }
                }
                if let Some(peers) = value.get("peers")
                    && let Ok(peers) = serde_json::from_value(peers.clone())
                {
                    emit(&self.hear, Update::RexTailnetPeers(peers));
                }
                if let Some(kept) = value.get("kept")
                    && let Ok(kept) = serde_json::from_value(kept.clone())
                {
                    emit(&self.hear, Update::Kept(kept));
                }
                if let Some(branches) = value.get("branches")
                    && let Ok(branches) = serde_json::from_value(branches.clone())
                {
                    emit(&self.hear, Update::Branches(branches));
                }
                if let Some(list) = value.get("list")
                    && let Ok(list) = serde_json::from_value(list.clone())
                {
                    emit(&self.hear, Update::GitHubList(Box::new(list)));
                }
                if let Some(detail) = value.get("detail")
                    && let Ok(mut detail) = serde_json::from_value(detail.clone())
                {
                    self.reach_pictures(&mut detail);
                    emit(&self.hear, Update::GitHubDetail(Box::new(detail)));
                }
                if let Some(acted) = value.get("acted")
                    && let Ok(mut acted) = serde_json::from_value(acted.clone())
                {
                    self.reach_pictures(&mut acted);
                    emit(&self.hear, Update::GitHubActed(Box::new(acted)));
                }
                let check_log = &value["check_log"];
                if let (Some(commit), Some(check), Some(log)) =
                    (check_log["commit"].as_str(), check_log["check"].as_str(), check_log["log"].as_str())
                {
                    if check_log["url"].is_null() {
                        emit(&self.hear, Update::Refused("Update the host to load logs for this check.".into()));
                        return;
                    }
                    emit(
                        &self.hear,
                        Update::GitHubCheckLog {
                            commit: commit.to_owned(),
                            check: check.to_owned(),
                            url: check_log["url"].as_str().unwrap_or_default().to_owned(),
                            log: log.to_owned(),
                        },
                    );
                }
                let pull_files = &value["pull_files"];
                if let (Some(repo), Some(number), Ok(files)) = (
                    pull_files["repo"].as_str(),
                    pull_files["number"].as_u64(),
                    serde_json::from_value(pull_files["files"].clone()),
                ) {
                    if pull_files["head"].is_null() {
                        emit(&self.hear, Update::Refused("Update the host to load files for this revision.".into()));
                        return;
                    }
                    emit(
                        &self.hear,
                        Update::GitHubPullFiles {
                            repo: repo.to_owned(),
                            number,
                            head: pull_files["head"].as_str().unwrap_or_default().to_owned(),
                            files,
                        },
                    );
                }
                if let Some(invoked) = value.get("sidecar_invoked")
                    && let (Some(parent), Some(child), Some(agent), Some(handle)) = (
                        invoked["parent"].as_str(),
                        invoked["child"].as_str(),
                        invoked["agent"].as_str(),
                        invoked["handle"].as_str(),
                    )
                {
                    let host =
                        invoked["host"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| HostId(s.to_owned()));
                    emit(
                        &self.hear,
                        Update::SidecarInvoked {
                            parent: SessionId(parent.to_owned()),
                            child: SessionId(child.to_owned()),
                            host,
                            agent: agent.to_owned(),
                            handle: handle.to_owned(),
                        },
                    );
                }
                if let Ok(computers) = serde_json::from_value(value["computers"].clone()) {
                    emit(&self.hear, Update::Computers(computers));
                }
                if let Ok(picture) = serde_json::from_value(value["picture"].clone()) {
                    emit(&self.hear, Update::Picture(Box::new(picture)));
                } else if matches!(asked.asking, Asking::Look) && value["unchanged"] == true {
                    emit(&self.hear, Update::PictureUnchanged { clipboard_seq: value["clipboard_seq"].as_u64() });
                }
                if let Some(clipboard) = value.get("clipboard")
                    && let Ok(content) = serde_json::from_value::<icebow_proto::ClipboardContent>(clipboard.clone())
                {
                    emit(&self.hear, Update::RemoteClipboard(content));
                }
                if let Ok(picture) = serde_json::from_value(value["simulator_picture"].clone()) {
                    emit(&self.hear, Update::SimulatorPicture(Box::new(picture)));
                }
                let printed = &value["printed"];
                if let (Some(session), Some(task), Some(text)) =
                    (printed["session"].as_str(), printed["task"].as_str(), printed["text"].as_str())
                {
                    let (session, task, text) = (SessionId(session.to_owned()), task.to_owned(), text.to_owned());
                    let (cut, unseen) = (printed["cut"] == true, printed["unseen"] == true);
                    emit(&self.hear, Update::Printed(Printed { session, task, text, cut, unseen }));
                }
                if let (Some(by), Some(from), Ok(files)) =
                    (value["by"].as_str(), value["from"].as_str(), serde_json::from_value(value["handed"].clone()))
                    && let Some(from) = self.result_address(from)
                {
                    emit(&self.hear, Update::Files { session: SessionId(by.to_owned()), from, files });
                }
                if matches!(asked.asking, Asking::JobFiles) {
                    if let (Some(job), Some(from), Ok(files)) =
                        (value["job"].as_str(), value["from"].as_str(), serde_json::from_value(value["handed"].clone()))
                        && let Some(from) = self.result_address(from)
                    {
                        emit(&self.hear, Update::JobFiles { job: icebow_proto::JobId(job.to_owned()), from, files });
                    }
                } else if (matches!(asked.asking, Asking::StartJob) || value.get("handed").is_none())
                    && let Some(job) = value["job"].as_str()
                {
                    emit(&self.hear, Update::JobStarted(icebow_proto::JobId(job.to_owned())));
                }
                if let Asking::ForgeRepos { search_remote } = asked.asking
                    && let Some(repos) = value.get("repos")
                    && let Ok(response) = serde_json::from_value::<icebow_proto::ForgeReposResponse>(repos.clone())
                {
                    emit(&self.hear, Update::ForgeRepos { search_remote, response: Box::new(response) });
                    return;
                }
                if let Asking::ManagedProjectStatus(project) = asked.asking
                    && let Some(status) = value.get("status")
                    && let Ok(status) = serde_json::from_value::<icebow_proto::ManagedProjectStatus>(status.clone())
                {
                    emit(&self.hear, Update::ManagedProjectStatus { project, status });
                    return;
                }
                if let Some(status) = value.get("status")
                    && let Ok(status) = serde_json::from_value::<icebow_proto::JobStatus>(status.clone())
                {
                    emit(&self.hear, Update::JobStatus(Box::new(status)));
                }
                if let (Some(of), Some(file)) = (value["of"].as_str(), value.get("file"))
                    && let Ok(file) = serde_json::from_value(file.clone())
                {
                    let from = value["from"].as_str().and_then(|from| self.result_address(from));
                    emit(
                        &self.hear,
                        Update::FileRead { session: SessionId(of.to_owned()), file: Box::new(file), from },
                    );
                }
                if let (Some(of), Some(artifacts)) = (value["of"].as_str(), value.get("artifacts"))
                    && let Ok(artifacts) = serde_json::from_value(artifacts.clone())
                {
                    emit(&self.hear, Update::Artifacts { session: SessionId(of.to_owned()), artifacts });
                }
            }
            Answer::Error(_) if matches!(asked.asking, Asking::Subscribe) => {
                self.shared.hang_up(true);
            }
            Answer::Error(why) if matches!(asked.asking, Asking::Said) => {
                emit(&self.hear, Update::Unsent { said: Said(id), why })
            }
            Answer::Error(_) if matches!(asked.asking, Asking::Push) => emit(&self.hear, Update::Pushes(false)),
            Answer::Error(_) if matches!(asked.asking, Asking::Watch(_)) => {
                if let Asking::Watch(session) = asked.asking {
                    self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).retain(|s| *s != session);
                }
            }
            Answer::Error(why) if matches!(asked.asking, Asking::Look) => emit(&self.hear, Update::PictureRefused(why)),
            Answer::Error(why) if matches!(asked.asking, Asking::OpenTerminal { .. }) => {
                if let Asking::OpenTerminal { tag } = asked.asking {
                    emit(&self.hear, Update::TerminalFailed { tag, why });
                }
            }
            Answer::Error(why) => match asked.asking {
                Asking::PluginCall { scope, plugin, canvas, call_id } => {
                    emit(&self.hear, Update::PluginAnswered { scope, plugin, canvas, call_id, result: Err(why) });
                }
                Asking::ForgeRepos { search_remote } => {
                    emit(&self.hear, Update::ForgeReposFailed { search_remote, why });
                }
                Asking::ManagedProjectStatus(project) | Asking::RemoveManagedProject(project) => {
                    emit(&self.hear, Update::ManagedProjectFailed { project, why });
                }
                _ => emit(&self.hear, Update::Refused(why)),
            },
        }
    }
}

const MAX_EVENT: usize = 64 * 1024 * 1024;

pub(crate) fn next(stream: &mut dyn Read, reader: &mut Reader) -> Result<Frame, String> {
    let mut response = String::new();
    let mut event = String::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(value) = reader.next_frame().map_err(|e| e.to_string())? {
            match serde_json::from_value(value) {
                Ok(Frame::ResponsePart { text, last }) if event.is_empty() => {
                    if response.len().saturating_add(text.len()) > MAX_EVENT {
                        return Err("A paged response from the host is too large.".into());
                    }
                    response.push_str(&text);
                    if last {
                        return match serde_json::from_str(&response) {
                            Ok(frame @ Frame::Res { .. }) => Ok(frame),
                            _ => Err("Invalid paged response from the host.".into()),
                        };
                    }
                }
                _ if !response.is_empty() => return Err("The host interrupted a paged response.".into()),
                Ok(Frame::EventPart { text, last }) => {
                    if event.len().saturating_add(text.len()) > MAX_EVENT {
                        return Err("A paged event from the host is too large.".into());
                    }
                    event.push_str(&text);
                    if last {
                        return serde_json::from_str(&event).map(Frame::Event).map_err(|e| e.to_string());
                    }
                }
                _ if !event.is_empty() => return Err("The host interrupted a paged event.".into()),
                Ok(frame) => return Ok(frame),
                Err(_) => {}
            }
            continue;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return Err("The connection to the host was lost.".into()),
            Ok(n) => reader.feed(&chunk[..n]),
        }
    }
}

#[path = "steps.rs"]
mod steps;
use steps::apply_step;

#[cfg(test)]
#[path = "step_tests.rs"]
mod step_tests;

#[cfg(all(test, unix))]
#[path = "client_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "said_tests.rs"]
mod said_tests;
