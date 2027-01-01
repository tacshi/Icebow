mod frames;
mod heard;
mod patience;
mod steps;
#[cfg(not(target_arch = "wasm32"))]
mod threads;
#[cfg(target_arch = "wasm32")]
mod web;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use icebow_link::{DialCancel, Doors, Invitation, PortProbe};
#[cfg(test)]
use icebow_proto::Answer;
use icebow_proto::{
    Call, CanvasScope, CompactMode, Frame, HostId, ProjectId, Seq, SessionId, TerminalId, try_encode_wire,
};

pub(crate) use self::frames::next;
use self::patience::{WatchdogConfig, retry_backoff};
#[cfg(not(target_arch = "wasm32"))]
use self::threads::{Reply, Says, answer, ask, awake, result_at, start};
#[cfg(target_arch = "wasm32")]
use self::web::{Reply, Says, answer, ask, awake, result_at, start};
use crate::{
    link::{ForgeItem, Link, Printed, Said, Step, Update},
    outbox::Outbox,
    sessions::Sessions,
};

const MAX_WATCHED: usize = 96;

pub(crate) const VERSIONS: &str = "This app and this host speak different versions of Icebow. Update the older one.";
const UNANSWERED: &str = "The connection to the host was lost before it answered.";
const NOT_OPEN: &str = "The connection to the host is not open.";
const NO_ANSWER: &str = "The other computer did not answer.";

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
    send: Option<Says>,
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
    /// JSON-RPC id of the latest `Call::ReadFile` sent on this client, so superseded responses
    /// (including out-of-order A → B → A replies) are dropped before reaching `Host`.
    latest_read_file_id: AtomicU64,
    /// What the person said that the host has not answered, kept across connections.
    outbox: Outbox,
    /// Whether the host of the current connection takes what is said with a `once` key at most once.
    said_once: AtomicBool,
    /// Whether the host of the current connection asks apps for their settings.
    asks_apps: AtomicBool,
    /// Whether this client is an app that answers when it is asked.
    is_app: AtomicBool,
    /// Emit O(1) incremental `SessionUpdated`/`SessionGone`/`StepDelta` updates after initial snapshots/replays.
    incremental: AtomicBool,
    closed: AtomicBool,
    doors: Doors,
    heard: AtomicU64,
    // A page watches its connection where it reads it (`web`): these are of the thread that does elsewhere.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    read_activity: Arc<AtomicU64>,
    conn_gen: AtomicU64,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    probing_gen: AtomicU64,
    again: AtomicBool,
    compress: AtomicBool,
    light_errand: AtomicBool,
    team_tasks: AtomicBool,
    team_start: AtomicBool,
    detached_start: AtomicBool,
    background: AtomicBool,
    wake_lock: Mutex<u64>,
    wake_cv: Condvar,
    #[cfg(target_arch = "wasm32")]
    woken: tokio::sync::Notify,
    /// Asks a page's connection whether its host is still there.
    #[cfg(target_arch = "wasm32")]
    looks: tokio::sync::Notify,
    wd_lock: Mutex<u64>,
    wd_cv: Condvar,
    /// Number of active keepalive / `look_again` probe waiters that need immediate wakeup on read.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    watchdog_probing: AtomicU64,
    dial_cancel: Mutex<Option<DialCancel>>,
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
    /// It carries what the person said (`follow_up` is true when targeting an existing session).
    Said {
        follow_up: bool,
    },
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
    /// How a session's repositories stand, asked for by the app itself: no one waits for it.
    GitStatus(SessionId),
    /// Something the person does to one of a session's repositories.
    GitAct(SessionId),
    /// The team led by a session, read by the app itself.
    TeamRead(SessionId),
    /// The person's answer to what a session asks.
    Answer {
        session: SessionId,
        request: String,
    },
    /// Something the person does to a pull request or issue.
    ForgeAct(ForgeItem),
    /// A list of pull requests or issues, by the call that asked for it.
    GitHubList(Box<Call>),
    Look,
    RexList,
    RexRead,
    RexSend,
    RexStart,
    RexAddPane {
        host: String,
        session: String,
    },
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
    Reply(Reply),
    /// Opens a terminal (`Call::OpenTerminal`, `Call::Run`, `Call::SignIn`) tagged for a pane so
    /// host-side failures surface on that pane instead of leaving it stuck on `"Starting…"`.
    OpenTerminal {
        tag: Option<String>,
    },
    /// Reads a linked file of `session`; remembers the exact requested `path` so replies can be
    /// correlated even when the host remaps origin paths into a session worktree or symlink target.
    ReadFile {
        session: SessionId,
        path: String,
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
            Err(std::sync::mpsc::TrySendError::Full(_)) => false,
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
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

    fn say_is_app(&self) {
        if self.is_app.load(Ordering::Relaxed) && self.asks_apps.load(Ordering::Relaxed) {
            self.act(Call::AppOpened {});
        }
    }

    fn act(&self, call: Call) -> bool {
        let asking = match &call {
            Call::Push { .. } | Call::Unpush {} => Asking::Push,
            Call::JobFiles { .. } => Asking::JobFiles,
            Call::StartJob { .. } => Asking::StartJob,
            Call::ForgeRepos { search_remote, .. } => Asking::ForgeRepos { search_remote: *search_remote },
            Call::ManagedProjectStatus { project } => Asking::ManagedProjectStatus(project.clone()),
            Call::RemoveManagedProject { project, .. } => Asking::RemoveManagedProject(project.clone()),
            Call::GitStatus { session } => Asking::GitStatus(session.clone()),
            Call::GitAct { session, .. } => Asking::GitAct(session.clone()),
            Call::GitHubList { .. } => Asking::GitHubList(Box::new(call.clone())),
            Call::TeamRead { session, .. } => Asking::TeamRead(session.clone()),
            Call::Choose { session, request, .. } | Call::Reply { session, request, .. } => {
                Asking::Answer { session: session.clone(), request: request.clone() }
            }
            Call::Look { .. } => Asking::Look,
            Call::RexList { .. } => Asking::RexList,
            Call::RexRead { .. } => Asking::RexRead,
            Call::RexSend { .. } => Asking::RexSend,
            Call::RexStart { .. } => Asking::RexStart,
            Call::RexAddPane { host, session, .. } => {
                Asking::RexAddPane { host: host.clone(), session: session.clone() }
            }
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
            Call::ReadFile { session, path } => Asking::ReadFile { session: session.clone(), path: path.clone() },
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
        if matches!(asking, Asking::ReadFile { .. }) {
            self.latest_read_file_id.store(id, Ordering::Release);
        }
        pending.push(Asked { id, asking });
        true
    }

    /// Gives the host the kept message `id`, or every kept one when none, that was not given on
    /// the current connection yet; what cannot be given waits for the next connection.
    fn give_said(&self, id: Option<u64>) {
        let takes_once = self.said_once.load(Ordering::Relaxed);
        self.outbox.give(id, takes_once, |id, call| {
            let follow_up = matches!(&call, Call::Send(saying) if saying.session.is_some());
            self.awaited_as(id, call, Asking::Said { follow_up })
        });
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

    fn is_watched(&self, session: &SessionId) -> bool {
        self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().any(|s| s == session)
    }

    fn watch(&self, session: &SessionId) -> bool {
        let mut evicted = Vec::new();
        let mut watched = self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = watched.iter().position(|s| s == session) {
            let kept = watched.remove(pos);
            watched.push(kept);
            return true;
        }
        while watched.len() >= MAX_WATCHED {
            evicted.push(watched.remove(0));
        }
        watched.push(session.clone());
        drop(watched);
        for old in evicted {
            self.cursors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&old);
            let _ = self.ask(Call::Unwatch { session: old });
        }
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

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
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

    /// Ends the wait for the next try.
    fn wake(&self) {
        {
            let mut epoch = self.wake_lock.lock().unwrap_or_else(|p| p.into_inner());
            *epoch = epoch.wrapping_add(1);
        }
        self.wake_cv.notify_all();
        #[cfg(target_arch = "wasm32")]
        self.woken.notify_one();
    }

    fn wake_keeper(&self, cancel_dial: bool) {
        if cancel_dial {
            self.again.store(true, Ordering::Relaxed);
            if let Some(cancel) = self.dial_cancel.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                cancel.cancel();
            }
        }
        self.wake();
        self.notify_watchdog();
    }

    /// Probes whether the current connection is alive. When `resync` is set on a synced full-UI
    /// subscription, sends an idempotent `Call::Subscribe { cursor }` plus a `Call::Watch` for the
    /// most-recently-focused session so any shell or timeline updates missed while suspended catch
    /// up immediately even if the underlying socket survived.
    fn probe_connection(&self, resync: bool) -> BestEffortSend {
        if resync && self.subscribe_full.load(Ordering::Acquire) && self.subscribe_synced.load(Ordering::Acquire) {
            let cursor = *self.shell_cursor.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            match self.awaited_best_effort(Call::Subscribe { cursor }, Asking::Subscribe) {
                BestEffortSend::Sent => {}
                other => return other,
            }
            let active = self.watched.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).last().cloned();
            if let Some(session) = active {
                let cursor =
                    self.cursors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&session).copied();
                let _ =
                    self.awaited_best_effort(Call::Watch { session: session.clone(), cursor }, Asking::Watch(session));
            }
            return BestEffortSend::Sent;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.ask_with_id_best_effort(id, Call::Devices {})
    }
}

