//! The system bars and floating bottom docks for sessions on phones and tablets.

use std::rc::Rc;

use alton_proto::SessionId;
use nsh_core::prelude::*;

use super::super::{
    github, looking,
    panels::rex,
    settings::{self, Open},
    simulator, terminal, tray,
};
use super::chrome::{
    any_rex_shown, away, away_for, bar_title, beside, list_away, new_session, new_session_label, quota_entries,
    start_new_rex,
};
use super::goals;
use crate::{
    desk::Desk,
    host::Host,
    stage::SurfaceId,
    ui::{BarAction, BarButton, BarTitle, Icon, LineField, PageBar, capsule, capsule_button, quota_button_spoken},
};

/// The GitHub and New Rex button glyphs on iOS, the ones Alton draws elsewhere: SF Symbols has neither.
static PULL_REQUEST: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| Icon::PullRequest.bar_symbol());
static REX_NEW: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| Icon::RexNew.bar_symbol());
static CROSSHAIR: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| Icon::Crosshair.bar_symbol());

/// What the system's bar over the list and over a session holds (phones and tablets).
#[derive(Clone, Copy)]
pub(super) struct Bars {
    desk: Desk,
    field: LineField,
    open: Open,
    gh: github::Open,
    rex: rex::Open,
    goals: goals::Open,
    composing: Signal<bool>,
    quota: Signal<bool>,
    terminal_host: Signal<Option<Host>>,
}

fn screen_symbol(host: Host) -> &'static str {
    if host.asking() {
        "display.trianglebadge.exclamationmark"
    } else if host.looking().is_some() {
        "display"
    } else {
        "monochrome:display"
    }
}

