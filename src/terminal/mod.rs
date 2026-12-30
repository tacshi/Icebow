pub(crate) mod emulator;
mod layout;
mod local;

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use icebow_client::{Client, Link, Update};
use icebow_proto::{Bytes, Call, Cells, ProjectId, SessionId, Shell, TerminalId};
use nsh_base::{Terminal, TerminalApi};
use nsh_core::prelude::*;

pub(crate) use self::{
    layout::{
        Across, Divider, DraftGeometry, DropTarget, PaneId, Rect, Slot, TabHead, Way, hit_test_drop_target,
        hit_test_tab_drop_target,
    },
    local::{is_local_terminal_id, local_fallback_supported, preferred_local_folder},
};
use self::{
    layout::{Tabs, in_scope},
    local::{LocalEvent, LocalTerminals},
};

/// Whether this build links `libghostty-vt` and can decode binary `GHOSTSNP` Rex snapshots.
pub(crate) const fn supports_snapshot() -> bool {
    cfg!(any(target_os = "macos", target_os = "ios", target_os = "windows"))
}

/// Tracks DECCKM (`CSI ? 1 h` / `CSI ? 1 l`) and full reset (`ESC c`) across arbitrary PTY output
/// chunks so arrow keys from the mobile key bar emit `ESC O x` when a program wants application
/// cursor keys and `ESC [ x` otherwise.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ModeTracker {
    state: ModeState,
    application_cursor: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum ModeState {
    #[default]
    Ground,
    Esc,
    CsiStart,
    CsiPrivate {
        param: u16,
        has_digit: bool,
        saw_one: bool,
    },
}

impl ModeTracker {
    fn reset(&mut self) {
        self.state = ModeState::Ground;
        self.application_cursor = false;
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.state = match (self.state, byte) {
                (_, 0x1b) => ModeState::Esc,
                (ModeState::Esc, b'[') => ModeState::CsiStart,
                (ModeState::Esc, b'c') => {
                    self.application_cursor = false;
                    ModeState::Ground
                }
                (ModeState::CsiStart, b'?') => ModeState::CsiPrivate { param: 0, has_digit: false, saw_one: false },
                (ModeState::CsiPrivate { param, saw_one, .. }, b'0'..=b'9') => ModeState::CsiPrivate {
                    param: param.saturating_mul(10).saturating_add(u16::from(byte - b'0')),
                    has_digit: true,
                    saw_one,
                },
                (ModeState::CsiPrivate { param, has_digit, saw_one }, b';') => {
                    ModeState::CsiPrivate { param: 0, has_digit: false, saw_one: saw_one || (has_digit && param == 1) }
                }
                (ModeState::CsiPrivate { param, has_digit, saw_one }, b'h' | b'l') => {
                    if saw_one || (has_digit && param == 1) {
                        self.application_cursor = byte == b'h';
                    }
                    ModeState::Ground
                }
                _ => ModeState::Ground,
            };
        }
    }
}

/// What a shell printed, on its way to the view that shows it: kept until the view has its size,
/// so that it is drawn at the size the shell drew it for, not the emulator's first one, nor while
/// the view is hidden and has none.
#[derive(Default)]
struct Feed {
    view: Option<ComponentRef<Terminal>>,
    mount_id: u64,
    sized: bool,
    last_sent: Option<Cells>,
    deferred: Option<Cells>,
    waiting: Vec<u8>,
    modes: ModeTracker,
}

const MAX_WAITING: usize = 512 * 1024;

impl Feed {
    fn api(&self) -> Option<std::rc::Rc<TerminalApi>> {
        self.view.filter(|_| self.sized).and_then(|view| view.api::<TerminalApi>())
    }

    fn take(&mut self, data: &[u8], fresh: bool) {
        if fresh {
            self.modes.reset();
        }
        self.modes.feed(data);
        match self.api() {
            Some(api) => {
                if fresh {
                    api.reset();
                }
                api.write_bytes(data);
            }
            None => {
                if fresh {
                    self.waiting.clear();
                }
                self.waiting.extend_from_slice(data);
                if self.waiting.len() > MAX_WAITING {
                    let drop_len = self.waiting.len() - MAX_WAITING;
                    self.waiting.drain(..drop_len);
                }
            }
        }
    }

    fn flush(&mut self) {
        if let Some(api) = self.api().filter(|_| !self.waiting.is_empty()) {
            api.reset();
            api.write_bytes(&std::mem::take(&mut self.waiting));
        }
    }

    fn record_size(&mut self, size: Cells, defer: bool) -> bool {
        self.sized = true;
        self.flush();
        if !size.usable() {
            return false;
        }
        if defer {
            self.deferred = Some(size);
            return false;
        }
        self.deferred = None;
        if self.last_sent == Some(size) {
            return false;
        }
        self.last_sent = Some(size);
        true
    }