pub struct Client {
    host: Host,
    shared: Arc<Shared>,
}

impl Client {
    pub fn connect(host: Host, hear: impl FnMut(Update) + Send + 'static) -> Self {
        Self::connect_inner(host, SubscribeMode::Full, false, hear)
    }

    /// Connects in full subscription mode, emitting O(1) incremental `SessionUpdated`,
    /// `SessionGone`, and `StepDelta` updates after initial snapshots and replays.
    pub fn connect_incremental(host: Host, hear: impl FnMut(Update) + Send + 'static) -> Self {
        Self::connect_inner(host, SubscribeMode::Full, true, hear)
    }

    pub fn connect_with(host: Host, subscribe: SubscribeMode, hear: impl FnMut(Update) + Send + 'static) -> Self {
        Self::connect_inner(host, subscribe, false, hear)
    }

    fn connect_inner(
        host: Host,
        subscribe: SubscribeMode,
        incremental: bool,
        hear: impl FnMut(Update) + Send + 'static,
    ) -> Self {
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
            latest_read_file_id: AtomicU64::new(0),
            outbox: Outbox::default(),
            said_once: AtomicBool::new(false),
            asks_apps: AtomicBool::new(false),
            is_app: AtomicBool::new(false),
            incremental: AtomicBool::new(incremental),
            closed: AtomicBool::new(false),
            #[cfg_attr(target_arch = "wasm32", allow(clippy::default_constructed_unit_structs))]
            doors: Doors::default(),
            heard: AtomicU64::new(0),
            read_activity: Arc::new(AtomicU64::new(0)),
            conn_gen: AtomicU64::new(1),
            probing_gen: AtomicU64::new(0),
            again: AtomicBool::new(false),
            compress: AtomicBool::new(false),
            light_errand: AtomicBool::new(false),
            team_tasks: AtomicBool::new(false),
            team_start: AtomicBool::new(false),
            detached_start: AtomicBool::new(false),
            background: AtomicBool::new(false),
            wake_lock: Mutex::new(0),
            wake_cv: Condvar::new(),
            #[cfg(target_arch = "wasm32")]
            woken: tokio::sync::Notify::new(),
            #[cfg(target_arch = "wasm32")]
            looks: tokio::sync::Notify::new(),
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
        start(keeper);
        Self { host, shared }
    }