impl Bars {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        desk: Desk,
        field: LineField,
        open: Open,
        gh: github::Open,
        rex: rex::Open,
        goals: goals::Open,
        composing: Signal<bool>,
        quota: Signal<bool>,
        terminal_host: Signal<Option<Host>>,
    ) -> Self {
        Self { desk, field, open, gh, rex, goals, composing, quota, terminal_host }
    }

    fn new_session(self) -> BarButton {
        let Self { desk, field, rex, goals, composing, .. } = self;
        BarButton::new(
            "new-session",
            Icon::Compose,
            "square.and.pencil",
            move || new_session_label(desk, rex),
            move || new_session(desk, field, composing, rex, goals),
        )
        .shown_when(move || desk.current().has_host())
    }

    fn goals_button(self) -> BarButton {
        let Self { desk, rex, goals, .. } = self;
        BarButton::new(
            "goals",
            Icon::Crosshair,
            &CROSSHAIR,
            move || {
                let open = goals::open_goal_count(desk);
                if open > 0 { SharedString::from(format!("Goals ({open} open)")) } else { "Goals".into() }
            },
            move || goals.toggle_board(desk, rex),
        )
        .shown_when(move || !desk.projects().is_empty())
        .open_while(move || goals.is_active(), &CROSSHAIR)
    }

    fn new_rex(self) -> BarButton {
        let Self { desk, rex, .. } = self;
        BarButton::new(
            "new-rex-pane",
            Icon::RexNew,
            &REX_NEW,
            || "New Rex session".into(),
            move || start_new_rex(desk, rex),
        )
        .shown_when(move || any_rex_shown(desk))
    }

    fn screen(self) -> BarButton {
        let desk = self.desk;
        let actions = move || {
            looking::screen_hosts(desk)
                .into_iter()
                .map(|host| BarAction {
                    key: format!("look-at-screen:{}", host.key()).into(),
                    icon: Icon::Screen,
                    symbol: screen_symbol(host),
                    name: looking::host_action_name(host),
                    checked: false,
                    press: Rc::new(move || looking::look_at(desk, host)),
                })
                .collect()
        };
        BarButton::menu(
            "look-at-screen",
            Icon::Screen,
            "monochrome:display",
            move || looking::button_name(desk),
            actions,
        )
        .press_single()
        .shown_when(move || !looking::screen_hosts(desk).is_empty())
        .waiting(move || looking::any_asking(desk), "display.trianglebadge.exclamationmark")
        .open_while(move || looking::active_host(desk).is_some(), "display")
    }

    /// The unified computer menu on phones: Screen (when available), Simulator (when available),
    /// and Terminal — grouped under one bar button so the composer stays uncrowded.
    fn computer(self) -> BarButton {
        let desk = self.desk;
        let host = move || desk.current();
        let name = move || {
            SharedString::from(if looking::any_asking(desk) {
                "Computer tools: a computer is asking"
            } else {
                "Computer tools"
            })
        };
        let actions = move || {
            let host = host();
            let screens = looking::screen_hosts(desk);
            let mut items = Vec::with_capacity(screens.len() + 2);
            if screens.len() == 1 {
                let target = screens[0];
                let label = if target.asking() { "Screen: its system is asking" } else { "Screen" };
                items.push(BarAction {
                    key: "look-at-screen".into(),
                    icon: Icon::Screen,
                    symbol: screen_symbol(target),
                    name: label.into(),
                    checked: false,
                    press: Rc::new(move || looking::look_at(desk, target)),
                });
            } else {
                for target in screens {
                    items.push(BarAction {
                        key: format!("look-at-screen:{}", target.key()).into(),
                        icon: Icon::Screen,
                        symbol: screen_symbol(target),
                        name: format!("Screen \u{00b7} {}", looking::host_action_name(target)).into(),
                        checked: false,
                        press: Rc::new(move || looking::look_at(desk, target)),
                    });
                }
            }
            let stage = desk.stage();
            let sims = host.simulators();
            if sims.current().is_some() {
                let open = stage.is_surface_open(&SurfaceId::simulator());
                items.push(BarAction {
                    key: simulator::KEY.into(),
                    icon: Icon::Phone,
                    symbol: if open { "iphone" } else { "monochrome:iphone" },
                    name: simulator::name(sims),
                    checked: open,
                    press: Rc::new(move || {
                        stage.toggle(SurfaceId::simulator());
                    }),
                });
            }
            let term_host = self.terminal_host.get().unwrap_or(host);
            let shells = term_host.shells();
            items.push(BarAction {
                key: terminal::KEY.into(),
                icon: Icon::Terminal,
                symbol: "terminal",
                name: terminal::name(stage, shells),
                checked: stage.is_surface_open(&SurfaceId::terminal()),
                press: Rc::new(move || {
                    stage.toggle(SurfaceId::terminal());
                }),
            });
            items
        };
        let stage = desk.stage();
        BarButton::menu("computer-tools", Icon::Computer, "monochrome:display", name, actions)
            .shown_when(move || host().has_host() || !looking::screen_hosts(desk).is_empty())
            .waiting(move || looking::any_asking(desk), "display.trianglebadge.exclamationmark")
            .open_while(move || stage.is_open() || looking::active_host(desk).is_some(), "display")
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
        .shown_when(move || desk.current().github_shown())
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
        .shown_when(move || !quota_entries(desk).is_empty())
    }

    fn title(self) -> impl Fn() -> SharedString + Copy + 'static {
        let desk = self.desk;
        move || {
            if !desk.hosts().iter().any(Host::has_host) {
                return SharedString::default();
            }
            match list_away(desk) {
                away if !away.is_empty() => away,
                _ => "Sessions".into(),
            }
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
        let Self { desk, rex, goals, composing, .. } = self;
        when(
            move || {
                desk.current().shown_session().is_none()
                    && !rex.is_active()
                    && !goals.is_active()
                    && !composing.get()
                    && keyboard_height().0 == 0.0
            },
            move || {
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(capsule([
                        self.settings(),
                        self.goals_button(),
                        self.github(),
                        self.computer(),
                        self.quota(),
                    ]))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(capsule_button(self.new_session()))
                            .child(capsule_button(self.new_rex())),
                    )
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
            .child(capsule([self.settings(), self.goals_button(), self.github()]))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(capsule_button(self.new_session()))
                    .child(capsule_button(self.new_rex())),
            )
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
            BarButton::new("toggle-sessions", Icon::Sidebar, "sidebar.left", named, move || desk.set_side(None));
        let rex_open = self.rex;
        let goals_open = self.goals;
        let title = move || {
            let active_host = rex_open.active().map(|active| active.host()).unwrap_or_else(|| desk.current());
            match away_for(desk, active_host) {
                away if !away.is_empty() => BarTitle::plain(away),
                _ => goals_open
                    .desktop_bar_title(desk)
                    .or_else(|| rex_open.bar_title())
                    .or_else(|| desk.current().shown_session().as_ref().map(bar_title))
                    .unwrap_or_default(),
            }
        };
        let hidden = move || !beside(desk);
        let new = self.new_session().shown_when(move || desk.current().has_host() && hidden());
        let new_rex = self.new_rex().shown_when(move || any_rex_shown(desk) && hidden());
        let open = move || {
            let host = desk.current();
            host.open_session().map(|session| (host, session.id))
        };
        let results = tray::bar_button(open);
        let [simulator, terminal] = self.tools();
        let trail = [
            self.settings().shown_when(hidden),
            self.goals_button().shown_when(move || !desk.projects().is_empty() && hidden()),
            self.github().shown_when(hidden),
            results,
            self.screen(),
            simulator,
            terminal,
            new,
            new_rex,
        ];
        PageBar::titled(title).lead(toggle).trail(trail)
    }

    /// The tools that open the simulator and the terminal of the computer spoken to (tablets).
    fn tools(self) -> [BarButton; 2] {
        let stage = self.desk.stage();
        let host = move || self.desk.current();
        let term_host = self.terminal_host;
        let active_term = move || term_host.get().unwrap_or_else(host);
        let simulator = simulator::bar_button(stage, move || host().simulators());
        [simulator, terminal::bar_button(stage, move || active_term().shells())]
    }

    pub(super) fn session(self, host: Host, id: impl Fn() -> SessionId + Copy + 'static) -> PageBar {
        let desk = self.desk;
        let title = move || match away(desk) {
            away if !away.is_empty() => away,
            _ => host.session(&id()).map(|session| SharedString::from(session.title)).unwrap_or_default(),
        };
        let results = tray::bar_button(move || Some((host, id())));
        PageBar::new(title).trail([results, self.computer(), self.new_session()])
    }

    pub(super) fn rex_page(self) -> PageBar {
        let rex_open = self.rex;
        let refresh = BarButton::new(
            "refresh-rex",
            Icon::Refresh,
            "arrow.clockwise",
            || "Refresh Rex".into(),
            move || rex_open.refresh_active(),
        );
        PageBar::new(move || rex_open.active().map(|active| active.page_title()).unwrap_or_default())
            .trail([refresh, self.new_session()])
    }

    pub(super) fn goals_page(self) -> PageBar {
        let desk = self.desk;
        let goals_open = self.goals;
        PageBar::new(move || goals_open.page_title(desk))
    }
}