    fn take_deferred(&mut self) -> Option<Cells> {
        let size = self.deferred.take()?;
        if !size.usable() || self.last_sent == Some(size) {
            return None;
        }
        self.last_sent = Some(size);
        Some(size)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Shells {
    client: Stored<Client>,
    link: Signal<Link>,
    can_fallback_local: bool,
    remote_listed: Stored<Vec<Shell>>,
    local_listed: Stored<Vec<Shell>>,
    listed: Signal<Vec<Shell>>,
    scope: Signal<Option<SessionId>>,
    tabs: Signal<Tabs>,
    resizing: Signal<usize>,
    visible: Signal<bool>,
    reveal_tick: Signal<u64>,
    emptied_tick: Signal<u64>,
    focus_tick: Signal<u64>,
    labels: Signal<HashMap<PaneId, SharedString>>,
    pending_errors: Signal<HashMap<PaneId, SharedString>>,
    feeds: Stored<HashMap<TerminalId, Feed>>,
    next_mount_id: Stored<u64>,
    pending: Stored<HashMap<PaneId, Waiting>>,
    local: Stored<Option<Arc<LocalTerminals>>>,
    ended: Signal<bool>,
    owner: Owner,
}

/// What a pane opens: a shell, a command run for a session, or an agent's own sign-in.
#[derive(Clone)]
enum Opening {
    Shell(Start),
    Run { session: SessionId, command: String },
    SignIn { agent: String, way: String },
}

/// A pane waiting for what it opens. It is asked for once the pane's view has its size, so that
/// what runs there starts at the size it is shown at, and draws its first prompt or output for it.
struct Waiting {
    opening: Opening,
    asked_at: Option<Cells>,
    asked_conn_gen: Option<u64>,
    attempt: u64,
    local_spawning: bool,
    force_local: bool,
}

/// The size a shell starts at when its pane is too small for one.
const SIZE: Cells = Cells { cols: 100, rows: 30 };

/// Brief grace period before falling back to an in-process local shell while `icebowd` is still
/// starting or performing its initial handshake on launch.
const LOCAL_FALLBACK_GRACE: Duration = Duration::from_millis(1500);

/// Fallback delay if a visible waiting pane never receives a terminal resize event.
const MEASURE_FALLBACK_DELAY: Duration = Duration::from_millis(1500);

/// How long a remote `OpenTerminal` / `Run` / `SignIn` call may stay unanswered while connected
/// before probing the link and surfacing a retryable timeout state instead of spinning forever.
const REMOTE_START_TIMEOUT: Duration = Duration::from_secs(15);

impl Shells {
    pub(crate) fn new(client: Stored<Client>, link: Signal<Link>, local_host: bool) -> Self {
        let can_fallback_local = local_host && local_fallback_supported();
        let (local, local_rx) = if can_fallback_local {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            (Some(LocalTerminals::new(tx)), Some(rx))
        } else {
            (None, None)
        };
        let shells = Self {
            client,
            link,
            can_fallback_local,
            remote_listed: stored(Vec::new()),
            local_listed: stored(Vec::new()),
            listed: signal(Vec::new()),
            scope: signal(None),
            tabs: signal(Tabs::default()),
            resizing: signal(0),
            visible: signal(false),
            reveal_tick: signal(0),
            emptied_tick: signal(0),
            focus_tick: signal(0),
            labels: signal(HashMap::new()),
            pending_errors: signal(HashMap::new()),
            feeds: stored(HashMap::new()),
            next_mount_id: stored(0_u64),
            pending: stored(HashMap::new()),
            local: stored(local),
            ended: signal(false),
            owner: Owner::current(),
        };
        if let Some(mut rx) = local_rx {
            spawn(async move {
                while let Some(event) = rx.recv().await {
                    if shells.ended.get_untracked() {
                        break;
                    }
                    shells.hear_local(event);
                }
            });
        }
        shells
    }

    pub(crate) fn can_fallback_local(&self) -> bool {
        self.can_fallback_local
    }

    /// Whether a new shell or split can open on this host right now: always true when connected,
    /// and also true on desktop local hosts thanks to the in-process fallback PTY.
    pub(crate) fn can_open_shell(&self) -> bool {
        self.can_fallback_local || self.link.with(|link| *link == Link::Connected)
    }

    pub(crate) fn is_local(&self, id: &TerminalId) -> bool {
        is_local_terminal_id(id)
    }

    pub(crate) fn shutdown(&self) {
        self.ended.set(true);
        if let Some(local) = self.local.with(|local| local.clone()) {
            local.close_all();
        }
        self.local_listed.with(Vec::clear);
    }

    pub(crate) fn forget(&self) {
        if let Some(local) = self.local.with(|local| local.clone()) {
            local.close_all();
        }
        self.remote_listed.with(Vec::clear);
        self.local_listed.with(Vec::clear);
        self.listed.set(Vec::new());
        self.scope.set(None);
        self.tabs.set(Tabs::default());
        self.labels.set(HashMap::new());
        self.pending_errors.set(HashMap::new());
        self.feeds.with(HashMap::clear);
        self.pending.with(HashMap::clear);
    }

    fn combined_listed(&self) -> Vec<Shell> {
        let mut all = self.remote_listed.with(|all| all.clone());
        self.local_listed.with(|local| all.extend(local.iter().cloned()));
        all
    }

    fn sync_listed(&self) {
        let combined = self.combined_listed();
        self.feeds.with(|feeds| feeds.retain(|id, _| combined.iter().any(|shell| &shell.id == id)));
        self.adopt(&combined);
        self.listed.set(combined);
    }

    fn hear_local(&self, event: LocalEvent) {
        match event {
            LocalEvent::Output { id, data } => {
                self.feeds.with(|feeds| feeds.entry(id).or_default().take(&data, false));
            }
            LocalEvent::Exited { id } => {
                self.local_listed.with(|all| all.retain(|shell| shell.id != id));
                self.sync_listed();
            }
        }
    }

    fn change<R>(&self, how: impl FnOnce(&mut Tabs) -> R) -> R {
        let mut tabs = self.tabs.get_untracked();
        let out = how(&mut tabs);
        self.tabs.set(tabs);
        out
    }

    fn ask(&self, call: Call) {
        self.client.with(|client| client.ask(call));
    }

    fn close_shell_id(&self, id: TerminalId) {
        if is_local_terminal_id(&id) {
            if let Some(local) = self.local.with(|local| local.clone()) {
                local.close(&id);
            }
            self.local_listed.with(|all| all.retain(|shell| shell.id != id));
            self.feeds.with(|feeds| feeds.remove(&id));
            self.listed.set(self.combined_listed());
        } else {
            self.ask(Call::CloseTerminal { terminal: id });
        }
    }

    pub(crate) fn hear(&self, update: Update) {
        match update {
            Update::Terminals(shells) => {
                self.remote_listed.with(|all| *all = shells);
                self.sync_listed();
            }
            Update::TerminalOpened { shell, tag } => {
                self.remote_listed.with(|all| {
                    if !all.iter().any(|known| known.id == shell.id) {
                        all.push(shell.clone());
                    }
                });
                self.listed.set(self.combined_listed());
                let target_pane = tag.as_deref().and_then(PaneId::of_tag).or_else(|| self.first_waiting_pane());
                if let Some(pane) = target_pane {
                    self.pending.with(|pending| pending.remove(&pane));
                    self.clear_pending_error(pane);
                    if !self.change(|tabs| tabs.opened(pane, shell.id.clone())) {
                        self.ask(Call::CloseTerminal { terminal: shell.id });
                        return;
                    }
                }
                self.adopt(&self.combined_listed());
            }
            Update::TerminalFailed { tag, why } => {
                let target_pane = tag.as_deref().and_then(PaneId::of_tag).or_else(|| self.first_waiting_pane());
                if let Some(pane) = target_pane {
                    let still_pending = self.pending.with(|pending| {
                        let Some(waiting) = pending.get_mut(&pane) else { return false };
                        waiting.asked_conn_gen = None;
                        waiting.attempt = waiting.attempt.wrapping_add(1);
                        true
                    });
                    if still_pending {
                        let detail = if why.trim().is_empty() {
                            SharedString::from("The host could not start a shell.")
                        } else {
                            SharedString::from(why)
                        };
                        self.pending_errors.update(|errors| {
                            errors.insert(pane, detail);
                        });
                    }
                }
            }
            Update::Output { terminal, data, fresh } => {
                self.feeds.with(|feeds| feeds.entry(terminal).or_default().take(&data, fresh));
            }
            // The host sends this device what a program copied when the person typed into its
            // terminal here last, or opened it here.
            Update::Copied { text, .. } => drop(set_clipboard_text(text)),
            _ => {}
        }
    }

    /// Gives the shells their tabs, the agent's of the session in view among them, and signals
    /// the Stage to put the terminal away once none is left.
    fn adopt(&self, shells: &[Shell]) {
        let waiting = self.tabs.with_untracked(|tabs| {
            self.pending_errors.with_untracked(|errors| {
                tabs.slots().into_iter().any(|slot| slot.shell.is_none() && !errors.contains_key(&slot.pane))
            })
        });
        let mut tabs = self.tabs.get_untracked();
        if tabs.known_with_waiting(shells, self.scope.get_untracked().as_ref(), waiting) {
            self.tabs.set(tabs);
        }
        if self.tabs.with_untracked(Tabs::is_empty) && self.visible.get_untracked() {
            self.notify_emptied();
        }
    }

    fn notify_emptied(&self) {
        self.emptied_tick.update(|tick| *tick += 1);
    }

    pub(crate) fn reveal_tick(&self) -> u64 {
        self.reveal_tick.get()
    }

    pub(crate) fn emptied_tick(&self) -> u64 {
        self.emptied_tick.get()
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible.get()
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let was = self.visible.get_untracked();
        if was != visible {
            self.visible.set(visible);
            if visible {
                let unmeasured: Vec<PaneId> = self.pending.with(|pending| {
                    pending.iter().filter_map(|(pane, waiting)| waiting.asked_at.is_none().then_some(*pane)).collect()
                });
                for pane in unmeasured {
                    self.schedule_measure_fallback(pane);
                }
                self.refocus();
            }
        }
    }

    pub(crate) fn ensure_tab(&self, start: Start) {
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.new_tab(start);
        }
        self.refocus();
    }

    /// The session in view changed: its agent has a tab, and no other session's does.
    pub(crate) fn scope(&self, session: Option<SessionId>) {
        if self.scope.get_untracked() != session {
            self.scope.set(session);
            self.adopt(&self.listed.get_untracked());
        }
    }

    /// The agents of other sessions that ran something here, each kept out of the tabs.
    pub(crate) fn elsewhere(&self) -> Vec<Shell> {
        let scope = self.scope.get();
        self.listed.with(|all| all.iter().filter(|shell| !in_scope(shell, scope.as_ref())).cloned().collect())
    }

    pub(crate) fn show_agent(&self) {
        self.tabs.update(Tabs::show_agent);
        self.refocus();
    }

    /// Running or recently ended dev servers started inside `session`.
    pub(crate) fn dev_servers_for(&self, session: &SessionId) -> Vec<Shell> {
        self.listed.with(|all| {
            all.iter()
                .filter(|shell| shell.dev_server.is_some() && shell.session.as_ref() == Some(session))
                .cloned()
                .collect()
        })
    }

    /// Display name of a running dev server on this host listening on `port`, if any.
    pub(crate) fn dev_server_on_port(&self, port: u16) -> Option<SharedString> {
        self.listed.with(|all| {
            all.iter()
                .find(|shell| {
                    shell.ended.is_none() && shell.dev_server.as_ref().is_some_and(|server| server.port == Some(port))
                })
                .and_then(|shell| {
                    let server = shell.dev_server.as_ref()?;
                    Some(SharedString::from(server.display_name(shell.command.as_deref()).to_owned()))
                })
        })
    }

    /// Loopback ports of currently running Icebow-managed dev servers on this host (untracked).
    pub(crate) fn running_dev_server_ports_untracked(&self) -> Vec<u16> {
        self.listed.with_untracked(|all| running_dev_server_ports(all))
    }

    /// Focuses `terminal` inside Icebow's Terminal stage and reveals it.
    pub(crate) fn focus_terminal(&self, terminal: &TerminalId) {
        let listed = self.listed.get_untracked();
        self.adopt(&listed);
        let terminal = terminal.clone();
        self.change(|tabs| {
            tabs.focus_terminal(&terminal);
        });
        self.reveal_tick.update(|tick| *tick += 1);
        self.refocus();
    }

    /// Stops and closes `terminal` on the host.
    pub(crate) fn close_terminal(&self, terminal: &TerminalId) {
        let pane = self.tabs.with_untracked(|tabs| {
            tabs.slots().into_iter().find(|slot| slot.shell.as_ref() == Some(terminal)).map(|slot| slot.pane)
        });
        if let Some(pane) = pane {
            self.close_pane(pane);
        } else {
            self.feeds.with(|feeds| feeds.remove(terminal));
            self.close_shell_id(terminal.clone());
        }
    }

    pub(crate) fn focus_tick(&self) -> u64 {
        self.focus_tick.get()
    }

    pub(crate) fn refocus(&self) {
        self.focus_tick.update(|tick| *tick += 1);
    }

    pub(crate) fn heads(&self) -> Vec<TabHead> {
        self.tabs.with(Tabs::heads)
    }

    pub(crate) fn shown_tab(&self) -> usize {
        self.tabs.with(Tabs::shown)
    }

    pub(crate) fn slots(&self) -> Vec<Slot> {
        self.tabs.with(Tabs::slots)
    }

    pub(crate) fn dividers(&self) -> Vec<Divider> {
        self.tabs.with(Tabs::dividers)
    }

    pub(crate) fn count(&self) -> usize {
        let scope = self.scope.get();
        self.listed
            .with(|all| all.iter().filter(|shell| shell.ended.is_none() && in_scope(shell, scope.as_ref())).count())
    }

    pub(crate) fn scoped_shells(&self) -> Vec<Shell> {
        let scope = self.scope.get();
        self.listed.with(|all| {
            all.iter().filter(|shell| shell.ended.is_none() && in_scope(shell, scope.as_ref())).cloned().collect()
        })
    }

    pub(crate) fn label(&self, pane: PaneId) -> Option<SharedString> {
        self.labels.with(|labels| labels.get(&pane).cloned())
    }

    pub(crate) fn rename_tab(&self, pane: PaneId, name: String) {
        let trimmed = name.trim();
        self.labels.update(|labels| {
            if trimmed.is_empty() {
                labels.remove(&pane);
            } else {
                labels.insert(pane, SharedString::from(trimmed.to_owned()));
            }
        });
    }

    /// Runs `command` for `session` in a tab of its own and asks the Stage to reveal Terminal.
    pub(crate) fn run(&self, session: SessionId, command: String) {
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::Run { session, command }, false);
        self.reveal_tick.update(|tick| *tick += 1);
        self.refocus();
    }

