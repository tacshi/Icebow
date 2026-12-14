use std::rc::Rc;

use alton_proto::{Base, Branching, Quote, SessionId};
use nsh_base::theme;
use nsh_core::{keymap::When, prelude::*};

mod bars;
mod beside;
mod changes;
mod chrome;
mod composer;
mod diff_comment;
mod feed;
mod files;
mod glance;
pub(crate) mod goals;
mod inbox;
mod pages;

use bars::Bars;
use chrome::{
    WhereListed, agents_quota_sheet, any_rex_shown, away, bar_title, beside, corner_foot, new_session,
    new_session_label, open_search, rex_total_blocked_count, side_foot, start_new_rex, tablet_foot,
};
use feed::open_session_link;
use files::looked_at;
use inbox::{desktop_inbox, inbox};
use pages::{column, pane, quiet_head};

use super::{
    activity, canvas, github, looking, palette,
    panels::{
        background, file,
        history::{Go, History},
        review, rex,
    },
    preview,
    settings::{self, Open},
    simulator, stage, terminal, tray,
};
use crate::{
    desk::{Desk, DeskRequest},
    host::Host,
    keybindings::{ActionId, RemoteMode, RemoteNavHandlers, RemoteNavPriority, RemoteNavZone, remote_focus_scope},
    stage::SurfaceId,
    ui::{
        BarTitle, HostGlowInput, Icon, Ink, LineField, OpenLink, PaneSwipes, QuoteCover, RemoteFocusable, STRONG, Top,
        Type, action_tooltip, away_mark, bar, bar_row, bindable, border_glow, controller_connected_banner, for_form,
        frame, frame_with_sub, frame_with_swipes, hint_on, ink, label, leave_room_underneath, list_head, panes,
        pressable, provide_keyboard_accessory, quick_bind_overlay, remote_connected_banner, remote_hud_overlay,
        remote_mode_hint_strip, remote_mode_pill, resolve_glow, side_list, side_search, sidebar_icon_button,
        small_icon_button, stack, stacked, steps_aside, toast, way_button,
    },
};

#[derive(Clone, Copy)]
struct Ways {
    desk: Desk,
    open: Open,
    gh: github::Open,
    rex: rex::Open,
    goals: goals::Open,
    history: History,
    composing: Signal<bool>,
    quota: Signal<bool>,
    palette: palette::Open,
}

impl Ways {
    /// Whether something lies over the pane: Glance, or what lies over the list too.
    fn covered(&self) -> bool {
        self.over() || self.desk.glancing()
    }

    /// Whether the Right Stage is open as a sheet over a single-column screen (`!panes()`).
    fn stage_sheet(&self) -> bool {
        !panes() && self.desk.stage().is_open()
    }

    /// Whether something lies over the pane and the list: Settings, Quota, Palette, a result, GitHub, pictures.
    fn over(&self) -> bool {
        let host = self.desk.current();
        let over = host.background().is_some();
        let over = over
            || host.tray().is_some()
            || self.gh.is_open()
            || self.quota.get()
            || self.goals.is_confirming()
            || self.palette.with(Option::is_some);
        self.open.with(Option::is_some)
            || over
            || host.pictures().is_some()
            || looking::active_host(self.desk).is_some()
    }

    /// Whether a full-width result screen (GitHub or Screen Look) covers everything below the top bar.
    fn full_result(&self) -> bool {
        self.gh.is_open() || looking::active_host(self.desk).is_some()
    }

    /// Whether a higher overlay (Settings, Quota, Palette, Background, pictures, or screen look)
    /// lies over a result-level overlay such as a file view, plan review, or GitHub screen.
    fn over_result(&self) -> bool {
        let host = self.desk.current();
        self.open.with(Option::is_some)
            || self.quota.get()
            || self.palette.with(Option::is_some)
            || host.background().is_some()
            || host.pictures().is_some()
            || looking::active_host(self.desk).is_some()
    }

    /// Bitmask of non-palette overlays currently open, so opening any overlay (including one
    /// stacked over another, such as Settings over a file view) blurs any focused input beneath it.
    fn non_palette_overlays(&self) -> u16 {
        let host = self.desk.current();
        let flags = [
            self.open.with(Option::is_some),
            self.quota.get(),
            self.gh.is_open(),
            self.desk.glancing(),
            host.background().is_some(),
            host.tray().is_some(),
            host.pictures().is_some(),
            looking::active_host(self.desk).is_some(),
        ];
        flags.into_iter().enumerate().fold(0_u16, |mask, (bit, on)| mask | (u16::from(on) << bit))
    }

    fn can(&self, go: Go) -> bool {
        match (go, self.covered() || self.stage_sheet()) {
            (Go::Back, true) => true,
            (Go::Forward, true) => false,
            (_, false) => self.history.can(go),
        }
    }

    fn go(&self, go: Go) {
        let (covered, stage_sheet) = untracked(|| (self.covered(), self.stage_sheet()));
        if !covered && !stage_sheet {
            return self.history.go(go);
        }
        if go == Go::Forward {
            return;
        }
        if self.palette.with_untracked(Option::is_some) {
            return self.palette.set(None);
        }
        if self.open.with_untracked(Option::is_some) {
            return settings::back(self.open);
        }
        if self.quota.get_untracked() {
            return self.quota.set(false);
        }
        if untracked(|| self.goals.is_confirming()) {
            return self.goals.clear_confirm();
        }
        let host = self.desk.current();
        if untracked(|| host.pictures().is_some()) {
            return host.close_pictures();
        }
        if !covered {
            self.desk.stage().close();
            if !is_desktop() {
                dismiss_keyboard();
            }
            return;
        }
        if !untracked(|| self.over()) {
            return self.desk.set_glancing(false);
        }
        batch(|| {
            host.close_tray();
            github::close(host, self.gh);
            host.close_background();
            looking::stop_all(self.desk);
        });
    }

