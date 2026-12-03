mod layout;

use std::collections::HashMap;

use gannet_client::{Client, Update};
use gannet_proto::{Bytes, Call, Cells, ProjectId, SessionId, Shell, TerminalId};
use nsh_base::{Terminal, TerminalApi};
use nsh_core::prelude::*;

pub(crate) use self::layout::{Across, Divider, PaneId, Rect, Slot, TabHead, Way};
use self::layout::{Tabs, in_scope};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Closed,
    Float,
    Full,
}

/// What a shell printed, on its way to the view that shows it: kept until the view has its size,
/// so that it is drawn at the size the shell drew it for, not the emulator's first one, nor while
/// the view is hidden and has none.
#[derive(Default)]
struct Feed {
    view: Option<ComponentRef<Terminal>>,
    sized: bool,
    waiting: Vec<u8>,
}

const MAX_WAITING: usize = 512 * 1024;

impl Feed {
    fn api(&self) -> Option<std::rc::Rc<TerminalApi>> {
        self.view.filter(|_| self.sized).and_then(|view| view.api::<TerminalApi>())
    }

    fn take(&mut self, data: &[u8], fresh: bool) {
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
}

#[derive(Clone, Copy)]
pub(crate) struct Shells {
    client: Stored<Client>,
    listed: Signal<Vec<Shell>>,
    scope: Signal<Option<SessionId>>,
    tabs: Signal<Tabs>,
    mode: Signal<Mode>,
    opens_as: Signal<Mode>,
    float: Signal<Option<(f32, f32)>>,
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
            mode: signal(Mode::Closed),
            opens_as: signal(Mode::Float),
            float: signal(None),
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
            Update::Copied { text, .. } => drop(set_clipboard(text)),
            _ => {}
        }
    }

    /// Gives the shells their tabs, the agent's of the session in view among them, and puts the
    /// terminal away once none is left.
    fn adopt(&self, shells: &[Shell]) {
        let mut tabs = self.tabs.get_untracked();
        if tabs.known(shells, self.scope.get_untracked().as_ref()) {
            self.tabs.set(tabs);
        }
        if self.tabs.with_untracked(Tabs::is_empty) && self.mode.get_untracked() != Mode::Closed {
            self.close();
        }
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

    pub(crate) fn focus_tick(&self) -> u64 {
        self.focus_tick.get()
    }

    pub(crate) fn refocus(&self) {
        self.focus_tick.update(|tick| *tick += 1);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.mode.get() != Mode::Closed
    }

    /// Whether it fills the window when it shows, as it does still while it goes away.
    pub(crate) fn full(&self) -> bool {
        self.opens_as.get() == Mode::Full
    }

    pub(crate) fn float_size(&self) -> Option<(f32, f32)> {
        self.float.get()
    }

    pub(crate) fn size_float(&self, width: f32, height: f32) {
        self.float.set(Some((width, height)));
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

    /// Opens it, or puts it away when it is open; says whether it is open now.
    pub(crate) fn toggle(&self, start: Start) -> bool {
        let opening = self.mode.get_untracked() == Mode::Closed;
        if opening {
            self.open(start);
        } else {
            self.close();
        }
        opening
    }

    pub(crate) fn open_as(&self, start: Start, full: bool) {
        let mode = if full { Mode::Full } else { Mode::Float };
        self.opens_as.set(mode);
        self.open(start);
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

    fn open(&self, start: Start) {
        self.show();
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.new_tab(start);
        }
    }

    /// Runs `command` for `session` in a tab of its own.
    pub(crate) fn run(&self, session: SessionId, command: String) {
        self.show();
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::Run { session, command });
    }

    /// Runs one way `agent` signs in, its own login, in a tab of its own.
    pub(crate) fn sign_in(&self, agent: String, way: String) {
        self.show();
        let pane = self.change(Tabs::new_tab);
        self.wait(pane, Opening::SignIn { agent, way });
    }

    fn show(&self) {
        self.mode.set(self.opens_as.get_untracked());
        self.refocus();
    }

    pub(crate) fn close(&self) {
        self.mode.set(Mode::Closed);
    }

    pub(crate) fn toggle_full(&self) {
        let next = if self.mode.get_untracked() == Mode::Full { Mode::Float } else { Mode::Full };
        self.opens_as.set(next);
        self.mode.set(next);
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
            self.close();
        }
    }

    pub(crate) fn close_tab(&self, at: usize) {
        for shell in self.change(|tabs| tabs.close_tab(at)) {
            self.ask(Call::CloseTerminal { terminal: shell });
        }
        self.pending.with(|pending| pending.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_pane(*pane))));
        self.labels.update(|labels| labels.retain(|pane, _| self.tabs.with_untracked(|tabs| tabs.has_pane(*pane))));
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.close();
        }
    }

    pub(crate) fn show_tab(&self, at: usize) {
        self.tabs.update(|tabs| tabs.show(at));
        self.refocus();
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

    pub(crate) fn shell(&self, id: &TerminalId) -> Option<Shell> {
        self.listed.with(|all| all.iter().find(|shell| &shell.id == id).cloned())
    }

    pub(crate) fn mounted(&self, id: &TerminalId, view: ComponentRef<Terminal>) {
        self.feeds.with(|feeds| {
            let feed = feeds.entry(id.clone()).or_default();
            (feed.view, feed.sized) = (Some(view), false);
        });
        self.ask(Call::AttachTerminal { terminal: id.clone() });
    }

    /// The view of shell `id` took the size `size`: the shell takes it too, and what it printed
    /// before is drawn.
    pub(crate) fn sized(&self, id: &TerminalId, size: Cells) {
        self.feeds.with(|feeds| {
            let feed = feeds.entry(id.clone()).or_default();
            feed.sized = true;
            feed.flush();
        });
        if size.usable() {
            self.ask(Call::Resize { terminal: id.clone(), size });
        }
    }

    pub(crate) fn unmounted(&self, id: &TerminalId) {
        self.feeds.with(|feeds| {
            if let Some(feed) = feeds.get_mut(id) {
                (feed.view, feed.sized) = (None, false);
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
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Start {
    pub session: Option<SessionId>,
    pub projects: Vec<ProjectId>,
}