    /// Says that this is an app with settings of its own, now and on each new connection. The host may
    /// ask it for them from then on: each [`Update::App`] is to be answered with `Call::AppAnswer`.
    pub fn answers_as_app(&self) {
        self.shared.is_app.store(true, Ordering::Relaxed);
        self.shared.say_is_app();
    }

    /// Whether the connected peer advertised lightweight errand RPCs (`host.overview`,
    /// `host.brief_settings`, `shell.subscribe_light`) in its `Hello` handshake.
    pub fn supports_light_errand(&self) -> bool {
        self.shared.light_errand.load(Ordering::Relaxed)
    }

    /// Whether the sessions of the connected host can change their team's tasks.
    pub fn supports_team_tasks(&self) -> bool {
        self.shared.team_tasks.load(Ordering::Relaxed)
    }

    /// Whether the connected host supports starting sessions in Team mode (`Saying.team`).
    pub fn supports_team_start(&self) -> bool {
        self.shared.team_start.load(Ordering::Relaxed)
    }

    /// Whether the connected host supports detached agent-started sessions (`Saying.started_by`).
    pub fn supports_detached_start(&self) -> bool {
        self.shared.detached_start.load(Ordering::Relaxed)
    }

    pub fn pair(&self, code: &str) {
        *self.shared.code.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(code.trim().to_owned());
        self.shared.wake();
    }

    /// Asks `call`, which does something to `item`. [`Update::GitHubActed`] says how it went and to
    /// which, so several may be asked for at once.
    pub fn act_on(&self, item: ForgeItem, call: Call) -> bool {
        self.shared.awaited(call, Asking::ForgeAct(item)).is_some()
    }