    fn leave(&self) {
        if untracked(|| self.covered() || self.stage_sheet()) {
            return self.go(Go::Back);
        }
        if untracked(|| self.goals.is_active()) {
            self.goals.back_or_close();
            return;
        }
        if untracked(|| self.rex.is_active()) {
            rex::close(self.rex);
            return;
        }
        self.desk.current().close_session();
    }

    fn escape(&self) {
        if untracked(|| self.desk.stage().is_full()) && !untracked(|| self.over()) {
            self.desk.stage().exit_full();
            return;
        }
        if !panes() && untracked(|| self.desk.stage().is_open()) && !untracked(|| self.over()) {
            self.desk.stage().close();
            return;
        }
        if !untracked(|| self.over())
            && let Some(dismiss) = untracked(|| {
                let stage = self.desk.stage();
                stage.is_docked().then(|| stage.primary()).flatten().filter(|id| {
                    *id == SurfaceId::file()
                        || *id == SurfaceId::github()
                        || *id == SurfaceId::plan()
                        || *id == SurfaceId::changes()
                        || *id == SurfaceId::files()
                })
            })
        {
            self.desk.stage().close_surface(&dismiss);
            return;
        }
        if !panes() || untracked(|| self.covered()) {
            self.leave();
        }
    }

    fn takes_back(&self) -> bool {
        let (covered, stage_sheet, open, rex_open, goals_open, composing, searching) = untracked(|| {
            (
                self.covered(),
                self.stage_sheet(),
                self.desk.current().shown_session().is_some(),
                self.rex.is_active(),
                self.goals.is_active(),
                self.composing.get(),
                self.desk.searching().is_some_and(|typed| !typed.is_empty()),
            )
        });
        if covered || stage_sheet || goals_open || (panes() && (open || rex_open)) {
            self.leave();
        } else if searching && !open && !rex_open && !composing {
            self.desk.set_search(None);
        } else {
            return false;
        }
        true
    }
}

/// The sidebar controls: Sidebar toggle, Glance, New session, and (when Rex is connected) New Rex
/// session. Pinned once in the top-left of the window so toggling the sidebar never remounts or
/// shifts them.
fn sidebar_controls(
    desk: Desk,
    field: LineField,
    composing: Signal<bool>,
    rex_open: rex::Open,
    goals_open: goals::Open,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> View {
    let base =
        move || SharedString::from(if desk.side() { "Hide the list of sessions" } else { "Show the list of sessions" });
    let name = action_tooltip(base, ActionId::NavSidebar);
    let toggle_side = move || glance::toggle_side(desk);
    let side = bindable(
        ActionId::NavSidebar,
        sidebar_icon_button(Icon::Sidebar, name, on_sidebar)
            .accessibility_label(move || Some(base()))
            .test_id("toggle-sessions")
            .on_press(toggle_side)
            .remote_focus_scoped(RemoteNavZone::Sidebar, 0, 10, false, move || {
                toggle_side();
                true
            }),
    );
    view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(side)
        .child(glance::button(desk, on_sidebar))
        .child(new_button(desk, field, composing, rex_open, goals_open, on_sidebar))
        .child(new_rex_button(desk, rex_open, on_sidebar))
        .child(goals::toolbar_button(desk, goals_open, rex_open, on_sidebar))
}

#[allow(clippy::too_many_arguments)]
fn top(
    desk: Desk,
    field: LineField,
    open: Open,
    ways: Ways,
    finder: ElementRef,
    terminal_host: Signal<Option<Host>>,
    remote_pill: AnyElement,
    split: bool,
) -> AnyElement {
    let host = move || desk.current();
    let title = move || {
        if desk.glancing() {
            return BarTitle::plain(glance::title(desk));
        }
        if let Some(goal_title) = ways.goals.desktop_bar_title(desk) {
            return goal_title;
        }
        if let Some(rex_title) = ways.rex.desktop_bar_title() {
            return rex_title;
        }
        match host().shown_session() {
            _ if !host().connected() => BarTitle::default(),
            Some(session) => bar_title(&session),
            None => BarTitle::plain("Alton"),
        }
    };
    let way = move |go: Go, glyph: Icon, name: &'static str, key: &str, action: ActionId, order: u16| {
        let on_go = move || ways.go(go);
        bindable(
            action,
            way_button(glyph, name, move || ways.can(go)).test_id(key).on_press(on_go).remote_focus_scoped_when(
                RemoteNavZone::Session,
                0,
                order,
                false,
                move || ways.can(go),
                move || {
                    on_go();
                    true
                },
            ),
        )
    };
    let back = way(Go::Back, Icon::ChevronLeft, "Back", "go-back", ActionId::NavBack, 10);
    let forward = way(Go::Forward, Icon::ChevronRight, "Forward", "go-forward", ActionId::NavForward, 20);
    let arrows = view().flex_row().items_center().child(back).child(forward);
    // New session and Search top the list beside the open session, and are hidden with it; only a
    // window with no room for that list has them in its bar.
    let starts = (!panes()).then(|| {
        let search = when(
            move || desk.has_sessions(),
            move || {
                let named = action_tooltip(|| "Search sessions".into(), ActionId::SessionSearch);
                let do_search = move || open_search(desk, finder);
                bindable(
                    ActionId::SessionSearch,
                    small_icon_button(Icon::Search, named)
                        .test_id("search-sessions")
                        .on_press(do_search)
                        .remote_focus_scoped(RemoteNavZone::Session, 0, 50, false, move || {
                            do_search();
                            true
                        }),
                )
            },
        );
        view()
            .flex_row()
            .items_center()
            .gap_0p5()
            .ml_1()
            .child(new_button(desk, field, ways.composing, ways.rex, ways.goals, || false))
            .child(new_rex_button(desk, ways.rex, || false))
            .child(goals::toolbar_button(desk, ways.goals, ways.rex, || false))
            .child(search)
    });
    let screen = looking::toolbar_button(desk);
    let gear = (!panes()).then(|| {
        let open_settings = move || open.set(Some(settings::first(desk)));
        view()
            .flex_row()
            .items_center()
            .gap_0p5()
            .child(bindable(
                ActionId::NavSettings,
                small_icon_button(Icon::Settings, action_tooltip(|| "Settings".into(), ActionId::NavSettings))
                    .accessibility_label(|| Some("Settings".into()))
                    .test_id("open-settings")
                    .on_press(open_settings)
                    .remote_focus_scoped(RemoteNavZone::Session, 0, 700, false, move || {
                        open_settings();
                        true
                    }),
            ))
            .child(when(
                move || desk.current().github_shown(),
                move || {
                    let open_gh = move || github::open_default(desk.current(), ways.gh);
                    bindable(
                        ActionId::NavGitHub,
                        small_icon_button(Icon::PullRequest, action_tooltip(|| "GitHub".into(), ActionId::NavGitHub))
                            .test_id("open-github")
                            .on_press(open_gh)
                            .remote_focus_scoped(RemoteNavZone::Session, 0, 710, false, move || {
                                open_gh();
                                true
                            }),
                    )
                },
            ))
    });
    let away = move || away(desk);
    let away = when(move || !away().is_empty(), move || view().ml_2().child(away_mark(away)));
    let lead = view().flex_row().items_center().min_w(px(0.0)).child(arrows).child(starts).child(away);
    let tools = tools(desk, terminal_host, field);
    let results = tray::button(host, ways.gh);
    let rex_alert = rex_blocked_pill(desk, ways.rex);
    let live = activity::button(desk, ways.rex, move || !beside(desk) || desk.stage().is_full());
    let cmd = palette::button(ways.palette);
    let trail = view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(remote_pill)
        .child(rex_alert)
        .child(live)
        .child(results)
        .child(cmd)
        .child(screen)
        .child(tools)
        .child(gear);
    let rex_panes = rex::top_bar_panes(desk, ways.rex);
    let quiet = move || {
        host().shown_session().is_none() && !ways.rex.is_active() && !ways.goals.is_active() && !desk.glancing()
    };
    if split {
        bar_row(lead, title, quiet, rex_panes, trail).into_element()
    } else {
        bar(lead, title, quiet, rex_panes, trail)
    }
}

