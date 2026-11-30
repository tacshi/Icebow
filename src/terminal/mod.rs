mod layout;

use std::collections::HashMap;

use nsh_base::{Terminal, TerminalApi};
use nsh_core::prelude::*;
use tern_client::{Client, Update};
use tern_proto::{Bytes, Call, Cells, ProjectId, SessionId, Shell, TerminalId};

pub(crate) use self::layout::{Across, Divider, Rect, Slot, TabHead, Way};
use self::layout::{PaneId, Tabs, in_scope};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Closed,
    Float,
    Full,
}

#[derive(Default)]
struct Feed {
    view: Option<ComponentRef<Terminal>>,
    waiting: Vec<u8>,
}

impl Feed {
    fn api(&self) -> Option<std::rc::Rc<TerminalApi>> {
        self.view.and_then(|view| view.api::<TerminalApi>())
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
    rang: Signal<bool>,
    float: Signal<Option<(f32, f32)>>,
    feeds: Stored<HashMap<TerminalId, Feed>>,
    pending: Stored<HashMap<PaneId, Opening>>,
}

#[derive(Clone)]
enum Opening {
    Shell(Start),
    Run,
}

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
            rang: signal(false),
            float: signal(None),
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

    pub(crate) fn rang(&self) -> bool {
        self.rang.get()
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

    fn open(&self, start: Start) {
        self.show();
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.new_tab(start);
        }
    }

    pub(crate) fn run(&self, session: SessionId, command: String) -> bool {
        self.show();
        let pane = self.change(Tabs::new_tab);
        let asked =
            self.client.with(|client| client.ask(Call::Run { session, command, size: SIZE, tag: Some(pane.tag()) }));
        match asked {
            true => drop(self.pending.with(|pending| pending.insert(pane, Opening::Run))),
            false => self.close_pane(pane),
        }
        asked
    }

    fn show(&self) {
        self.rang.set(false);
        self.mode.set(self.opens_as.get_untracked());
    }

    pub(crate) fn close(&self) {
        self.mode.set(Mode::Closed);
    }

    pub(crate) fn toggle_full(&self) {
        let next = if self.mode.get_untracked() == Mode::Full { Mode::Float } else { Mode::Full };
        self.opens_as.set(next);
        self.mode.set(next);
    }

    pub(crate) fn new_tab(&self, start: Start) {
        let pane = self.change(Tabs::new_tab);
        self.start_in(pane, start);
    }

    pub(crate) fn split(&self, across: Across, start: Start) {
        if let Some(pane) = self.change(|tabs| tabs.split(across)) {
            self.start_in(pane, start);
        }
    }

    fn start_in(&self, pane: PaneId, start: Start) {
        self.pending.with(|pending| pending.insert(pane, Opening::Shell(start.clone())));
        self.ask_to_open(pane, start);
    }

    fn ask_to_open(&self, pane: PaneId, start: Start) {
        let Start { session, projects } = start;
        self.ask(Call::OpenTerminal { session, projects, size: SIZE, tag: Some(pane.tag()) });
    }

    pub(crate) fn connected(&self) {
        let waiting: Vec<(PaneId, Opening)> =
            self.pending.with(|pending| pending.iter().map(|(pane, opening)| (*pane, opening.clone())).collect());
        for (pane, opening) in waiting {
            match opening {
                Opening::Shell(start) => self.ask_to_open(pane, start),
                Opening::Run => self.close_pane(pane),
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
        if self.tabs.with_untracked(Tabs::is_empty) {
            self.close();
        }
    }

    pub(crate) fn show_tab(&self, at: usize) {
        self.tabs.update(|tabs| tabs.show(at));
    }

    pub(crate) fn step_tab(&self, by: isize) {
        self.tabs.update(|tabs| tabs.step_tab(by));
    }

    pub(crate) fn focus(&self, pane: PaneId) {
        if self.tabs.with_untracked(|tabs| tabs.focused()) != Some(pane) {
            self.tabs.update(|tabs| tabs.focus(pane));
        }
    }

    pub(crate) fn go(&self, way: Way) {
        self.tabs.update(|tabs| tabs.go(way));
    }

    pub(crate) fn resize_split(&self, path: &[bool], at: f32) {
        self.tabs.update(|tabs| tabs.resize(path, at));
    }

    pub(crate) fn shell(&self, id: &TerminalId) -> Option<Shell> {
        self.listed.with(|all| all.iter().find(|shell| &shell.id == id).cloned())
    }

    pub(crate) fn mounted(&self, id: &TerminalId, view: ComponentRef<Terminal>) {
        self.feeds.with(|feeds| feeds.entry(id.clone()).or_default().view = Some(view));
        self.ask(Call::AttachTerminal { terminal: id.clone() });
    }

    pub(crate) fn laid_out(&self, id: &TerminalId) {
        self.feeds.with(|feeds| feeds.entry(id.clone()).or_default().flush());
    }

    pub(crate) fn unmounted(&self, id: &TerminalId) {
        self.feeds.with(|feeds| {
            if let Some(feed) = feeds.get_mut(id) {
                feed.view = None;
            }
        });
        if self.listed.with_untracked(|all| all.iter().any(|shell| &shell.id == id)) {
            self.ask(Call::DetachTerminal { terminal: id.clone() });
        }
    }

    pub(crate) fn typed(&self, id: &TerminalId, data: &str) {
        self.ask(Call::Input { terminal: id.clone(), data: Bytes(data.as_bytes().to_vec()) });
    }

    pub(crate) fn sized(&self, id: &TerminalId, size: Cells) {
        if size.usable() {
            self.ask(Call::Resize { terminal: id.clone(), size });
        }
    }

    pub(crate) fn bell(&self) {
        if self.mode.get_untracked() == Mode::Closed {
            self.rang.set(true);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Start {
    pub session: Option<SessionId>,
    pub projects: Vec<ProjectId>,
}