    /// Runs one way `agent` signs in, its own login, in a tab of its own and reveals Terminal.
    pub(crate) fn sign_in(&self, agent: String, way: String) {
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::SignIn { agent, way }, false);
        self.reveal_tick.update(|tick| *tick += 1);
        self.refocus();
    }

    pub(crate) fn new_tab(&self, start: Start) {
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::Shell(start), false);
    }

    pub(crate) fn new_local_tab(&self, start: Start) {
        if !self.can_fallback_local {
            self.new_tab(start);
            return;
        }
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::Shell(start), true);
        self.refocus();
    }

    pub(crate) fn split(&self, across: Across, start: Start) {
        if let Some(pane) = self.change(|tabs| tabs.split(across)) {
            self.wait(pane, Opening::Shell(start), false);
        }
    }

    pub(crate) fn split_pane(&self, pane: PaneId, across: Across, start: Start) {
        if let Some(new_pane) = self.change(|tabs| tabs.split_pane(pane, across)) {
            self.wait(new_pane, Opening::Shell(start), false);
        }
    }

    fn first_waiting_pane(&self) -> Option<PaneId> {
        self.tabs
            .with_untracked(|tabs| tabs.slots().into_iter().find(|slot| slot.shell.is_none()).map(|slot| slot.pane))
    }

    fn wait(&self, pane: PaneId, opening: Opening, force_local: bool) {
        self.clear_pending_error(pane);
        self.pending.with(|pending| {
            pending.insert(
                pane,
                Waiting {
                    opening,
                    asked_at: None,
                    asked_conn_gen: None,
                    attempt: 0,
                    local_spawning: false,
                    force_local,
                },
            )
        });
        if self.visible.get_untracked() {
            self.schedule_measure_fallback(pane);
        }
    }

    fn schedule_measure_fallback(&self, pane: PaneId) {
        let shells = *self;
        self.owner.run(|| {
            drop(spawn(async move {
                timer(MEASURE_FALLBACK_DELAY).await;
                if shells.ended.get_untracked() || !shells.visible.get_untracked() {
                    return;
                }
                let shown = shells
                    .tabs
                    .with_untracked(|tabs| tabs.slots().into_iter().any(|slot| slot.pane == pane && slot.shown));
                if !shown {
                    return;
                }
                let needs_measure = shells.pending.with(|pending| {
                    pending.get(&pane).is_some_and(|waiting| waiting.asked_at.is_none() && !waiting.local_spawning)
                });
                if needs_measure {
                    shells.measured(pane, SIZE);
                }
            }));
        });
    }

    fn schedule_open_timeout(&self, pane: PaneId, attempt: u64) {
        let shells = *self;
        self.owner.run(|| {
            drop(spawn(async move {
                timer(REMOTE_START_TIMEOUT).await;
                if shells.ended.get_untracked() || shells.link.get_untracked() != Link::Connected {
                    return;
                }
                let still_waiting = shells.pending.with(|pending| {
                    let Some(waiting) = pending.get_mut(&pane) else { return false };
                    if waiting.local_spawning || waiting.force_local || waiting.attempt != attempt {
                        return false;
                    }
                    waiting.asked_conn_gen = None;
                    true
                });
                if still_waiting {
                    shells.client.with(|client| client.awake());
                    shells.pending_errors.update(|errors| {
                        errors.insert(
                            pane,
                            SharedString::from("Starting a shell timed out. Check the connection and try again."),
                        );
                    });
                }
            }));
        });
    }

    fn clear_pending_error(&self, pane: PaneId) {
        if self.pending_errors.with_untracked(|errors| errors.contains_key(&pane)) {
            self.pending_errors.update(|errors| {
                errors.remove(&pane);
            });
        }
    }

    pub(crate) fn pending_error(&self, pane: PaneId) -> Option<SharedString> {
        self.pending_errors.with(|errors| errors.get(&pane).cloned())
    }

    pub(crate) fn retry_pane(&self, pane: PaneId) {
        self.clear_pending_error(pane);
        let ready = self.pending.with(|pending| {
            let waiting = pending.get_mut(&pane)?;
            if waiting.local_spawning {
                return None;
            }
            waiting.asked_conn_gen = None;
            Some((waiting.opening.clone(), waiting.asked_at.unwrap_or(SIZE), waiting.force_local))
        });
        if let Some((opening, size, force_local)) = ready {
            if force_local {
                if let Opening::Shell(start) = opening {
                    self.spawn_local_shell(pane, start, size);
                }
            } else {
                self.ask_to_open(pane, opening, size);
            }
        }
    }

    /// The view of `pane`, which waits for what it opens, took the size `size`: what it opens is
    /// asked for at that size, the first time.
    pub(crate) fn measured(&self, pane: PaneId, size: Cells) {
        let first = self.pending.with(|pending| {
            let waiting = pending.get_mut(&pane).filter(|waiting| waiting.asked_at.is_none())?;
            waiting.asked_at = Some(size);
            Some((waiting.opening.clone(), waiting.force_local))
        });
        if let Some((opening, force_local)) = first {
            if force_local {
                if let Opening::Shell(start) = opening {
                    self.spawn_local_shell(pane, start, size);
                }
            } else {
                self.ask_to_open(pane, opening, size);
            }
        }
    }

    /// Asks the host for what `pane` opens, at `size`. A command the host did not hear goes with
    /// its pane, as one that may have run does once the link is back ([`Shells::connected`]); a
    /// shell is asked for again then — or falls back to an in-process local PTY on desktop when
    /// the local `icebowd` host is down.
    fn ask_to_open(&self, pane: PaneId, opening: Opening, size: Cells) {
        let (size, tag) = (if size.usable() { size } else { SIZE }, Some(pane.tag()));
        let (call, runs, shell_start) = match opening {
            Opening::Shell(start) => {
                let call =
                    Call::OpenTerminal { session: start.session.clone(), projects: start.projects.clone(), size, tag };
                (call, false, Some(start))
            }
            Opening::Run { session, command } => (Call::Run { session, command, size, tag }, true, None),
            Opening::SignIn { agent, way } => (Call::SignIn { agent, way, size, tag }, true, None),
        };
        let (sent, conn_gen) = self.client.with(|client| {
            let conn_gen = client.connection_generation();
            (client.ask(call), conn_gen)
        });
        if sent {
            let attempt = self.pending.with(|pending| {
                let waiting = pending.get_mut(&pane)?;
                waiting.asked_conn_gen = Some(conn_gen);
                waiting.attempt = waiting.attempt.wrapping_add(1);
                Some(waiting.attempt)
            });
            if let Some(attempt) = attempt {
                self.schedule_open_timeout(pane, attempt);
            }
            return;
        }
        if runs {
            self.close_pane(pane);
            return;
        }
        if self.can_fallback_local
            && let Some(start) = shell_start
        {
            match self.link.get_untracked() {
                Link::Lost(_) | Link::Unreachable | Link::Unpaired => self.spawn_local_shell(pane, start, size),
                Link::NoHost | Link::Connecting => self.schedule_local_fallback(pane, size),
                Link::Connected => self.spawn_local_shell(pane, start, size),
            }
        }
    }

    fn schedule_local_fallback(&self, pane: PaneId, size: Cells) {
        let shells = *self;
        self.owner.run(|| {
            drop(spawn(async move {
                timer(LOCAL_FALLBACK_GRACE).await;
                if shells.ended.get_untracked() || shells.link.get_untracked() == Link::Connected {
                    return;
                }
                let start = shells.pending.with(|pending| {
                    let waiting = pending.get(&pane)?;
                    if waiting.local_spawning {
                        return None;
                    }
                    match &waiting.opening {
                        Opening::Shell(start) => Some(start.clone()),
                        _ => None,
                    }
                });
                if let Some(start) = start {
                    shells.spawn_local_shell(pane, start, size);
                }
            }));
        });
    }

    fn spawn_local_shell(&self, pane: PaneId, start: Start, size: Cells) {
        let Some(local) = self.local.with(|local| local.clone()) else { return };
        let claimed = self.pending.with(|pending| {
            let waiting = pending.get_mut(&pane)?;
            if waiting.local_spawning {
                return None;
            }
            waiting.local_spawning = true;
            Some(())
        });
        if claimed.is_none() {
            return;
        }
        self.clear_pending_error(pane);
        let size = if size.usable() { size } else { SIZE };
        let folder = start.folder;
        let shells = *self;
        self.owner.run(|| {
            drop(spawn(async move {
                let opened = icebow_ground::off_thread(move || local.open(folder, size))
                    .await
                    .unwrap_or_else(|| Err("Starting the local shell was interrupted.".to_owned()));
                if shells.ended.get_untracked() {
                    if let Ok(shell) = opened
                        && let Some(local) = shells.local.with(|l| l.clone())
                    {
                        local.close(&shell.id);
                    }
                    return;
                }
                match opened {
                    Ok(shell) => {
                        let still_waiting = shells.pending.with(|pending| pending.remove(&pane).is_some());
                        if !still_waiting || !shells.change(|tabs| tabs.opened(pane, shell.id.clone())) {
                            if let Some(local) = shells.local.with(|l| l.clone()) {
                                local.close(&shell.id);
                            }
                            return;
                        }
                        shells.local_listed.with(|all| all.push(shell));
                        shells.listed.set(shells.combined_listed());
                        shells.adopt(&shells.combined_listed());
                        shells.refocus();
                    }
                    Err(why) => {
                        let still_pending = shells.pending.with(|pending| {
                            let Some(waiting) = pending.get_mut(&pane) else { return false };
                            waiting.local_spawning = false;
                            true
                        });
                        if still_pending {
                            shells.pending_errors.update(|errors| {
                                errors.insert(pane, SharedString::from(why));
                            });
                        }
                    }
                }
            }));
        });
    }

    pub(crate) fn link_changed(&self, link: &Link) {
        if self.can_fallback_local && matches!(link, Link::Lost(_) | Link::Unreachable) {
            self.promote_local_fallback();
        }
    }

    /// Immediately promotes any measured pending shell panes on a local desktop host to in-process
    /// fallback PTYs (called when `icebowd` disconnects or fails to start).
    pub(crate) fn promote_local_fallback(&self) {
        if !self.can_fallback_local || self.ended.get_untracked() {
            return;
        }
        let waiting: Vec<(PaneId, Start, Cells)> = self.pending.with(|pending| {
            pending
                .iter()
                .filter_map(|(pane, waiting)| {
                    if waiting.local_spawning {
                        return None;
                    }
                    let size = waiting.asked_at?;
                    match &waiting.opening {
                        Opening::Shell(start) => Some((*pane, start.clone(), size)),
                        _ => None,
                    }
                })
                .collect()
        });
        for (pane, start, size) in waiting {
            self.spawn_local_shell(pane, start, size);
        }
    }

    pub(crate) fn connected(&self) {
        let current_gen = self.client.with(|client| client.connection_generation());
        let asked: Vec<(PaneId, Opening, Cells)> = self.pending.with(|pending| {
            pending
                .iter()
                .filter_map(|(pane, waiting)| {
                    if waiting.local_spawning || waiting.force_local || waiting.asked_conn_gen == Some(current_gen) {
                        return None;
                    }
                    Some((*pane, waiting.opening.clone(), waiting.asked_at?))
                })
                .collect()
        });
        for (pane, opening, size) in asked {
            self.clear_pending_error(pane);
            match opening {
                Opening::Shell(_) => self.ask_to_open(pane, opening, size),
                Opening::Run { .. } | Opening::SignIn { .. } => self.close_pane(pane),
            }
        }
    }

    pub(crate) fn close_pane(&self, pane: PaneId) {
        self.pending.with(|pending| pending.remove(&pane));
        self.clear_pending_error(pane);
        if let Some(shell) = self.change(|tabs| tabs.close(pane)) {
            self.close_shell_id(shell);
        }
        self.labels.update(|labels| labels.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_tab_id(*pane))));
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.notify_emptied();
        }
    }

    /// Closes the focused pane in the active tab and refocuses the surviving pane/tab.
    /// Returns `false` when no closable pane is focused (for example, the pinned agent pane),
    /// allowing the caller to hide the Terminal surface instead.
    pub(crate) fn close_focused_pane(&self) -> bool {
        let Some(pane) = self.tabs.with_untracked(Tabs::active_tab_closable_focused) else {
            return false;
        };
        self.close_pane(pane);
        if !self.tabs.with_untracked(Tabs::is_empty) {
            self.refocus();
        }
        true
    }

    pub(crate) fn close_tab(&self, at: usize) {
        for shell in self.change(|tabs| tabs.close_tab(at)) {
            self.close_shell_id(shell);
        }
        self.pending.with(|pending| pending.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_pane(*pane))));
        self.pending_errors
            .update(|errors| errors.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_pane(*pane))));
        self.labels.update(|labels| labels.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_tab_id(*pane))));
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.notify_emptied();
        }
    }

    pub(crate) fn show_tab(&self, at: usize) {
        self.show_tab_with_focus(at, true);
    }

    pub(crate) fn show_tab_with_focus(&self, at: usize, refocus: bool) {
        self.tabs.update(|tabs| tabs.show(at));
        if refocus {
            self.refocus();
        }
    }

    pub(crate) fn step_tab(&self, by: isize) {
        self.tabs.update(|tabs| tabs.step_tab(by));
        self.refocus();
    }

    pub(crate) fn focus(&self, pane: PaneId) {
        if self.tabs.with_untracked(|tabs| tabs.focused()) != Some(pane) {
            self.tabs.update(|tabs| tabs.focus(pane));
        }
    }

    pub(crate) fn go(&self, way: Way) {
        self.tabs.update(|tabs| tabs.go(way));
        self.refocus();
    }

    pub(crate) fn resize_split(&self, path: &[bool], at: f32) {
        self.tabs.update(|tabs| tabs.resize(path, at));
    }

    pub(crate) fn draft_geometry(&self, path: &[bool], at: f32) -> DraftGeometry {
        self.tabs.with(|tabs| tabs.preview_geometry(path, at))
    }

    pub(crate) fn begin_resize(&self) {
        let next = self.resizing.get_untracked().saturating_add(1);
        self.resizing.set(next);
    }

    pub(crate) fn end_resize(&self) {
        if let Some(n) = untracked(|| self.resizing.try_get()) {
            let _ = self.resizing.try_set(n.saturating_sub(1));
        }
    }

    pub(crate) fn is_resizing(&self) -> bool {
        self.resizing.get() > 0
    }

    pub(crate) fn is_resizing_untracked(&self) -> bool {
        self.resizing.get_untracked() > 0
    }

    pub(crate) fn toggle_zoom(&self, pane: PaneId) {
        self.tabs.update(|tabs| tabs.toggle_zoom(pane));
        self.refocus();
    }

    pub(crate) fn toggle_zoom_focused(&self) {
        if let Some(pane) = self.tabs.with_untracked(Tabs::focused) {
            self.toggle_zoom(pane);
        }
    }

    pub(crate) fn active_split_state(&self) -> (bool, bool) {
        self.tabs.with(Tabs::active_split_state)
    }

    pub(crate) fn active_float_state(&self) -> (bool, bool) {
        self.tabs.with(Tabs::active_float_state)
    }

    pub(crate) fn toggle_float(&self, pane: PaneId) {
        if self.change(|tabs| tabs.toggle_float(pane)) {
            self.refocus();
        }
    }

    pub(crate) fn toggle_float_focused(&self) {
        if let Some(pane) = self.tabs.with_untracked(Tabs::focused) {
            self.toggle_float(pane);
        }
    }

    pub(crate) fn minimize_floating(&self, pane: PaneId) {
        if self.change(|tabs| tabs.minimize_floating(pane)) {
            self.refocus();
        }
    }

    pub(crate) fn restore_floating(&self, pane: PaneId) {
        if self.change(|tabs| tabs.restore_floating(pane)) {
            self.refocus();
        }
    }

    pub(crate) fn raise_floating(&self, pane: PaneId) {
        let needs_raise = self.tabs.with_untracked(|tabs| {
            let mut copy = tabs.clone();
            copy.raise_floating(pane)
        });
        if needs_raise {
            self.tabs.update(|tabs| {
                tabs.raise_floating(pane);
            });
        }
    }

    pub(crate) fn set_floating_bounds(&self, pane: PaneId, bounds: Rect) {
        self.tabs.update(|tabs| {
            tabs.set_floating_bounds(pane, bounds);
        });
    }

    pub(crate) fn swap_panes(&self, a: PaneId, b: PaneId) {
        if self.change(|tabs| tabs.swap_panes(a, b)) {
            self.refocus();
        }
    }

    pub(crate) fn move_pane(&self, pane: PaneId, anchor: PaneId, across: Across, before: bool) {
        if self.change(|tabs| tabs.move_pane(pane, anchor, across, before)) {
            self.refocus();
        }
    }

    pub(crate) fn merge_tab_into_pane(&self, source_tab: PaneId, anchor: PaneId, across: Across, before: bool) -> bool {
        if self.change(|tabs| tabs.merge_tab_into_pane(source_tab, anchor, across, before)) {
            self.labels
                .update(|labels| labels.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_tab_id(*pane))));
            self.refocus();
            true
        } else {
            false
        }
    }

    /// Moves a split pane out into a tab of its own and shows it.
    pub(crate) fn break_pane(&self, pane: PaneId) {
        if self.change(|tabs| tabs.break_pane(pane)) {
            self.refocus();
        }
    }

    pub(crate) fn merge_tab_into_focused_pane(&self, source_tab: PaneId, across: Across, before: bool) -> bool {
        let Some(anchor) = self.tabs.with_untracked(Tabs::focused_tiled_pane) else {
            return false;
        };
        self.merge_tab_into_pane(source_tab, anchor, across, before)
    }

    pub(crate) fn shell(&self, id: &TerminalId) -> Option<Shell> {
        self.listed.with(|all| all.iter().find(|shell| &shell.id == id).cloned())
    }

    pub(crate) fn mounted(&self, id: &TerminalId, view: ComponentRef<Terminal>) -> u64 {
        let mount_id = self.next_mount_id.with(|next| {
            *next = next.wrapping_add(1).max(1);
            *next
        });
        self.feeds.with(|feeds| {
            let feed = feeds.entry(id.clone()).or_default();
            (feed.view, feed.mount_id, feed.sized, feed.last_sent, feed.deferred) =
                (Some(view), mount_id, false, None, None);
        });
        if is_local_terminal_id(id) {
            if let Some(replay) = self.local.with(|local| local.as_ref().and_then(|local| local.replay(id)))
                && !replay.is_empty()
            {
                self.feeds.with(|feeds| feeds.entry(id.clone()).or_default().take(&replay, true));
            }
        } else {
            self.ask(Call::AttachTerminal { terminal: id.clone() });
        }
        mount_id
    }

    /// Records the viewport's cell dimensions, flushing buffered output immediately while
    /// optionally deferring `Call::Resize` until an active divider/stage drag finishes and
    /// deduplicating identical sizes.
    pub(crate) fn sized_maybe_deferred(&self, id: &TerminalId, size: Cells, defer: bool) {
        let should_send = self.feeds.with(|feeds| feeds.entry(id.clone()).or_default().record_size(size, defer));
        if should_send {
            if is_local_terminal_id(id) {
                if let Some(local) = self.local.with(|local| local.clone()) {
                    local.resize(id, size);
                }
            } else {
                self.ask(Call::Resize { terminal: id.clone(), size });
            }
        }
    }

    /// Sends the most recent deferred `Call::Resize` for `id` once dragging finishes.
    pub(crate) fn flush_deferred_resize(&self, id: &TerminalId) {
        let next = self.feeds.with(|feeds| feeds.get_mut(id)?.take_deferred());
        if let Some(size) = next {
            if is_local_terminal_id(id) {
                if let Some(local) = self.local.with(|local| local.clone()) {
                    local.resize(id, size);
                }
            } else {
                self.ask(Call::Resize { terminal: id.clone(), size });
            }
        }
    }

    pub(crate) fn unmounted(&self, id: &TerminalId, mount_id: u64) {
        let detached = self.feeds.with(|feeds| {
            if let Some(feed) = feeds.get_mut(id)
                && feed.mount_id == mount_id
            {
                (feed.view, feed.sized, feed.last_sent, feed.deferred) = (None, false, None, None);
                feed.waiting.clear();
                return true;
            }
            false
        });
        if detached
            && !is_local_terminal_id(id)
            && self.listed.with_untracked(|all| all.iter().any(|shell| &shell.id == id))
        {
            self.ask(Call::DetachTerminal { terminal: id.clone() });
        }
    }

    pub(crate) fn typed(&self, id: &TerminalId, data: &str) {
        if is_local_terminal_id(id) {
            if let Some(local) = self.local.with(|local| local.clone()) {
                local.input(id, data.as_bytes());
            }
        } else {
            self.ask(Call::Input { terminal: id.clone(), data: Bytes(data.as_bytes().to_vec()) });
        }
    }

    pub(crate) fn clear_input(&self, id: &TerminalId) {
        self.feeds.with(|feeds| {
            if let Some(api) = feeds.get(id).and_then(Feed::api) {
                api.clear_input();
            }
        });
    }

    pub(crate) fn scroll_to_bottom(&self, id: &TerminalId) {
        self.feeds.with(|feeds| {
            if let Some(api) = feeds.get(id).and_then(Feed::api) {
                api.scroll_to_bottom();
            }
        });
    }

    pub(crate) fn focused_pane(&self) -> Option<PaneId> {
        self.tabs.with(Tabs::focused)
    }

    pub(crate) fn focused_has_shell(&self) -> bool {
        self.tabs.with(Tabs::focused_shell).is_some()
    }

    pub(crate) fn focused_is_agent(&self) -> bool {
        let Some(id) = self.tabs.with(Tabs::focused_shell) else { return false };
        self.shell(&id).is_some_and(|shell| shell.agent)
    }

    pub(crate) fn focused_application_cursor(&self) -> bool {
        let Some(id) = self.tabs.with_untracked(Tabs::focused_shell) else { return false };
        self.feeds.with(|feeds| feeds.get(&id).is_some_and(|feed| feed.modes.application_cursor))
    }

    pub(crate) fn send_to_focused(&self, data: &str) {
        if data.is_empty() {
            return;
        }
        let Some(id) = self.tabs.with_untracked(Tabs::focused_shell) else { return };
        if self.shell(&id).is_some_and(|shell| shell.agent) {
            return;
        }
        self.scroll_to_bottom(&id);
        self.typed(&id, data);
        self.clear_input(&id);
    }

    /// Pastes `text` into shell `id` using its mounted terminal's bracketed-paste mode (falling
    /// back to raw write if no widget is mounted yet) and returns keyboard focus to the terminal.
    pub(crate) fn paste(&self, id: &TerminalId, text: &str) {
        if text.is_empty() || self.shell(id).is_some_and(|shell| shell.agent) {
            return;
        }
        let pasted = self.feeds.with(|feeds| {
            if let Some(api) = feeds.get(id).and_then(Feed::api) {
                api.paste(text);
                api.clear_input();
                api.focus();
                true
            } else {
                false
            }
        });
        if !pasted {
            self.scroll_to_bottom(id);
            self.typed(id, text);
            self.clear_input(id);
        }
    }

    /// Gives the keyboard focus to the terminal of the pane that is in front, at once.
    pub(crate) fn focus_front(&self) {
        let Some(id) = self.tabs.with_untracked(Tabs::focused_shell) else { return };
        if let Some(api) = self.feeds.with(|feeds| feeds.get(&id).and_then(Feed::api)) {
            api.focus();
        }
    }

    pub(crate) fn paste_to_focused(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(id) = self.tabs.with_untracked(Tabs::focused_shell) else { return };
        self.paste(&id, text);
    }
}

