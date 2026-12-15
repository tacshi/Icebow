mod layout;

use std::collections::HashMap;

use alton_client::{Client, Update};
use alton_proto::{Bytes, Call, Cells, ProjectId, SessionId, Shell, TerminalId};
use nsh_base::{Terminal, TerminalApi};
use nsh_core::prelude::*;

pub(crate) use self::layout::{Across, Divider, DraftGeometry, PaneId, Slot, TabHead, Way, clamp_split_share};
use self::layout::{Tabs, in_scope};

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
    listed: Signal<Vec<Shell>>,
    scope: Signal<Option<SessionId>>,
    tabs: Signal<Tabs>,
    resizing: Signal<usize>,
    visible: Signal<bool>,
    reveal_tick: Signal<u64>,
    emptied_tick: Signal<u64>,
    focus_tick: Signal<u64>,
    labels: Signal<HashMap<PaneId, SharedString>>,
    feeds: Stored<HashMap<TerminalId, Feed>>,
    pending: Stored<HashMap<PaneId, Waiting>>,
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
}

/// The size a shell starts at when its pane is too small for one.
const SIZE: Cells = Cells { cols: 100, rows: 30 };

impl Shells {
    pub(crate) fn new(client: Stored<Client>) -> Self {
        Self {
            client,
            listed: signal(Vec::new()),
            scope: signal(None),
            tabs: signal(Tabs::default()),
            resizing: signal(0),
            visible: signal(false),
            reveal_tick: signal(0),
            emptied_tick: signal(0),
            focus_tick: signal(0),
            labels: signal(HashMap::new()),
            feeds: stored(HashMap::new()),
            pending: stored(HashMap::new()),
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

    pub(crate) fn hear(&self, update: Update) {
        match update {
            Update::Terminals(shells) => {
                self.feeds.with(|feeds| feeds.retain(|id, _| shells.iter().any(|shell| &shell.id == id)));
                self.adopt(&shells);
                self.listed.set(shells);
            }
            Update::TerminalOpened { shell, tag } => {
                if !self.listed.with_untracked(|all| all.iter().any(|known| known.id == shell.id)) {
                    self.listed.update(|all| all.push(shell.clone()));
                }
                if let Some(pane) = tag.as_deref().and_then(PaneId::of_tag) {
                    self.pending.with(|pending| pending.remove(&pane));
                    if !self.change(|tabs| tabs.opened(pane, shell.id.clone())) {
                        self.ask(Call::CloseTerminal { terminal: shell.id });
                        return;
                    }
                }
                self.adopt(&self.listed.get_untracked());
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
        let mut tabs = self.tabs.get_untracked();
        if tabs.known(shells, self.scope.get_untracked().as_ref()) {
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

    /// Loopback ports of currently running Alton-managed dev servers on this host (untracked).
    pub(crate) fn running_dev_server_ports_untracked(&self) -> Vec<u16> {
        self.listed.with_untracked(|all| running_dev_server_ports(all))
    }

    /// Focuses `terminal` inside Alton's Terminal stage and reveals it.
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
            self.ask(Call::CloseTerminal { terminal: terminal.clone() });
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
        self.wait(pane, Opening::Run { session, command });
        self.reveal_tick.update(|tick| *tick += 1);
        self.refocus();
    }

    /// Runs one way `agent` signs in, its own login, in a tab of its own and reveals Terminal.
    pub(crate) fn sign_in(&self, agent: String, way: String) {
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::SignIn { agent, way });
        self.reveal_tick.update(|tick| *tick += 1);
        self.refocus();
    }

    pub(crate) fn new_tab(&self, start: Start) {
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::Shell(start));
    }

    pub(crate) fn split(&self, across: Across, start: Start) {
        if let Some(pane) = self.change(|tabs| tabs.split(across)) {
            self.wait(pane, Opening::Shell(start));
        }
    }

    fn wait(&self, pane: PaneId, opening: Opening) {
        self.pending.with(|pending| pending.insert(pane, Waiting { opening, asked_at: None }));
    }

    /// The view of `pane`, which waits for what it opens, took the size `size`: what it opens is
    /// asked for at that size, the first time.
    pub(crate) fn measured(&self, pane: PaneId, size: Cells) {
        let first = self.pending.with(|pending| {
            let waiting = pending.get_mut(&pane).filter(|waiting| waiting.asked_at.is_none())?;
            waiting.asked_at = Some(size);
            Some(waiting.opening.clone())
        });
        if let Some(opening) = first {
            self.ask_to_open(pane, opening, size);
        }
    }

    /// Asks the host for what `pane` opens, at `size`. A command the host did not hear goes with
    /// its pane, as one that may have run does once the link is back ([`Shells::connected`]); a
    /// shell is asked for again then.
    fn ask_to_open(&self, pane: PaneId, opening: Opening, size: Cells) {
        let (size, tag) = (if size.usable() { size } else { SIZE }, Some(pane.tag()));
        let (call, runs) = match opening {
            Opening::Shell(Start { session, projects }) => (Call::OpenTerminal { session, projects, size, tag }, false),
            Opening::Run { session, command } => (Call::Run { session, command, size, tag }, true),
            Opening::SignIn { agent, way } => (Call::SignIn { agent, way, size, tag }, true),
        };
        if !self.client.with(|client| client.ask(call)) && runs {
            self.close_pane(pane);
        }
    }

    pub(crate) fn connected(&self) {
        let asked: Vec<(PaneId, Opening, Cells)> = self.pending.with(|pending| {
            pending
                .iter()
                .filter_map(|(pane, waiting)| Some((*pane, waiting.opening.clone(), waiting.asked_at?)))
                .collect()
        });
        for (pane, opening, size) in asked {
            match opening {
                Opening::Shell(_) => self.ask_to_open(pane, opening, size),
                Opening::Run { .. } | Opening::SignIn { .. } => self.close_pane(pane),
            }
        }
    }

    pub(crate) fn close_pane(&self, pane: PaneId) {
        self.pending.with(|pending| pending.remove(&pane));
        if let Some(shell) = self.change(|tabs| tabs.close(pane)) {
            self.ask(Call::CloseTerminal { terminal: shell });
        }
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.notify_emptied();
        }
    }

    pub(crate) fn close_tab(&self, at: usize) {
        for shell in self.change(|tabs| tabs.close_tab(at)) {
            self.ask(Call::CloseTerminal { terminal: shell });
        }
        self.pending.with(|pending| pending.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_pane(*pane))));
        self.labels.update(|labels| labels.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_pane(*pane))));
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

    pub(crate) fn shell(&self, id: &TerminalId) -> Option<Shell> {
        self.listed.with(|all| all.iter().find(|shell| &shell.id == id).cloned())
    }

    pub(crate) fn mounted(&self, id: &TerminalId, view: ComponentRef<Terminal>) {
        self.feeds.with(|feeds| {
            let feed = feeds.entry(id.clone()).or_default();
            (feed.view, feed.sized, feed.last_sent, feed.deferred) = (Some(view), false, None, None);
        });
        self.ask(Call::AttachTerminal { terminal: id.clone() });
    }

    /// Records the viewport's cell dimensions, flushing buffered output immediately while
    /// optionally deferring `Call::Resize` until an active divider/stage drag finishes and
    /// deduplicating identical sizes.
    pub(crate) fn sized_maybe_deferred(&self, id: &TerminalId, size: Cells, defer: bool) {
        let should_send = self.feeds.with(|feeds| feeds.entry(id.clone()).or_default().record_size(size, defer));
        if should_send {
            self.ask(Call::Resize { terminal: id.clone(), size });
        }
    }

    /// Sends the most recent deferred `Call::Resize` for `id` once dragging finishes.
    pub(crate) fn flush_deferred_resize(&self, id: &TerminalId) {
        let next = self.feeds.with(|feeds| feeds.get_mut(id)?.take_deferred());
        if let Some(size) = next {
            self.ask(Call::Resize { terminal: id.clone(), size });
        }
    }

    pub(crate) fn unmounted(&self, id: &TerminalId) {
        self.feeds.with(|feeds| {
            if let Some(feed) = feeds.get_mut(id) {
                (feed.view, feed.sized, feed.last_sent, feed.deferred) = (None, false, None, None);
                feed.waiting.clear();
            }
        });
        if self.listed.with_untracked(|all| all.iter().any(|shell| &shell.id == id)) {
            self.ask(Call::DetachTerminal { terminal: id.clone() });
        }
    }

    pub(crate) fn typed(&self, id: &TerminalId, data: &str) {
        self.ask(Call::Input { terminal: id.clone(), data: Bytes(data.as_bytes().to_vec()) });
    }

    pub(crate) fn clear_input(&self, id: &TerminalId) {
        self.feeds.with(|feeds| {
            if let Some(api) = feeds.get(id).and_then(Feed::api) {
                api.clear_input();
            }
        });
    }

    pub(crate) fn focused_pane(&self) -> Option<PaneId> {
        self.tabs.with(Tabs::focused)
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
        self.typed(&id, data);
        self.clear_input(&id);
    }
}

/// Loopback ports of all running Alton-managed dev servers in `shells`.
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Start {
    pub session: Option<SessionId>,
    pub projects: Vec<ProjectId>,
}