/// The tools that open the terminal and the simulator in the Right Stage.
fn tools(desk: Desk, terminal_host: Signal<Option<Host>>, field: LineField) -> impl IntoElement {
    let stage = desk.stage();
    let speaks_to = computed(move || desk.current());
    let term_host = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));
    let terminal = dynamic(move || {
        let host = term_host.get();
        untracked(|| terminal::button(stage, host.shells(), field).into_element())
    });
    let simulator = dynamic(move || {
        let host = speaks_to.get();
        untracked(|| simulator::button(stage, host.simulators()).into_element())
    });
    view().flex_row().items_center().child(simulator).child(terminal)
}

/// New session, on a computer: at the top of the list beside the open session, or in the bar of a
/// window with no room for that list.
fn new_button(
    desk: Desk,
    field: LineField,
    composing: Signal<bool>,
    rex_open: rex::Open,
    goals_open: goals::Open,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(
        move || desk.current().has_host(),
        move || {
            let label = move || new_session_label(desk, rex_open);
            let name = action_tooltip(label, ActionId::SessionNew);
            let do_new = move || new_session(desk, field, composing, rex_open, goals_open);
            bindable(
                ActionId::SessionNew,
                sidebar_icon_button(Icon::Compose, name, on_sidebar)
                    .accessibility_label(move || Some(label()))
                    .test_id("new-session")
                    .on_press(do_new)
                    .remote_focus_scoped(RemoteNavZone::Sidebar, 0, 30, false, move || {
                        do_new();
                        if let Some(kb) = crate::keybindings::current_keybindings() {
                            kb.set_remote_mode(RemoteMode::Session);
                        }
                        true
                    }),
            )
        },
    )
}

/// New Rex session, on a computer: right after New session in the top-left sidebar controls (and in
/// the narrow single-column bar), shown whenever any Rex server is configured.
fn new_rex_button(desk: Desk, rex_open: rex::Open, on_sidebar: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
    when(
        move || any_rex_shown(desk),
        move || {
            let creating = move || rex_open.is_creating();
            let do_rex = move || start_new_rex(desk, rex_open);
            sidebar_icon_button(Icon::RexNew, || "New Rex session".into(), on_sidebar)
                .accessibility_label(|| Some("New Rex session".into()))
                .test_id("new-rex-pane")
                .style_when(creating, move |s| {
                    s.bg(move || if on_sidebar() { ink(Ink::SidebarAccent) } else { theme().muted })
                        .text_color(|| theme().foreground)
                })
                .on_press(do_rex)
                .remote_focus_scoped(RemoteNavZone::Sidebar, 0, 40, false, move || {
                    do_rex();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.set_remote_mode(RemoteMode::Session);
                    }
                    true
                })
        },
    )
}

/// Above the sessions beside the open one on a computer: the field that searches them.
/// (New session sits in the top bar beside Glance so it stays reachable when the list hides.)
fn side_head(desk: Desk, finder: ElementRef) -> impl IntoElement {
    let typed = move || desk.searching().unwrap_or_default();
    let search = side_search(finder, typed, move |typed| desk.set_search(Some(typed)), move || desk.set_search(None));
    list_head(search, None::<View>)
}