/// Loopback ports of all running Icebow-managed dev servers in `shells`.
pub(crate) fn running_dev_server_ports(shells: &[Shell]) -> Vec<u16> {
    let mut ports = Vec::new();
    for shell in shells {
        if shell.ended.is_none()
            && let Some(port) = shell.dev_server.as_ref().and_then(|server| server.port)
            && !ports.contains(&port)
        {
            ports.push(port);
        }
    }
    ports
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Start {
    pub session: Option<SessionId>,
    pub projects: Vec<ProjectId>,
    pub folder: Option<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_tracker_follows_decckm_across_chunks_and_resets() {
        let mut tracker = ModeTracker::default();
        assert!(!tracker.application_cursor);

        // Split `ESC [ ? 1 h` across separate output chunks.
        tracker.feed(b"hello \x1b[?");
        assert!(!tracker.application_cursor);
        tracker.feed(b"1hworld");
        assert!(tracker.application_cursor);

        // Multi-parameter DEC private mode sequence turning DECCKM off alongside another mode.
        tracker.feed(b"\x1b[?2004;1l");
        assert!(!tracker.application_cursor);

        // Multi-parameter DEC private mode sequence turning DECCKM on with other modes.
        tracker.feed(b"\x1b[?25;1;1049h");
        assert!(tracker.application_cursor);

        // Full terminal reset (`ESC c`) clears DECCKM.
        tracker.feed(b"\x1bc");
        assert!(!tracker.application_cursor);

        // `1049h` does not falsely match `1h`.
        tracker.feed(b"\x1b[?1049h");
        assert!(!tracker.application_cursor);
    }

    #[test]
    fn feed_resize_deduplicates_and_defers_until_drag_ends() {
        let mut feed = Feed::default();
        let s80 = Cells { cols: 80, rows: 24 };
        let s90 = Cells { cols: 90, rows: 24 };
        let s100 = Cells { cols: 100, rows: 24 };

        // First usable size sends immediately; identical repeat is deduplicated.
        assert!(feed.record_size(s80, false));
        assert!(!feed.record_size(s80, false));

        // Mid-drag cell crossings defer without sending intermediate resizes.
        assert!(!feed.record_size(s90, true));
        assert!(!feed.record_size(s100, true));
        // Flushing after drag sends only the latest size once.
        assert_eq!(feed.take_deferred(), Some(s100));
        assert_eq!(feed.take_deferred(), None);

        // Dragging away and back to the already-sent size sends nothing on flush.
        assert!(!feed.record_size(s90, true));
        assert!(!feed.record_size(s100, true));
        assert_eq!(feed.take_deferred(), None);
    }
}