    pub fn ask(&self, call: Call) -> bool {
        match call {
            Call::Subscribe { .. } | Call::SubscribeLight { .. } => false,
            Call::Watch { session, .. } => self.shared.watch(&session),
            Call::SettleHelper { .. } | Call::InFront {} | Call::Draft { .. } | Call::SpeechSound { .. } => {
                self.shared.ask(call)
            }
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
        self.say_with(call, |_| {})
    }

    /// Like [`Client::say`], running `before_send` with the allocated [`Said`] token before the
    /// message is placed in the outbox or transmitted so callers can register tracking state
    /// without racing fast responses or connection drops.
    pub fn say_with(&self, call: Call, before_send: impl FnOnce(Said)) -> Option<Said> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return None;
        }
        let id = self.shared.next_id.fetch_add(1, Ordering::Relaxed);
        let token = Said(id);
        before_send(token);
        self.shared.outbox.keep(id, call);
        self.shared.give_said(Some(id));
        Some(token)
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
        awake(self.shared.clone());
    }

    /// Tells the client whether the host UI is currently backgrounded so reconnect backoff and
    /// idle keepalives relax while backgrounded and snap back to responsive timing on foreground.
    pub fn set_background(&self, background: bool) {
        let was = self.shared.background.swap(background, Ordering::AcqRel);
        if was != background {
            self.shared.notify_watchdog();
            if !background {
                // Returning to foreground: interrupt any long background retry backoff.
                self.shared.wake();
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
    /// Sends `call`, and stops this thread until its answer.
    pub fn ask(&self, call: Call, timeout: Duration) -> Result<serde_json::Value, String> {
        ask(&self.0, call, timeout)
    }

    /// Sends `call`, and gives its answer without stopping anything meanwhile.
    pub async fn answer(&self, call: Call, timeout: Duration) -> Result<serde_json::Value, String> {
        answer(self.0.clone(), call, timeout).await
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

/// What a keeper does once a connection ended.
enum Next {
    Closed,
    Again,
    After(Duration),
}

impl Keeper {
    /// Tells of `link`, how a connection ended, and when to try again. `heard` is how many had come about
    /// before it, and `failures` counts those since that did not.
    fn ended(&mut self, link: Link, heard: u64, failures: &mut u32) -> Next {
        let connected = self.shared.heard.load(Ordering::Relaxed) != heard;
        *failures = if connected { 0 } else { failures.saturating_add(1) };
        self.lost();
        if self.closed() {
            self.give_back(self.shared.outbox.clear());
            return Next::Closed;
        }
        if self.shared.again.swap(false, Ordering::Relaxed) {
            *failures = 0;
            self.emit_link(Link::Connecting);
            return Next::Again;
        }
        self.emit_link(link);
        Next::After(retry_backoff(*failures, self.shared.background.load(Ordering::Acquire)))
    }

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

    /// Settles what a connection left open when it went.
    fn lost(&mut self) {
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
    }

    /// Lets go of all that was heard from a host that this device no longer sees.
    fn start_over(&mut self) {
        self.give_back(self.shared.outbox.clear());
        self.sessions = Sessions::default();
        *self.shared.shell_cursor.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.timelines.clear();
        self.shared.cursors.lock().unwrap_or_else(|p| p.into_inner()).clear();
        self.shared.watched.lock().unwrap_or_else(|p| p.into_inner()).clear();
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

    fn reached(&self, address: &str) -> Option<String> {
        reached(&self.host, &self.shared.doors, address)
    }

    /// The same, telling the person when it cannot be reached.
    fn result_address(&mut self, address: &str) -> Option<String> {
        let reached = self.reached(address);
        if reached.is_none() {
            emit(
                &self.hear,
                Update::Refused("Could not open a connection to this result. Try opening it again.".into()),
            );
        }
        reached
    }
}

/// Where this device reaches what `host` serves at `address`, if it does.
pub(crate) fn reached(host: &Host, doors: &Doors, address: &str) -> Option<String> {
    let (port, path) = address.strip_prefix("http://127.0.0.1:")?.split_once('/')?;
    if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return None;
    }
    result_at(host, doors, port.parse().ok()?, path)
}

mod answered;

#[cfg(test)]
mod step_tests;

#[cfg(all(test, unix))]
mod tests;

#[cfg(test)]
mod said_tests;