fn screen(desk: Desk, open: Open, ways: Ways) -> impl IntoElement {
    leave_room_underneath();
    provide_context(WhereListed::new());
    let field = LineField::default();
    effect(move || desk.set_asked(field.asked()));
    let finder = element_ref();
    let trouble = when(
        move || !ways.over() && desk.trouble().is_some(),
        move || toast(move || desk.trouble().unwrap_or_default()),
    );
    let speaks_to = computed(move || desk.current());
    let terminal_host: Signal<Option<Host>> = signal(None);
    let active_terminal = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));
    let right_stage = desk.stage();
    effect(move || {
        let _ = speaks_to.get();
        untracked(|| {
            if let Some(picked) = terminal_host.get_untracked()
                && !right_stage.is_surface_open(&SurfaceId::terminal())
            {
                let _ = picked;
                terminal_host.set(None);
            }
        });
    });
    let pick_terminal_host = move |target: Host| {
        let prev = active_terminal.get_untracked();
        if prev != target {
            terminal_host.set(Some(target));
            right_stage.open(SurfaceId::terminal());
        }
    };
    // Reveal Terminal in the Stage whenever a host starts a command (`run`) or agent `sign_in`.
    let seen_reveals = stored(std::collections::HashMap::<String, u64>::new());
    effect(move || {
        let hosts = desk.hosts();
        let ticks: Vec<(Host, String, u64)> =
            hosts.into_iter().map(|h| (h, h.key().to_string(), h.shells().reveal_tick())).collect();
        untracked(|| {
            let mut reveal = None;
            seen_reveals.with(|map| {
                for (host, key, tick) in ticks {
                    let prev = map.insert(key, tick);
                    if prev.is_some_and(|p| p != tick) {
                        reveal = Some(host);
                    }
                }
            });
            if let Some(host) = reveal {
                if host != desk.current() {
                    terminal_host.set(Some(host));
                } else {
                    terminal_host.set(None);
                }
                right_stage.open(SurfaceId::terminal());
            }
        });
    });
    let visit_terminal_session = move |session: &SessionId| {
        let host = active_terminal.get_untracked();
        desk.open(host.place().home(), session);
    };
    let quote_from_terminal = move |quote: Quote| {
        desk.drafts().quote(quote);
        if is_desktop() {
            field.focus();
        }
    };
    right_stage.register(terminal::TerminalSurface::new(
        desk,
        active_terminal,
        pick_terminal_host,
        visit_terminal_session,
        quote_from_terminal,
    ));
    right_stage.register(simulator::SimulatorSurface::new(desk));
    right_stage.register(beside::SessionSurface::new(desk, ways.gh));
    right_stage.register(file::FileSurface::new(desk));
    right_stage.register(github::GitHubSurface::new(desk, ways.gh));
    right_stage.register(review::PlanSurface::new(desk));
    right_stage.register(changes::ChangesSurface::new(desk));
    right_stage.register(files::HandedFilesSurface::new(desk));
    right_stage.register(preview::PreviewSurface::new(desk));
    provide_context(desk);
    provide_context(right_stage);
    provide_context(QuoteCover::new(move || ways.covered()));
    stage::controller(desk);
    rex::sync(desk, ways.rex);
    canvas::sync_canvases(desk);
    preview::sync_preview(desk);
    let composing = ways.composing;
    provide_context(goals::Composer { field, composing, rex: ways.rex, goals: ways.goals });
    // Keep Goals mutually exclusive with Rex, Glance, and newly opened sessions from Palette/Activity/Glance.
    let prev_open_session = stored(untracked(|| {
        let h = desk.current();
        h.open_session().map(|s| (h.place().home().clone(), s.id))
    }));
    effect(move || {
        let h = desk.current();
        let cur = h.open_session().map(|s| (h.place().home().clone(), s.id));
        let changed = prev_open_session.get() != cur;
        if changed {
            prev_open_session.replace(cur.clone());
            if cur.is_some() {
                untracked(|| ways.goals.close());
            }
        }
    });
    effect(move || {
        if ways.rex.is_active() || desk.glancing() {
            untracked(|| ways.goals.close());
        }
    });
    let quota = ways.quota;
    let (phone, bars) = (
        !panes() && !is_desktop(),
        Bars::new(desk, field, open, ways.gh, ways.rex, ways.goals, composing, quota, terminal_host),
    );
    if !phone {
        composing.set(false);
        quota.set(false);
    } else {
        effect(move || {
            let host = desk.current();
            if host.shown_session().is_some() || !host.has_host() {
                composing.set(false);
            }
        });
    }
    let composer_blocked = move || {
        ways.covered()
            || ways.rex.is_active()
            || ways.goals.is_active()
            || desk.keybindings().remote_hud_open()
            || right_stage.is_full()
    };
    let line = remote_focus_scope(
        RemoteNavZone::Session,
        move || !composer_blocked(),
        false,
        None,
        move || composer::bar(desk, field, ways.gh, composing, composer_blocked, phone, phone.then(|| bars.dock())),
    );
    if !(is_desktop() && panes()) {
        desk.set_glancing(false);
    }
    let over_result = QuoteCover::new(move || ways.over_result());
    let over = move |part: fn(Host) -> AnyElement| {
        dynamic(move || {
            let host = speaks_to.get();
            provide_context(over_result);
            untracked(|| part(host))
        })
    };
    let cycle_remote_mode = move || {
        let kb = desk.keybindings();
        let next = kb.cycle_remote_mode(untracked(|| right_stage.is_open()));
        if next == RemoteMode::Navigate {
            desk.set_glancing(false);
            if panes() && !untracked(|| desk.side()) {
                desk.set_side(None);
            }
        }
    };
    let is_new_session = move || {
        desk.current().open_session().is_none() && !ways.rex.is_active() && !ways.goals.is_active() && !desk.glancing()
    };
    let cover = view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(
            move || is_desktop() && panes() && desk.side() && !beside(desk) && !right_stage.is_full(),
            move || corner_foot(desk, open, ways.gh),
        ))
        .child(dynamic(move || {
            let host = speaks_to.get();
            untracked(|| tray::sheet(host, ways.gh).into_element())
        }))
        .child(dynamic(move || {
            let host = speaks_to.get();
            provide_context(over_result);
            untracked(|| github::screen(host, ways.gh).into_element())
        }))
        .child(over(|host| background::background(host).into_element()))
        .child(dynamic(move || {
            let host = speaks_to.get();
            untracked(|| looked_at(desk, host, field).into_element())
        }))
        .child((!panes()).then(|| stage::sheet(desk, field)))
        .child(looking::screen(desk))
        .child(when(move || quota.get(), move || agents_quota_sheet(desk, move || quota.set(false))))
        .child(goals::complete_dialog(desk, ways.goals))
        .child(settings::settings(desk, open))
        .child(palette::screen(
            ways.palette,
            palette::Actions { desk, field, settings: open, gh: ways.gh, rex: ways.rex, composing, terminal_host },
        ))
        .child(quick_bind_overlay(desk.keybindings()))
        .child(remote_hud_overlay(desk.keybindings()))
        .child(when(move || !ways.over(), move || controller_connected_banner(desk.keybindings())))
        .child(when(
            move || !ways.over() && desk.keybindings().pad_prompt().is_none(),
            move || remote_connected_banner(desk.keybindings()),
        ))
        .child(when(
            move || ways.over() && desk.trouble().is_some(),
            move || {
                view()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_4()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(toast(move || desk.trouble().unwrap_or_default()))
            },
        ));
    let kb = desk.keybindings();
    kb.set_open_shortcuts_handler(move || {
        open.set(Some(settings::SHORTCUTS));
    });
    kb.set_blur_empty_composer(move || {
        if desk.drafts().draft().with_untracked(|text| text.trim().is_empty()) {
            dismiss_keyboard();
        }
    });
    effect(move || {
        let blocked = ways.covered() || kb.quick_bind_target().is_some() || kb.remote_hud_open();
        kb.set_overlay_blocks_cards(blocked);
    });
    terminal::toggle_keys(
        right_stage,
        move || active_terminal.get().shells(),
        move || {
            let h = active_terminal.get();
            if h == desk.current() { h.shell_start() } else { crate::terminal::Start::default() }
        },
        field,
    );
    rex::bind_keys(desk, ways.rex);
    if is_desktop() {
        let wake_win = nsh_core::element::desktop::current_window();
        kb.set_wake_app_handler(move || {
            wake_win.focus();
        });
        kb.register_action(ActionId::NavRemoteHud, move || {
            kb.toggle_remote_hud();
            true
        });
        kb.register_action(ActionId::RemoteCycleMode, move || {
            if kb.remote_hud_open() {
                kb.set_remote_hud_open(false);
            }
            let next = kb.toggle_remote_navigate();
            if next == RemoteMode::Navigate {
                desk.set_glancing(false);
                if panes() && !untracked(|| desk.side()) {
                    desk.set_side(None);
                }
            }
            true
        });
        kb.register_action(ActionId::RemoteStageMode, move || {
            if kb.remote_hud_open() {
                kb.set_remote_hud_open(false);
            }
            desk.set_glancing(false);
            if !untracked(|| right_stage.is_open()) {
                if !right_stage.reopen_last() {
                    let _ = kb.dispatch_action(ActionId::StageToggleTerminal);
                }
                if untracked(|| right_stage.is_open()) {
                    kb.set_remote_mode(RemoteMode::Stage);
                    return true;
                }
                return false;
            }
            kb.toggle_remote_stage();
            true
        });
        kb.register_action(ActionId::StageToggleFull, move || {
            if kb.remote_hud_open() {
                kb.set_remote_hud_open(false);
            }
            desk.set_glancing(false);
            if !untracked(|| right_stage.is_open()) && !right_stage.reopen_last() {
                let _ = kb.dispatch_action(ActionId::StageToggleTerminal);
            }
            if !untracked(|| right_stage.is_open()) {
                return false;
            }
            right_stage.toggle_full();
            true
        });
        effect(move || {
            if !right_stage.is_open() {
                if kb.remote_mode_untracked() == RemoteMode::Stage {
                    kb.set_remote_mode(RemoteMode::Session);
                } else if kb.remote_mode_untracked() == RemoteMode::Navigate
                    && kb.remote_nav_zone_untracked() == RemoteNavZone::Stage
                {
                    let _ = kb.step_remote_zone(-1);
                }
            }
        });
        // Blank New Session screen: Up/Down open Repos picker, Left cycles agent, Right toggles worktree branching.
        kb.register_remote_nav(
            RemoteNavPriority::Surface,
            move || kb.remote_mode() == RemoteMode::Session && is_new_session() && !ways.over(),
            RemoteNavHandlers {
                up: Some(Rc::new(move || {
                    ways.palette.set(Some(palette::Mode::Repos));
                    true
                })),
                down: Some(Rc::new(move || {
                    ways.palette.set(Some(palette::Mode::Repos));
                    true
                })),
                left: Some(Rc::new(move || cycle_new_session_agent(desk))),
                right: Some(Rc::new(move || toggle_new_session_branching(desk))),
                ..RemoteNavHandlers::default()
            },
        );
        // Right Stage mode: Up/Down scroll active Stage surface, Left/Right switch tabs, OK acts/zooms.
        kb.register_remote_nav(
            RemoteNavPriority::Surface,
            move || kb.remote_mode() == RemoteMode::Stage && right_stage.is_open() && !ways.over() && !desk.glancing(),
            RemoteNavHandlers {
                up: Some(Rc::new(move || {
                    let _ = kb.scroll_stage(-240.0);
                    true
                })),
                down: Some(Rc::new(move || {
                    let _ = kb.scroll_stage(240.0);
                    true
                })),
                left: Some(Rc::new(move || {
                    right_stage.cycle(-1, panes());
                    true
                })),
                right: Some(Rc::new(move || {
                    right_stage.cycle(1, panes());
                    true
                })),
                ok: Some(Rc::new(move || {
                    if !kb.dispatch_action(ActionId::CardPrimary) {
                        right_stage.toggle_full();
                    }
                    true
                })),
                back: Some(Rc::new(move || {
                    kb.set_remote_mode(RemoteMode::Session);
                    true
                })),
                ..RemoteNavHandlers::default()
            },
        );
        kb.register_action(ActionId::NavDismiss, move || {
            if kb.remote_hud_open() {
                kb.set_remote_hud_open(false);
                return true;
            }
            if kb.remote_mode_untracked() != RemoteMode::Session && !ways.over() && !desk.glancing() {
                kb.set_remote_mode(RemoteMode::Session);
                return true;
            }
            ways.escape();
            true
        });
        let covered_open = computed(move || ways.covered());
        effect(move || {
            if covered_open.get() {
                untracked(|| {
                    let close = KeyOptions { when: When::NotEditing, ..KeyOptions::default() };
                    on_key_with("escape", close, move |_| ways.escape());
                });
            }
        });
        let settings_open = computed(move || open.with(Option::is_some));
        effect(move || {
            if settings_open.get() {
                untracked(|| {
                    let close = KeyOptions { when: When::NotEditing, ..KeyOptions::default() };
                    on_key_with("escape", close, move |_| ways.escape());
                });
            }
        });
        let prev_overlays = std::cell::Cell::new(0_u16);
        effect(move || {
            let now = ways.non_palette_overlays();
            let opened = now & !prev_overlays.replace(now);
            if opened != 0 {
                dismiss_keyboard();
            }
        });
        kb.register_action(ActionId::SessionSearch, move || {
            if untracked(|| desk.has_sessions() || beside(desk)) {
                open_search(desk, finder);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionNew, move || {
            if untracked(|| desk.current().has_host() && !ways.over()) {
                if kb.remote_hud_open() {
                    kb.set_remote_hud_open(false);
                }
                desk.set_glancing(false);
                kb.set_remote_mode(RemoteMode::Session);
                new_session(desk, field, composing, ways.rex, ways.goals);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::NavPaletteCommands, move || {
            if kb.remote_hud_open() {
                kb.set_remote_hud_open(false);
            }
            ways.palette.set(Some(palette::Mode::Commands));
            true
        });
        kb.register_action(ActionId::NavPaletteSessions, move || {
            let mode = if untracked(is_new_session) && !untracked(|| ways.over()) {
                palette::Mode::Repos
            } else {
                palette::Mode::All
            };
            ways.palette.set(Some(mode));
            true
        });
        kb.register_action(ActionId::NavGlance, move || {
            if panes() {
                desk.set_glancing(!untracked(|| desk.glancing()));
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::NavSidebar, move || {
            if panes() {
                glance::toggle_side(desk);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::NavGitHub, move || {
            let host = untracked(|| desk.current());
            if untracked(|| host.github_shown()) {
                github::open_default(host, ways.gh);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::NavRex, move || {
            if !untracked(|| any_rex_shown(desk)) {
                return false;
            }
            if untracked(|| ways.rex.is_active()) {
                rex::close(ways.rex);
                return true;
            }
            let blocked_host = untracked(|| desk.hosts().into_iter().find(|h| h.rex_blocked_count() > 0));
            let target_host = blocked_host
                .or_else(|| untracked(|| desk.hosts().into_iter().find(|h| h.rex_shown())))
                .unwrap_or_else(|| untracked(|| desk.current()));
            rex::open_default(desk, target_host, ways.rex, blocked_host.is_some());
            true
        });
        kb.register_action(ActionId::SessionNextWaiting, move || desk.open_next_waiting() || desk.step_session(1));
        kb.register_action(ActionId::SessionNext, move || desk.step_session(1));
        kb.register_action(ActionId::SessionPrev, move || desk.step_session(-1));
        kb.register_action(ActionId::SessionSettle, move || {
            if ways.rex.acknowledge_active() {
                return true;
            }
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session()) {
                host.command(alton_proto::Call::Settle { session: session.id });
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionPin, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session())
                && !session.archived
            {
                host.command(alton_proto::Call::Pin { session: session.id, pinned: !session.pinned });
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionMute, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session()) {
                desk.toggle_mute(&host, &session.id);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionChanges, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session()) {
                host.open_changes(&session.id);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionFiles, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session()) {
                host.open_files(&session.id, false);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionPr, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session())
                && let Some(link) = session.links.iter().rev().find(|l| l.kind == alton_proto::GitHubKind::PullRequest)
            {
                if kb.remote_hud_open() {
                    kb.set_remote_hud_open(false);
                }
                desk.set_glancing(false);
                github::open_link(host, ways.gh, link, &session);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::FeedScrollUp, move || kb.scroll_feed(-240.0));
        kb.register_action(ActionId::FeedScrollDown, move || kb.scroll_feed(240.0));
        kb.register_action(ActionId::ComposerFocus, move || {
            field.focus();
            true
        });
        kb.register_action(ActionId::ComposerStop, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session())
                && matches!(session.state, alton_proto::SessionState::Running | alton_proto::SessionState::Waiting)
            {
                host.stop(&session.id);
                true
            } else {
                false
            }
        });
        let was = std::cell::Cell::new(false);
        effect(move || {
            let covered = ways.covered() || right_stage.is_full();
            if was.replace(covered) != covered {
                field.covered(covered);
            }
        });
    }
    let stage_full = move || right_stage.is_full() && !desk.glancing();
    if panes() && !is_desktop() {
        let (groups, folds) = inbox(desk, ways.rex, ways.goals);
        let list = side_list(quiet_head(desk, finder), groups, folds, tablet_foot(desk, bars.side_dock()));
        let side = stacked("side", Some(bars.side()), || {}, list);
        let pane = stacked(
            "pane",
            Some(bars.pane()),
            || {},
            pane(desk, field, ways.gh, ways.rex, ways.goals, composing, open),
        );
        let (side, pane) = (stack(side, None::<View>), stack(pane, None::<View>));
        let top = Top::<View>::System;
        let line = steps_aside(move || ways.rex.is_active() || ways.goals.is_active(), line);
        let docked_stage = stage::docked(desk, move || beside(desk), field);
        let swipes = PaneSwipes {
            on_hide_side: Some(Rc::new(move || {
                if untracked(|| beside(desk)) {
                    desk.set_side(None);
                }
            })),
            on_show_side: Some(Rc::new(move || {
                if !untracked(|| beside(desk)) {
                    desk.set_side(None);
                }
            })),
            on_open_stage: Some(Rc::new(move || {
                let _ = desk.stage().reopen_last();
            })),
            stage_open: Some(Rc::new(move || desk.stage().is_open())),
        };
        frame_with_swipes(top, side, pane, move || beside(desk), docked_stage, stage_full, trouble, line, cover, swipes)
    } else if panes() {
        let side_shown = move || beside(desk) && !stage_full() && !ways.full_result();
        let chrome_active = move || !desk.glancing() && !stage_full() && !ways.over();
        let lead = remote_focus_scope(RemoteNavZone::Sidebar, chrome_active, false, None, move || {
            sidebar_controls(desk, field, ways.composing, ways.rex, ways.goals, side_shown)
        });
        let remote_pill =
            remote_mode_pill(desk.keybindings(), is_new_session, move || right_stage.is_open(), cycle_remote_mode)
                .into_element();
        let remote_strip = remote_mode_hint_strip(desk.keybindings(), is_new_session);
        let right_bar = remote_focus_scope(RemoteNavZone::Session, chrome_active, false, None, move || {
            top(desk, field, open, ways, finder, terminal_host, remote_pill, true)
        });
        let pane = glance::over(desk, ways.rex, pane(desk, field, ways.gh, ways.rex, ways.goals, composing, open));
        let (groups, folds) =
            desktop_inbox(desk, ways.rex, ways.goals, move || ways.palette.set(Some(palette::Mode::Repos)));
        let foot = remote_focus_scope(
            RemoteNavZone::Sidebar,
            move || side_shown() && chrome_active(),
            false,
            None,
            move || side_foot(desk, open, ways.gh),
        );
        let side = view()
            .flex_1()
            .min_h(px(0.0))
            .style_when(
                move || {
                    let kb = desk.keybindings();
                    kb.remote_mode() == RemoteMode::Navigate && kb.remote_nav_zone() == RemoteNavZone::Sidebar
                },
                |s| s.border_r(px(2.0)).border_color(|| ink(Ink::Live)),
            )
            .child(side_list(side_head(desk, finder), groups, folds, foot));
        let line = steps_aside(move || desk.glancing() || ways.rex.is_active() || ways.goals.is_active(), line);
        let docked_stage = stage::docked(desk, move || beside(desk), field);
        frame_with_sub(
            Top::Split { lead, pane: right_bar },
            remote_strip,
            side,
            pane,
            side_shown,
            docked_stage,
            stage_full,
            trouble,
            line,
            cover,
        )
    } else if is_desktop() {
        let remote_pill =
            remote_mode_pill(desk.keybindings(), is_new_session, move || right_stage.is_open(), cycle_remote_mode)
                .into_element();
        let remote_strip = remote_mode_hint_strip(desk.keybindings(), is_new_session);
        let bar = remote_focus_scope(
            RemoteNavZone::Session,
            move || !ways.over(),
            false,
            None,
            move || top(desk, field, open, ways, finder, terminal_host, remote_pill, false),
        );
        let line = steps_aside(move || ways.rex.is_active() || ways.goals.is_active(), line);
        frame_with_sub(
            Top::Own(bar),
            remote_strip,
            column(desk, field, finder, None, ways.gh, ways.rex, ways.goals, composing, open),
            None::<View>,
            || true,
            None::<View>,
            || false,
            trouble,
            line,
            cover,
        )
    } else {
        let top = Top::<View>::System;
        let line = steps_aside(move || ways.rex.is_active() || ways.goals.is_active(), line);
        frame(
            top,
            column(desk, field, finder, Some(bars), ways.gh, ways.rex, ways.goals, composing, open),
            None::<View>,
            || true,
            None::<View>,
            || false,
            trouble,
            line,
            cover,
        )
    }
}

pub(crate) fn sessions(desk: Desk) -> impl IntoElement {
    let open: Open = signal(None);
    let gh = github::Open::new(desk);
    let rex_open = rex::Open::new();
    let goals_open = goals::Open::new();
    let kb = desk.keybindings();
    provide_context(kb);
    provide_context(OpenLink(Rc::new(move |url, message, modifiers| {
        let host = desk.current();
        let session = host.open_session().map(|session| session.id);
        open_session_link(desk, host, session, url, message, modifiers)
    })));
    if !is_desktop() {
        let terminal_keys = terminal::keys::TerminalKeys::provide();
        provide_keyboard_accessory(move || terminal_keys.shared_bar());
    }
    let ways = Ways {
        desk,
        open,
        gh,
        rex: rex_open,
        goals: goals_open,
        history: History::start(desk, rex_open, goals_open),
        composing: signal(false),
        quota: signal(false),
        palette: signal(None),
    };
    effect(move || match desk.take_request() {
        Some(DeskRequest::Settings(section)) => {
            open.set(Some(section.unwrap_or_else(|| settings::first(desk))));
        }
        Some(DeskRequest::Quota) => ways.quota.set(true),
        Some(DeskRequest::Rex) => {
            open.set(None);
            let target_host = untracked(|| {
                desk.hosts().into_iter().find(|h| h.rex_blocked_count() > 0).unwrap_or_else(|| desk.current())
            });
            rex::open_default(desk, target_host, ways.rex, true);
        }
        None => {}
    });
    if is_desktop() {
        kb.register_action(ActionId::NavSettings, move || {
            open.set(Some(settings::first(desk)));
            true
        });
        kb.register_action(ActionId::NavBack, move || {
            ways.go(Go::Back);
            true
        });
        kb.register_action(ActionId::NavForward, move || {
            ways.go(Go::Forward);
            true
        });
    } else {
        on_back_press(move || ways.takes_back());
        let prev_overlays = std::cell::Cell::new(0_u16);
        effect(move || {
            let now = ways.non_palette_overlays();
            let opened = now & !prev_overlays.replace(now);
            if opened != 0 {
                dismiss_keyboard();
            }
        });
    }
    let whole = view().relative().flex_1().test_id("screen");
    let whole = match is_desktop() {
        true => whole.on_mouse_up(move |up: &MouseEvent| match up.button {
            Some(MouseButton::Back) => ways.go(Go::Back),
            Some(MouseButton::Forward) => ways.go(Go::Forward),
            _ => {}
        }),
        false => whole,
    };
    let glow = border_glow(
        move || {
            let hosts: Vec<HostGlowInput> = desk
                .hosts()
                .into_iter()
                .map(|host| HostGlowInput {
                    home: host.place().home().to_path_buf(),
                    computer_name: host.computer_name(),
                    elsewhere: host.elsewhere(),
                    activity: host.activity(),
                })
                .collect();
            resolve_glow(&hosts, desk.several())
        },
        move |home, id| desk.open(&home, &id),
    );
    whole.child(kb.keyboard_host()).child(for_form(move || screen(desk, open, ways))).child(glow)
}

/// Compact top-bar attention pill shown right beside Activity whenever any connected Rex pane is
/// blocked waiting for user approval (hidden when the user is already viewing the only blocked pane).
fn rex_blocked_pill(desk: Desk, rex_open: rex::Open) -> impl IntoElement {
    let blocked_total = computed(move || rex_total_blocked_count(desk));
    let viewing_only_blocked = computed(move || {
        if blocked_total.get() != 1 {
            return false;
        }
        let Some((host, target)) = rex_open.picked() else { return false };
        host.rex_cache().with(|r| {
            r.list.as_ref().is_some_and(|l| {
                rex::flatten_panes(l).iter().any(|row| row.target.key() == target.key() && row.is_blocked())
            })
        })
    });
    when(
        move || blocked_total.get() > 0 && !viewing_only_blocked.get(),
        move || {
            let caption = move || SharedString::from(format!("{} Rex blocked", blocked_total.get()));
            let tip = action_tooltip(|| "Open blocked Rex pane".into(), ActionId::NavRex);
            let open_blocked = move || {
                let target_host = untracked(|| {
                    desk.hosts().into_iter().find(|h| h.rex_blocked_count() > 0).unwrap_or_else(|| desk.current())
                });
                rex::open_default(desk, target_host, rex_open, true);
            };
            let pill = pressable()
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(24.0))
                .px_2p5()
                .rounded_full()
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.4))
                .bg(|| ink(Ink::AttentionWash))
                .hover(|s| s.bg(|| ink(Ink::Attention).opacity(0.2)))
                .test_id("rex-blocked-pill")
                .accessibility_label(move || Some(caption()))
                .on_press(open_blocked)
                .remote_focus_scoped(RemoteNavZone::Session, 0, 100, false, move || {
                    open_blocked();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.set_remote_mode(RemoteMode::Session);
                    }
                    true
                })
                .child(hint_on(tip, Placement::Bottom))
                .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Attention)))
                .child(
                    label(caption, Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .text_color(|| ink(Ink::AttentionText)),
                );
            bindable(ActionId::NavRex, pill)
        },
    )
}

fn cycle_new_session_agent(desk: Desk) -> bool {
    let host = untracked(|| desk.current());
    let agents = untracked(|| host.agents());
    if agents.len() < 2 {
        return false;
    }
    let usual = untracked(|| host.settings().and_then(|s| s.taking));
    let usual_id = agents.iter().find(|a| Some(&a.name) == usual.as_ref()).map(|a| a.id.clone());
    let current_id = untracked(|| host.next_agent()).or_else(|| usual_id.clone());
    let cur_idx = current_id.as_deref().and_then(|id| agents.iter().position(|a| a.id == id)).unwrap_or(0);
    let next = &agents[(cur_idx + 1) % agents.len()];
    host.choose_agent(Some(next.id.clone()).filter(|id| Some(id) != usual_id.as_ref()));
    true
}

fn toggle_new_session_branching(desk: Desk) -> bool {
    let host = untracked(|| desk.current());
    if !untracked(|| host.can_branch()) {
        return false;
    }
    let next = match untracked(|| host.branching()) {
        Branching::Here => Branching::New { from: Base::Trunk },
        _ => Branching::Here,
    };
    host.choose_branching(next);
    true
}

#[cfg(test)]
mod tests;
