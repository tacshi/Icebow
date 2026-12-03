//! The system bars and floating bottom docks for sessions on phones and tablets.

use std::rc::Rc;

use gannet_proto::SessionId;
use nsh_core::prelude::*;

use super::{
    super::{
        github,
        settings::{self, Open},
        simulator, terminal, tray,
    },
    away, bar_title, beside, new_session, quota_entries, screen_name, shows_screen,
};
use crate::{
    desk::Desk,
    host::Host,
    ui::{
        BarAction, BarButton, BarTitle, Dot, Icon, LineField, PageBar, QuotaTone, capsule, capsule_button,
        quota_button_spoken, worst_quota_tone,
    },
};

/// The GitHub button's glyph on iOS, the one Gannet draws elsewhere: SF Symbols has no pull request.
static PULL_REQUEST: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| Icon::PullRequest.bar_symbol());

/// What the system's bar over the list and over a session holds (phones and tablets).
#[derive(Clone, Copy)]
pub(super) struct Bars {
    pub desk: Desk,
    pub field: LineField,
    pub open: Open,
    pub gh: github::Open,
    pub composing: Signal<bool>,
    pub quota: Signal<bool>,
    pub terminal_host: Signal<Option<Host>>,
}

impl Bars {
    fn new_session(self) -> BarButton {
        let Self { desk, field, composing, .. } = self;
        BarButton::new(
            "new-session",
            Icon::Compose,
            "square.and.pencil",
            || "New session".into(),
            move || new_session(desk, field, composing),
        )
        .shown_when(move || desk.current().has_host())
    }

    fn screen(self) -> BarButton {
        let host = move || self.desk.current();
        BarButton::new(
            "look-at-screen",
            Icon::Screen,
            "display",
            move || screen_name(host()),
            move || host().look_at_screen(),
        )
        .shown_when(move || shows_screen(host()))
        .waiting(move || host().asking(), "display.trianglebadge.exclamationmark")
    }

    /// The unified computer menu on phones: Screen (when available), Simulator (when available),
    /// and Terminal — grouped under one bar button so the composer stays uncrowded.
    fn computer(self) -> BarButton {
        let host = move || self.desk.current();
        let name = move || {
            SharedString::from(if host().asking() { "Computer tools: its system is asking" } else { "Computer tools" })
        };
        let actions = move || {
            let host = host();
            let mut items = Vec::with_capacity(3);
            if shows_screen(host) {
                let symbol = if host.asking() { "display.trianglebadge.exclamationmark" } else { "display" };
                items.push(BarAction {
                    key: "look-at-screen",
                    icon: Icon::Screen,
                    symbol,
                    name: screen_name(host),
                    checked: false,
                    press: Rc::new(move || host.look_at_screen()),
                });
            }
            let sims = host.simulators();
            if sims.current().is_some() {
                items.push(BarAction {
                    key: simulator::KEY,
                    icon: Icon::Phone,
                    symbol: "iphone",
                    name: simulator::name(sims),
                    checked: sims.is_open(),
                    press: Rc::new(move || sims.toggle()),
                });
            }
            let term_host = self.terminal_host.get().unwrap_or(host);
            let shells = term_host.shells();
            let start = if term_host == host { host.shell_start() } else { crate::terminal::Start::default() };
            items.push(BarAction {
                key: terminal::KEY,
                icon: Icon::Terminal,
                symbol: "terminal",
                name: terminal::name(shells),
                checked: shells.is_open(),
                press: Rc::new(move || {
                    shells.toggle(start.clone());
                }),
            });
            items
        };
        let term_host = self.terminal_host;
        BarButton::menu("computer-tools", Icon::Screen, "display", name, actions)
            .shown_when(move || host().has_host())
            .waiting(move || host().asking(), "display.trianglebadge.exclamationmark")
            .open_while(
                move || host().simulators().is_open() || term_host.get().unwrap_or_else(host).shells().is_open(),
                "display",
            )
    }

    fn settings(self) -> BarButton {
        let Self { desk, open, .. } = self;
        let first = move || open.set(Some(settings::first(desk)));
        BarButton::new("open-settings", Icon::Settings, "gearshape", || "Settings".into(), first)
    }

    fn github(self) -> BarButton {
        let Self { desk, gh, .. } = self;
        BarButton::new(
            "open-github",
            Icon::PullRequest,
            &PULL_REQUEST,
            || "GitHub".into(),
            move || {
                github::open_default(desk.current(), gh);
            },
        )
        .shown_when(move || desk.current().has_host())
    }

