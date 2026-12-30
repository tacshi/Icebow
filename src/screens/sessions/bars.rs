//! The system bars and floating bottom docks for sessions on phones and tablets.

use std::rc::Rc;

use icebow_proto::SessionId;
use nsh_core::prelude::*;

use super::super::{
    github, looking,
    panels::rex,
    settings::{self, Open},
    simulator, terminal, tray,
};
use super::chrome::{
    Showing, any_rex_shown, away_badge, away_badge_for, bar_title, beside, effective_sidebar_tab, list_away_badge,
    list_showing_connecting, nav_bar_tab_bar, new_session, new_session_label, plugin_origin, quota_entries, showing,
    start_new_rex,
};
use super::{dock, files, team};
use crate::{
    desk::Desk,
    host::Host,
    i18n::{l, tr, tr_args},
    stage::SurfaceId,
    ui::{
        BarAction, BarButton, BarTitle, FoldPosture, Icon, LineField, PageBar, across, capsule, capsule_button,
        fold_posture, nav_bar_title, place_subtitle, quota_button_spoken,
    },
};

/// The GitHub and New Rex button glyphs on iOS, the ones Icebow draws elsewhere: SF Symbols has neither.
static PULL_REQUEST: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| Icon::PullRequest.bar_symbol());
static REX_NEW: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| Icon::RexNew.bar_symbol());

/// What the system's bar over the list and over a session holds (phones and tablets).
#[derive(Clone, Copy)]
pub(super) struct Bars {
    desk: Desk,
    field: LineField,
    open: Open,
    gh: github::Open,
    rex: rex::Open,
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

/// Minimum full-window width where `Bars::pane()` keeps hidden-sidebar utilities (`[settings,
/// github, screens, apps]`) inline when Stage is closed and the display is flat. Below this
/// (unfolded iPhone Duo at 951pt, 11-inch iPad portrait at 820–834pt, and narrow Split View),
/// utilities collapse into `pane-more`; full-width tablets (1024pt+, including 1080–1133pt
/// landscape iPads) have >=318pt of title budget even when every optional bar button is visible.
const PANE_INLINE_UTILITIES_MIN_WIDTH: f32 = 1024.0;

/// Whether `Bars::pane()` should collapse hidden-sidebar utilities (`[settings, github, screens,
/// apps]`) into a single overflow `More` menu so narrow split/Book navigation bars never crowd.
pub(super) fn should_collapse_pane_utilities(
    side_hidden: bool,
    stage_docked: bool,
    posture: FoldPosture,
    across_width: f32,
) -> bool {
    side_hidden
        && (stage_docked
            || matches!(posture, FoldPosture::Book { .. })
            || across_width < PANE_INLINE_UTILITIES_MIN_WIDTH)
}

impl Bars {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        desk: Desk,
        field: LineField,
        open: Open,
        gh: github::Open,
        rex: rex::Open,
        composing: Signal<bool>,
        quota: Signal<bool>,
        terminal_host: Signal<Option<Host>>,
    ) -> Self {
        Self { desk, field, open, gh, rex, composing, quota, terminal_host }
    }

    fn new_session(self) -> BarButton {
        let Self { desk, field, rex, composing, .. } = self;
        BarButton::new(
            "new-session",
            Icon::Compose,
            "square.and.pencil",
            move || new_session_label(desk, rex),
            move || new_session(desk, field, composing, rex),
        )
        .shown_when(move || desk.current().has_host())
    }

    /// The menu of every remote computer's screen on tablets; an empty one is not drawn.
    fn screens(self) -> BarButton {
        let desk = self.desk;
        let actions = move || {
            looking::screen_hosts(desk)
                .into_iter()
                .map(|host| BarAction {
                    key: format!("look-at-screen:{}", host.key()).into(),
                    icon: Icon::Screen,
                    symbol: screen_symbol(host),
                    logo: None,
                    name: looking::host_action_name(host),
                    checked: false,
                    press: Rc::new(move || looking::look_at(desk, host)),
                })
                .collect()
        };
        BarButton::menu("list-screens", Icon::Screen, "monochrome:display", move || looking::list_name(desk), actions)
            .waiting(move || looking::any_asking(desk), "display")
            .open_while(move || looking::active_host(desk).is_some(), "display")
    }