    fn quota(self) -> BarButton {
        let Self { desk, quota, .. } = self;
        BarButton::new(
            "open-quota",
            Icon::Gauge,
            "gauge.medium",
            move || quota_button_spoken(&quota_entries(desk)),
            move || quota.set(true),
        )
        .shown_when(move || quota_entries(desk).iter().any(|entry| entry.quota.is_some()))
        .dot_when(move || match worst_quota_tone(&quota_entries(desk)) {
            Some(QuotaTone::Spent) => Some(Dot::Danger),
            Some(QuotaTone::Low) => Some(Dot::Attention),
            _ => None,
        })
    }

    fn title(self) -> impl Fn() -> SharedString + Copy + 'static {
        let desk = self.desk;
        move || match away(desk) {
            _ if !desk.current().has_host() => SharedString::default(),
            away if !away.is_empty() => away,
            _ => "Sessions".into(),
        }
    }

    /// The list's bar on a phone: just its title; its controls sit in [`Bars::dock`] at the
    /// bottom where the thumb is.
    pub(super) fn list(self) -> PageBar {
        PageBar::new(self.title())
    }

    /// The list's buttons on a phone, down where the thumb is: utility actions in a floating
    /// capsule on the leading side and New session as a matching round button on the trailing
    /// side, while the list shows and the keyboard is down.
    pub(super) fn dock(self) -> impl IntoElement {
        let Self { desk, composing, .. } = self;
        when(
            move || desk.current().open_session().is_none() && !composing.get() && keyboard_height().0 == 0.0,
            move || {
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(capsule([self.settings(), self.github(), self.computer(), self.quota()]))
                    .child(capsule_button(self.new_session()))
            },
        )
    }

    /// The new-session page's bar on a phone.
    pub(super) fn composing(self) -> PageBar {
        let desk = self.desk;
        let title = move || match away(desk) {
            away if !away.is_empty() => away,
            _ => "New session".into(),
        };
        PageBar::new(title).trail([self.computer()])
    }

    /// The sessions beside the open one (tablets): just its title at the top; its controls sit at
    /// the bottom of the sidebar in [`Bars::side_dock`] so the title is never squeezed.
    pub(super) fn side(self) -> PageBar {
        PageBar::new(self.title())
    }

    /// The sidebar's controls on a tablet, down where the thumb is: utility actions in a floating
    /// glass capsule on the leading side, and New session as a matching round glass button on the
    /// trailing side.
    pub(super) fn side_dock(self) -> impl IntoElement {
        view()
            .flex_1()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(capsule([self.settings(), self.github()]))
            .child(capsule_button(self.new_session()))
    }

    /// The open session beside the sessions (tablets): its title, the button
    /// that shows or hides the sessions, and while they are hidden what
    /// their bar holds.
    pub(super) fn pane(self) -> PageBar {
        let desk = self.desk;
        let named = move || {
            SharedString::from(if desk.side() { "Hide the list of sessions" } else { "Show the list of sessions" })
        };
        let toggle =
            BarButton::new("toggle-sessions", Icon::Sidebar, "sidebar.left", named, move || desk.toggle_side());
        let title = move || match away(desk) {
            away if !away.is_empty() => BarTitle::plain(away),
            _ => desk.current().open_session().as_ref().map(bar_title).unwrap_or_default(),
        };
        let hidden = move || !beside(desk);
        let new = self.new_session().shown_when(move || desk.current().has_host() && hidden());
        let open = move || {
            let host = desk.current();
            host.open_session().map(|session| (host, session.id))
        };
        let results = tray::bar_button(open);
        let [simulator, terminal] = self.tools();
        let trail = [
            results,
            self.screen(),
            simulator,
            terminal,
            self.settings().shown_when(hidden),
            self.github().shown_when(hidden),
            new,
        ];
        PageBar::titled(title).lead(toggle).trail(trail)
    }

    /// The tools that open the simulator and the terminal of the computer spoken to (tablets).
    fn tools(self) -> [BarButton; 2] {
        let host = move || self.desk.current();
        let term_host = self.terminal_host;
        let active_term = move || term_host.get().unwrap_or_else(host);
        let start = move || {
            let h = active_term();
            if h == host() { h.shell_start() } else { crate::terminal::Start::default() }
        };
        let simulator = simulator::bar_button(move || host().simulators());
        [simulator, terminal::bar_button(move || active_term().shells(), start)]
    }

    pub(super) fn session(self, host: Host, id: SessionId) -> PageBar {
        let desk = self.desk;
        let id = stored(id);
        let title = move || match away(desk) {
            away if !away.is_empty() => away,
            _ => host.session(&id.get()).map(|session| SharedString::from(session.title)).unwrap_or_default(),
        };
        let results = tray::bar_button(move || Some((host, id.get())));
        PageBar::new(title).trail([results, self.computer(), self.new_session()])
    }
}