    /// The unified computer menu on phones: Screen (when available), Simulator (when available),
    /// and Terminal — grouped under one bar button so the composer stays uncrowded.
    fn computer(self) -> BarButton {
        let desk = self.desk;
        let host = move || desk.current();
        let actions = move || self.computer_actions();
        let name = move || {
            if looking::any_asking(desk) {
                tr("app.sessions_bars.computer_tools_a_computer_is_asking")
            } else {
                tr("app.sessions_bars.computer_tools")
            }
        };
        let stage = desk.stage();
        BarButton::menu("computer-tools", Icon::Computer, "monochrome:display", name, actions)
            .shown_when(move || host().has_host() || !looking::screen_hosts(desk).is_empty())
            .waiting(move || looking::any_asking(desk), "display")
            .open_while(move || stage.is_open() || looking::active_host(desk).is_some(), "display")
    }

    /// What the computer menu offers: Screen (when available), Simulator (when available), and
    /// Terminal.
    fn computer_actions(self) -> Vec<BarAction> {
        let desk = self.desk;
        let host = desk.current();
        let screens = looking::screen_hosts(desk);
        let mut items = Vec::with_capacity(screens.len() + 2);
        if screens.len() == 1 {
            let target = screens[0];
            let label = if target.asking() {
                tr("app.sessions_bars.screen_its_system_is_asking")
            } else {
                tr("app.sessions_bars.screen")
            };
            items.push(BarAction {
                key: "look-at-screen".into(),
                icon: Icon::Screen,
                symbol: screen_symbol(target),
                logo: None,
                name: label,
                checked: false,
                press: Rc::new(move || looking::look_at(desk, target)),
            });
        } else {
            for target in screens {
                items.push(BarAction {
                    key: format!("look-at-screen:{}", target.key()).into(),
                    icon: Icon::Screen,
                    symbol: screen_symbol(target),
                    logo: None,
                    name: tr_args("app.sessions_bars.screen_name", &[("name", &looking::host_action_name(target))]),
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
                logo: None,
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
            logo: None,
            name: terminal::name(stage, shells),
            checked: stage.is_surface_open(&SurfaceId::terminal()),
            press: Rc::new(move || {
                stage.toggle(SurfaceId::terminal());
            }),
        });
        items
    }

    /// The session page's one menu on phones: New session, Files, then the computer tools, so
    /// the session's title and place keep the bar's width.
    fn session_more(self) -> BarButton {
        let Self { desk, field, rex, composing, .. } = self;
        let actions = move || {
            let mut items = Vec::new();
            if desk.current().has_host() {
                items.push(BarAction {
                    key: "new-session".into(),
                    icon: Icon::Compose,
                    symbol: "square.and.pencil",
                    logo: None,
                    name: new_session_label(desk, rex),
                    checked: false,
                    press: Rc::new(move || new_session(desk, field, composing, rex)),
                });
            }
            items.extend(team::bar_action(desk));
            items.extend(files::bar_action(desk));
            items.extend(self.computer_actions());
            items
        };
        let stage = desk.stage();
        BarButton::menu("session-more", Icon::More, "ellipsis", || tr("app.sessions_bars.more"), actions)
            .waiting(move || looking::any_asking(desk), "ellipsis")
            .badge(move || looking::any_asking(desk).then_some(SharedString::default()))
            .open_while(move || stage.is_open() || looking::active_host(desk).is_some(), "ellipsis")
    }

    fn settings(self) -> BarButton {
        let Self { desk, open, .. } = self;
        let first = move || open.set(Some(settings::first(desk)));
        BarButton::new("open-settings", Icon::Settings, "gearshape", l("settings.title"), first)
    }

    fn github(self) -> BarButton {
        let Self { desk, gh, .. } = self;
        BarButton::new(
            "open-github",
            Icon::PullRequest,
            &PULL_REQUEST,
            || "GitHub".into(),
            move || {
                gh.open_default();
            },
        )
        .shown_when(move || desk.github_shown())
    }

    fn apps(self) -> BarButton {
        dock::mobile_dock_button(self.desk)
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

    fn title(self) -> impl Fn() -> BarTitle + Copy + 'static {
        let Self { desk, rex, .. } = self;
        move || {
            if !desk.hosts().iter().any(Host::has_host) || list_showing_connecting(desk) {
                return BarTitle::default();
            }
            match list_away_badge(desk) {
                Some(badge) => badge.into_bar_title(),
                None if effective_sidebar_tab(desk, rex) == rex::SidebarTab::Rex => BarTitle::plain("Rex"),
                None => BarTitle::plain(tr("sessions.title")),
            }
        }
    }

    fn primary_fab(self) -> impl IntoElement {
        let Self { desk, rex, .. } = self;
        let on_rex = computed(move || effective_sidebar_tab(desk, rex) == rex::SidebarTab::Rex);
        dynamic(move || {
            if on_rex.get() {
                untracked(|| rex::rex_plus_button(desk, rex, true))
            } else {
                untracked(|| capsule_button(self.new_session())).into_element()
            }
        })
    }

    fn rex_filter(self) -> BarButton {
        let Self { desk, rex, .. } = self;
        let is_filtered = move || rex.filter() == rex::RexFilter::Active || rex.hide_empty();
        let spoken = move || match (rex.filter() == rex::RexFilter::Active, rex.hide_empty()) {
            (false, false) => tr("app.sessions_bars.filter_rex"),
            (true, false) => tr("app.sessions_bars.filter_rex_active_only"),
            (false, true) => tr("app.sessions_bars.filter_rex_hiding_empty_sessions"),
            (true, true) => tr("app.sessions_bars.filter_rex_active_only_hiding_empty_sess"),
        };
        BarButton::menu("rex-filter", Icon::Filter, "line.3.horizontal.decrease", spoken, move || {
            let servers = rex::collect_rex_servers(desk);
            let (active_count, empty_count) = rex::rex_filter_counts(&servers, rex);
            let active_only = rex.filter() == rex::RexFilter::Active;
            let hide_empty = rex.hide_empty();
            let active_name = match active_count {
                0 => tr("sessions.rex.active"),
                n => tr_args("sessions.rex.active_count", &[("count", &n)]),
            };
            let mut actions = vec![
                BarAction {
                    key: "rex-filter-all".into(),
                    icon: Icon::Filter,
                    symbol: "line.3.horizontal.decrease",
                    logo: None,
                    name: tr("app.sessions_bars.all"),
                    checked: !active_only,
                    press: Rc::new(move || rex.set_filter(rex::RexFilter::All)),
                },
                BarAction {
                    key: "rex-filter-active".into(),
                    icon: Icon::Arc,
                    symbol: "bolt.fill",
                    logo: None,
                    name: active_name,
                    checked: active_only,
                    press: Rc::new(move || rex.set_filter(rex::RexFilter::Active)),
                },
            ];
            if empty_count > 0 || hide_empty {
                actions.push(BarAction {
                    key: "rex-toggle-empty".into(),
                    icon: Icon::Filter,
                    symbol: "eye.slash",
                    logo: None,
                    name: tr("app.sessions_bars.hide_empty_sessions"),
                    checked: hide_empty,
                    press: Rc::new(move || rex.toggle_hide_empty()),
                });
            }
            actions
        })
        .open_while(is_filtered, "line.3.horizontal.decrease.circle.fill")
        .shown_when(move || {
            effective_sidebar_tab(desk, rex) == rex::SidebarTab::Rex && !rex::collect_rex_servers(desk).is_empty()
        })
    }

    /// Shared bar for the phone list and tablet sidebar: puts the compact `Sessions | Rex`
    /// segmented control directly in the navigation bar title slot when Rex is configured and
    /// connected, falling back to the plain/status title otherwise (while keeping `NavPage::title`
    /// intact for back buttons and VoiceOver).
    fn list_bar(self) -> PageBar {
        let Self { desk, rex, .. } = self;
        let title = self.title();
        let show_tabs = computed(move || {
            any_rex_shown(desk) && list_away_badge(desk).is_none() && settings::welcome_step(desk).is_none()
        });
        let title_view = view().items_center().justify_center().child(dynamic(move || {
            if show_tabs.get() {
                untracked(|| nav_bar_tab_bar(desk, rex).into_element())
            } else {
                untracked(|| nav_bar_title(title).into_element())
            }
        }));
        PageBar::new(move || title().full()).with_title_view(title_view).trail([self.rex_filter()])
    }

    /// The list's bar on a phone: its title or `Sessions | Rex` switcher; its controls sit in
    /// [`Bars::dock`] at the bottom where the thumb is.
    pub(super) fn list(self) -> PageBar {
        self.list_bar()
    }

    /// The list's buttons on a phone, down where the thumb is: utility actions in a floating
    /// capsule on the leading side and one context-aware primary action (`New session` on
    /// `Sessions`, `New Rex session` on `Rex`) on the trailing side, while the list shows and the
    /// keyboard is down.
    pub(super) fn dock(self) -> impl IntoElement {
        let Self { desk, rex, composing, .. } = self;
        when(
            move || {
                desk.current().shown_session().is_none()
                    && !rex.is_active()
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
                    .child(capsule([self.settings(), self.github(), self.apps(), self.computer(), self.quota()]))
                    .child(self.primary_fab())
            },
        )
    }

    /// The new-session page's bar on a phone.
    pub(super) fn composing(self) -> PageBar {
        let desk = self.desk;
        let title = move || match away_badge(desk) {
            Some(badge) => badge.into_bar_title(),
            None => BarTitle::plain(tr("sessions.new_session")),
        };
        PageBar::titled(title).trail([self.computer()])
    }

    /// The sessions beside the open one (tablets): its title or `Sessions | Rex` switcher at the
    /// top; its controls sit at the bottom of the sidebar in [`Bars::side_dock`] so the header is
    /// never squeezed.
    pub(super) fn side(self) -> PageBar {
        self.list_bar()
    }

    /// The sidebar's controls on a tablet, down where the thumb is: utility actions in a floating
    /// glass capsule on the leading side, and one context-aware round glass button (`New session`
    /// or `New Rex session`) on the trailing side.
    pub(super) fn side_dock(self) -> impl IntoElement {
        view()
            .flex_1()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(capsule([self.settings(), self.github(), self.screens(), self.apps()]))
            .child(self.primary_fab())
    }

    /// Overflow menu for narrow `panes()` navigation bars when the sidebar is hidden (such as
    /// unfolded iPhone Duo with a docked Stage or Book pose), grouping Settings, GitHub, Screens,
    /// and Plugin Apps into one compact `More` button.
    fn pane_more(self) -> BarButton {
        let Self { desk, open, gh, .. } = self;
        let actions = move || {
            let mut items = Vec::new();
            items.push(BarAction {
                key: "open-settings".into(),
                icon: Icon::Settings,
                logo: None,
                symbol: "gearshape",
                name: tr("settings.title"),
                checked: false,
                press: Rc::new(move || open.set(Some(settings::first(desk)))),
            });
            if desk.github_shown() {
                items.push(BarAction {
                    key: "open-github".into(),
                    icon: Icon::PullRequest,
                    logo: None,
                    symbol: &PULL_REQUEST,
                    name: "GitHub".into(),
                    checked: false,
                    press: Rc::new(move || gh.open_default()),
                });
            }
            let screens = looking::screen_hosts(desk);
            if screens.len() == 1 {
                let target = screens[0];
                let name = if target.asking() {
                    tr("app.sessions_bars.screen_its_system_is_asking")
                } else {
                    tr("app.sessions_bars.screen")
                };
                items.push(BarAction {
                    key: "look-at-screen".into(),
                    icon: Icon::Screen,
                    logo: None,
                    symbol: screen_symbol(target),
                    name,
                    checked: false,
                    press: Rc::new(move || looking::look_at(desk, target)),
                });
            } else {
                for target in screens {
                    items.push(BarAction {
                        key: format!("look-at-screen:{}", target.key()).into(),
                        icon: Icon::Screen,
                        logo: None,
                        symbol: screen_symbol(target),
                        name: tr_args("app.sessions_bars.screen_name", &[("name", &looking::host_action_name(target))]),
                        checked: false,
                        press: Rc::new(move || looking::look_at(desk, target)),
                    });
                }
            }
            items.extend(dock::mobile_dock_actions(desk));
            items
        };
        let name = move || {
            if looking::any_asking(desk) {
                tr("app.sessions_bars.computer_tools_a_computer_is_asking")
            } else {
                tr("app.sessions_bars.more")
            }
        };
        BarButton::menu("pane-more", Icon::More, "ellipsis", name, actions)
            .waiting(move || looking::any_asking(desk), "ellipsis")
            .badge(move || {
                if looking::any_asking(desk) { Some(SharedString::default()) } else { dock::mobile_dock_badge(desk) }
            })
            .open_while(move || looking::active_host(desk).is_some() || dock::mobile_dock_open(desk), "ellipsis")
    }

    /// The open session beside the sessions (tablets): its title, the sidebar
    /// and Glance buttons at its start, and while the sessions are hidden what
    /// their bar holds.
    pub(super) fn pane(self) -> PageBar {
        let desk = self.desk;
        let named = move || {
            if desk.side() {
                tr("app.sessions_bars.hide_the_list_of_sessions")
            } else {
                tr("app.sessions_bars.show_the_list_of_sessions")
            }
        };
        let toggle = BarButton::new("toggle-sessions", Icon::Sidebar, "sidebar.left", named, move || {
            super::glance::toggle_side(desk);
        });
        let rex_open = self.rex;
        let title = move || {
            if desk.glancing() {
                return BarTitle::plain(super::glance::title(desk));
            }
            let active_host = rex_open.active().map(|active| active.host()).unwrap_or_else(|| desk.current());
            if !rex_open.is_active()
                && desk.current().shown_page().is_none()
                && settings::welcome_step(desk).is_none()
                && !desk.has_sessions()
                && showing(active_host) == Showing::Reaching
            {
                return BarTitle::default();
            }
            match away_badge_for(desk, active_host) {
                Some(badge) => badge.into_bar_title(),
                None => rex_open
                    .bar_title(desk)
                    .or_else(|| {
                        let host = desk.current();
                        host.shown_session().as_ref().map(|session| bar_title(host, session))
                    })
                    .unwrap_or_default(),
            }
        };
        let hidden = move || !beside(desk);
        let not_glancing = move || !desk.glancing();
        let compact_utilities = move || {
            not_glancing()
                && should_collapse_pane_utilities(hidden(), desk.stage().is_docked(), fold_posture(), across())
        };
        let inline_utilities = move || hidden() && not_glancing() && !compact_utilities();
        let new = self.new_session().and_shown_when(hidden);
        let open = move || {
            let host = desk.current();
            host.open_session().map(|session| (host, session.id))
        };
        let results = tray::bar_button(desk, open).and_shown_when(not_glancing);
        let [simulator, terminal] = self.tools();
        let lead = [toggle, super::glance::bar_button(desk)];
        let trail = [
            self.pane_more().and_shown_when(compact_utilities),
            self.settings().and_shown_when(inline_utilities),
            self.github().and_shown_when(inline_utilities),
            self.screens().and_shown_when(inline_utilities),
            self.apps().and_shown_when(inline_utilities),
            team::bar_button(desk).and_shown_when(not_glancing),
            files::bar_button(desk).and_shown_when(not_glancing),
            results,
            simulator.and_shown_when(not_glancing),
            terminal.and_shown_when(not_glancing),
            new,
        ];
        PageBar::titled(title).lead(lead).trail(trail)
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
        let title = move || match away_badge_for(desk, host) {
            Some(badge) => badge.into_bar_title(),
            None => host
                .session(&id())
                .map(|session| {
                    let text = SharedString::from(session.clean_title().to_owned());
                    if session.projects.is_empty()
                        && let Some(origin) = plugin_origin(host, &session)
                    {
                        BarTitle::with_emblem(origin.emblem, origin.name, text)
                    } else {
                        BarTitle::plain(text)
                    }
                })
                .unwrap_or_default(),
        };
        let show_subtitle = move || away_badge_for(desk, host).is_none() && host.session(&id()).is_some();
        let subtitle = when(show_subtitle, move || {
            let names = move || {
                host.session(&id())
                    .map(|session| session.projects.into_iter().map(SharedString::from).collect::<Vec<_>>())
                    .unwrap_or_default()
            };
            let branch = move || host.session_branch(&id());
            place_subtitle(names, branch)
        });
        let results = tray::bar_button(desk, move || Some((host, id())));
        PageBar::titled_with_subtitle(title, subtitle).trail([team::bar_button(desk), results, self.session_more()])
    }

    pub(super) fn rex_page(self) -> PageBar {
        let desk = self.desk;
        let rex_open = self.rex;
        let refresh = BarButton::new(
            "refresh-rex",
            Icon::Refresh,
            "arrow.clockwise",
            || tr("app.sessions_bars.refresh_rex"),
            move || rex_open.refresh_active(),
        );
        let actions = move || {
            let is_pane = rex_open.picked().is_some();
            let mut items = Vec::with_capacity(4);
            if is_pane {
                items.push(BarAction {
                    key: "rex-new-tab".into(),
                    icon: Icon::Plus,
                    symbol: "plus",
                    logo: None,
                    name: tr("app.sessions_bars.new_tab"),
                    checked: false,
                    press: Rc::new(move || {
                        rex_open.add_pane(icebow_proto::RexAddMode::Window);
                    }),
                });
                items.push(BarAction {
                    key: "rex-continue".into(),
                    icon: Icon::MessageForward,
                    symbol: "arrow.up.right.square",
                    logo: None,
                    name: tr("app.sessions_bars.continue_in_icebow"),
                    checked: false,
                    press: Rc::new(move || {
                        rex_open.continue_active_in_icebow(desk);
                    }),
                });
            }
            items.push(BarAction {
                key: "rex-new-session".into(),
                icon: Icon::RexNew,
                symbol: &REX_NEW,
                logo: None,
                name: tr("app.sessions_bars.new_rex_session"),
                checked: false,
                press: Rc::new(move || start_new_rex(desk, rex_open)),
            });
            if is_pane {
                items.push(BarAction {
                    key: "rex-close-tab".into(),
                    icon: Icon::Close,
                    symbol: "xmark",
                    logo: None,
                    name: tr("app.sessions_bars.close_tab"),
                    checked: false,
                    press: Rc::new(move || {
                        rex_open.close_active_pane(desk);
                    }),
                });
            }
            items
        };
        let more = BarButton::menu(
            "rex-page-actions",
            Icon::More,
            "ellipsis",
            || tr("app.sessions_bars.rex_actions"),
            actions,
        );
        PageBar::titled(move || rex_open.bar_title(desk).unwrap_or_else(|| BarTitle::plain("Rex")))
            .trail([refresh, more])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_utilities_collapse_into_overflow_when_narrow_or_booked() {
        let book = FoldPosture::Book { hinge_left: 465.0, hinge_right: 486.0, left_width: 465.0, right_width: 465.0 };
        // Sidebar visible: utilities stay in the sidebar dock, never in the pane bar.
        assert!(!should_collapse_pane_utilities(false, true, book, 951.0));
        // iPhone Duo 951×669 and portrait 11" iPad (834pt) with sidebar hidden: always collapses.
        assert!(should_collapse_pane_utilities(true, true, FoldPosture::Flat, 951.0));
        assert!(should_collapse_pane_utilities(true, false, FoldPosture::Flat, 951.0));
        assert!(should_collapse_pane_utilities(true, false, FoldPosture::Flat, 834.0));
        assert!(should_collapse_pane_utilities(true, false, book, 1300.0));
        // Full-width tablets (1024–1366pt, including 1100pt PANES) keep inline buttons unless Stage docks.
        assert!(should_collapse_pane_utilities(true, true, FoldPosture::Flat, 1100.0));
        assert!(!should_collapse_pane_utilities(true, false, FoldPosture::Flat, 1024.0));
        assert!(!should_collapse_pane_utilities(true, false, FoldPosture::Flat, 1100.0));
        assert!(should_collapse_pane_utilities(true, true, FoldPosture::Flat, 1366.0));
        assert!(!should_collapse_pane_utilities(true, false, FoldPosture::Flat, 1366.0));
    }
}
