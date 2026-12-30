use crate::i18n::{l, tr, tr_args};
use std::rc::Rc;

use icebow_proto::{Base, Branching, Quote, SessionId};
use nsh_core::{keymap::When, prelude::*};

mod bars;
mod beside;
mod chrome;
mod composer;
pub(crate) mod dock;
mod feed;
mod files;
mod glance;
mod inbox;
mod pages;
pub(crate) mod team;
mod update_strip;

use bars::Bars;
use chrome::{
    WhereListed, agents_quota_sheet, any_rex_shown, away_badge_for, bar_title, beside, corner_foot,
    effective_sidebar_tab, new_session, new_session_label, open_search, rex_filter_control, rex_total_blocked_count,
    side_foot, sidebar_tab_bar, tablet_foot,
};
use feed::open_session_link;
use files::looked_at;
use inbox::{desktop_inbox, inbox, step_rex_session};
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
    desk::{
        Desk, DeskRequest,
        settling::{can_settle, settle_session},
    },
    host::Host,
    keybindings::{ActionId, KeysOf, LastInput, NavHandlers, NavMode, NavPriority, NavZone, focus_scope},
    stage::SurfaceId,
    ui::{
        BarRoom, BarTitle, COLUMN, HostGlowInput, Icon, Ink, LineField, NavFocusable, OpenLink, PaneSwipes, QuoteCover,
        STRONG, Top, Type, across, action_tooltip, activity_row, away_mark, bar, bar_room, bar_row, bindable, for_form,
        frame, frame_with_sub, frame_with_swipes, hint_on, ink, label, leave_room_underneath, panes, pressable,
        provide_keyboard_accessory, provide_window_status, quick_bind_overlay, resolve_glow, side_list,
        side_list_with_pull, side_search_with, sidebar_icon_button, small_icon_button, stack, stacked_over_picture,
        steps_aside, toast, toast_over, way_button,
    },
};

#[derive(Clone, Copy)]
struct Ways {
    desk: Desk,
    open: Open,
    gh: github::Open,
    rex: rex::Open,
    history: History,
    composing: Signal<bool>,
    quota: Signal<bool>,
    palette: palette::Open,
    field: LineField,
    terminal_host: Signal<Option<Host>>,
    was_focused: Stored<bool>,
    was_panes: Stored<Option<bool>>,
}

pub(super) fn pictures_host_of(desk: Desk, preferred: Host) -> Option<Host> {
    if preferred.pictures().is_some() {
        return Some(preferred);
    }
    desk.hosts().into_iter().find(|host| host.pictures().is_some())
}

impl Ways {
    /// Whether something lies over the pane: Glance, or what lies over the list too.
    fn covered(&self) -> bool {
        self.over() || self.desk.glancing()
    }

    /// Whose shortcuts answer: GitHub's own while it is what lies over the sessions, and no card of a
    /// session under the Stage's sheet or full-window view.
    fn keys_of(&self) -> KeysOf {
        if !self.covered() {
            if self.stage_sheet() || self.desk.stage().is_full() { KeysOf::Stage } else { KeysOf::Sessions }
        } else if self.gh.is_open()
            && !self.over_result()
            && !self.desk.glancing()
            && self.desk.current().tray().is_none()
        {
            KeysOf::Overlay
        } else {
            KeysOf::Nobody
        }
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
            || self.palette.with(Option::is_some);
        self.open.with(Option::is_some)
            || over
            || pictures_host_of(self.desk, host).is_some()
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
            || pictures_host_of(self.desk, host).is_some()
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
            pictures_host_of(self.desk, host).is_some(),
            looking::active_host(self.desk).is_some(),
        ];
        flags.into_iter().enumerate().fold(0_u16, |mask, (bit, on)| mask | (u16::from(on) << bit))
    }

    /// Whether an overlay covers the navigation bar and must be dismissed by the bar's back button
    /// instead of popping the current page directly back to the list.
    pub(super) fn bar_back_blocked(&self) -> bool {
        self.desk.plugins().has_open_overlay() || self.desk.pending_rex_pair().is_some() || self.covered()
    }

    /// Whether any back-dismissable overlay currently sits above the session view.
    pub(super) fn has_back_overlay(&self, include_any_stage: bool) -> bool {
        let stage_up = if include_any_stage { self.desk.stage().is_open() } else { self.stage_sheet() };
        self.bar_back_blocked() || stage_up
    }

    /// Dismisses the single topmost overlay in reverse mount z-order.
    pub(super) fn dismiss_top_overlay(&self, include_any_stage: bool) -> bool {
        if self.desk.plugins().dismiss_overlay() {
            return true;
        }
        if self.palette.with_untracked(Option::is_some) {
            self.palette.set(None);
            return true;
        }
        if self.open.with_untracked(Option::is_some) {
            settings::back(self.open);
            return true;
        }
        if self.quota.get_untracked() {
            self.quota.set(false);
            return true;
        }
        if untracked(|| looking::active_host(self.desk).is_some()) {
            looking::stop_all(self.desk);
            return true;
        }
        let host = untracked(|| self.desk.current());
        if let Some(pictures_host) = untracked(|| pictures_host_of(self.desk, host)) {
            pictures_host.close_pictures();
            return true;
        }
        let stage_open = untracked(|| if include_any_stage { self.desk.stage().is_open() } else { self.stage_sheet() });
        if stage_open {
            self.desk.stage().close();
            if !is_desktop() {
                dismiss_keyboard();
            }
            return true;
        }
        if untracked(|| host.background().is_some()) {
            host.close_background();
            return true;
        }
        if untracked(|| self.gh.is_open()) {
            self.gh.close();
            return true;
        }
        if untracked(|| host.tray().is_some()) {
            host.close_tray();
            return true;
        }
        if untracked(|| self.desk.pending_rex_pair().is_some()) {
            self.desk.dismiss_rex_pair();
            return true;
        }
        if untracked(|| self.desk.glancing()) {
            self.desk.set_glancing(false);
            return true;
        }
        false
    }

    fn can(&self, go: Go) -> bool {
        match (go, self.has_back_overlay(false)) {
            (Go::Back, true) => true,
            (Go::Forward, true) => false,
            (_, false) => self.history.can(go),
        }
    }

    fn go(&self, go: Go) {
        if !untracked(|| self.has_back_overlay(false)) {
            return self.history.go(go);
        }
        if go == Go::Forward {
            return;
        }
        let _ = self.dismiss_top_overlay(false);
    }

    fn leave(&self) {
        if untracked(|| self.has_back_overlay(false)) {
            return self.go(Go::Back);
        }
        if untracked(|| self.rex.is_active()) {
            rex::close(self.rex);
            return;
        }
        self.desk.current().close_session();
    }

    fn escape(&self) {
        if untracked(|| self.desk.stage().is_full()) && !untracked(|| self.covered()) {
            self.desk.stage().exit_full();
            return;
        }
        if !panes() && untracked(|| self.desk.stage().is_open()) && !untracked(|| self.over()) {
            self.desk.stage().close();
            return;
        }
        if !untracked(|| self.covered())
            && let Some(dismiss) = untracked(|| {
                let stage = self.desk.stage();
                stage.is_docked().then(|| stage.primary()).flatten().filter(|id| {
                    *id == SurfaceId::file()
                        || *id == SurfaceId::github()
                        || *id == SurfaceId::plan()
                        || *id == SurfaceId::files()
                        || *id == SurfaceId::handed()
                        || *id == SurfaceId::team()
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
        let (has_overlay, open, rex_open, composing, searching) = untracked(|| {
            (
                self.has_back_overlay(false),
                self.desk.current().shown_session().is_some(),
                self.rex.is_active(),
                self.composing.get(),
                self.desk.searching().is_some_and(|typed| !typed.is_empty()),
            )
        });
        if has_overlay || (panes() && (open || rex_open)) {
            self.leave();
        } else if searching && !open && !rex_open && !composing {
            self.desk.set_search(None);
        } else {
            return false;
        }
        true
    }
}

/// The sidebar controls: Sidebar toggle, Glance, and New session. Pinned once in the top-left of
/// the window so toggling the sidebar never remounts or shifts them.
fn sidebar_controls(
    desk: Desk,
    field: LineField,
    composing: Signal<bool>,
    rex_open: rex::Open,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> View {
    let base = move || {
        if desk.side() {
            tr("app.sessions_bars.hide_the_list_of_sessions")
        } else {
            tr("app.sessions_bars.show_the_list_of_sessions")
        }
    };
    let name = action_tooltip(base, ActionId::NavSidebar);
    let toggle_side = move || glance::toggle_side(desk);
    let side = bindable(
        ActionId::NavSidebar,
        sidebar_icon_button(Icon::Sidebar, name, on_sidebar)
            .accessibility_label(move || Some(base()))
            .test_id("toggle-sessions")
            .on_press(toggle_side)
            .nav_focus_scoped(NavZone::Sidebar, 0, 10, false, move || {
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
        .child(new_button(desk, field, composing, rex_open, on_sidebar))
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
        if let Some(rex_title) = ways.rex.desktop_bar_title(desk) {
            return rex_title;
        }
        match host().shown_session() {
            _ if !host().connected() => BarTitle::default(),
            Some(session) => bar_title(host(), &session),
            None => BarTitle::plain("Icebow"),
        }
    };
    let way = move |go: Go, glyph: Icon, name: &'static str, key: &str, action: ActionId, order: u16| {
        let on_go = move || ways.go(go);
        bindable(
            action,
            way_button(glyph, l(name), move || ways.can(go)).test_id(key).on_press(on_go).nav_focus_scoped_when(
                NavZone::Session,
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
    let back = way(Go::Back, Icon::ChevronLeft, "app.screens_sessions.back", "go-back", ActionId::NavBack, 10);
    // A narrow window's bar leaves out what the keyboard also reaches, so that nothing runs under the
    // window's own buttons.
    let all_fits = move || bar_room() == BarRoom::All;
    let forward = when(all_fits, move || {
        way(Go::Forward, Icon::ChevronRight, "app.screens_sessions.forward", "go-forward", ActionId::NavForward, 20)
    });
    let arrows = view().flex_row().items_center().child(back).child(forward);
    // New session and Search top the list beside the open session, and are hidden with it; only a
    // window with no room for that list has them in its bar.
    let starts = (!panes()).then(|| {
        let search = when(
            move || desk.has_sessions() && bar_room() >= BarRoom::Some,
            move || {
                let named = action_tooltip(crate::i18n::l("sessions.search.sessions"), ActionId::SessionSearch);
                let do_search = move || open_search(desk, finder);
                bindable(
                    ActionId::SessionSearch,
                    small_icon_button(Icon::Search, named)
                        .test_id("search-sessions")
                        .on_press(do_search)
                        .nav_focus_scoped(NavZone::Session, 0, 50, false, move || {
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
            .child(new_button(desk, field, ways.composing, ways.rex, || false))
            .child(search)
    });
    let corner_foot_fits = move || {
        let stage = desk.stage();
        is_desktop()
            && panes()
            && desk.side()
            && !beside(desk)
            && !stage.is_full()
            && !ways.rex.is_active()
            && !desk.glancing()
            && {
                let stage_w = if stage.is_open() { stage.width() } else { 0.0 };
                (across() - stage_w - COLUMN) * 0.5 >= 140.0
            }
    };
    let show_top_gear = move || !panes() || (!beside(desk) && !corner_foot_fits());
    let gear = Some(when(show_top_gear, move || {
        let open_settings = move || open.set(Some(settings::first(desk)));
        let settings_btn = small_icon_button(
            Icon::Settings,
            action_tooltip(|| tr("app.screens_sessions.settings"), ActionId::NavSettings),
        )
        .accessibility_label(|| Some(tr("app.screens_sessions.settings")))
        .when(!panes(), |b| b.test_id("open-settings"))
        .when(panes(), |b| b.test_id("open-settings-bar"))
        .on_press(open_settings)
        .nav_focus_scoped(NavZone::Session, 0, 700, false, move || {
            open_settings();
            true
        });
        view()
            .flex_row()
            .items_center()
            .gap_0p5()
            .child(bindable(ActionId::NavSettings, settings_btn))
            .child(when(
                move || desk.github_shown() && all_fits(),
                move || {
                    let open_gh = move || ways.gh.open_default();
                    bindable(
                        ActionId::NavGitHub,
                        small_icon_button(
                            Icon::PullRequest,
                            action_tooltip(github::browser_title, ActionId::NavGitHub),
                        )
                        .when(!panes(), |b| b.test_id("open-github"))
                        .when(panes(), |b| b.test_id("open-github-bar"))
                        .on_press(open_gh)
                        .nav_focus_scoped(NavZone::Session, 0, 710, false, move || {
                            open_gh();
                            true
                        }),
                    )
                },
            ))
            .child(when(all_fits, move || looking::list_button(desk, looking::ListPlace::Bar)))
    }));
    let away = move || {
        let active_host = ways.rex.active().map(|active| active.host()).unwrap_or_else(|| desk.current());
        if !ways.rex.is_active()
            && !desk.glancing()
            && desk.current().shown_page().is_none()
            && settings::welcome_step(desk).is_none()
            && !desk.has_sessions()
            && chrome::showing(active_host) == chrome::Showing::Reaching
        {
            return None;
        }
        away_badge_for(desk, active_host)
    };
    let away = when(
        move || away().is_some(),
        move || {
            view().ml_2().child(away_mark(
                move || away().map(|badge| badge.text).unwrap_or_default(),
                move || away().is_some_and(|badge| badge.loading),
            ))
        },
    );
    let lead = view().flex_row().items_center().min_w(px(0.0)).child(arrows).child(starts).child(away);
    let tools = when(all_fits, move || tools(desk, terminal_host, field));
    let results = tray::button(host, ways.gh);
    let rex_alert = rex_blocked_pill(desk, ways.rex);
    let live = activity::button(desk, ways.rex, move || !beside(desk) || desk.stage().is_full());
    // A computer opens the Command Palette from the keyboard (`⇧⌘P`); only a touch screen, which
    // may have none, keeps a button for it.
    let cmd = (!is_desktop()).then(|| palette::button(ways.palette));
    let has_cmd = cmd.is_some();
    let workspace = when(all_fits, move || files::buttons(desk, field));
    let team_btn = team::toolbar_button(desk);
    let rule = || view().w(px(1.0)).h(px(16.0)).mx_1().bg(crate::ui::paint::BORDER);
    let in_session = move || host().open_session().is_some() && all_fits();
    let has_after = move || has_cmd || show_top_gear();
    let trail = view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(remote_pill)
        .child(rex_alert)
        .child(live)
        .child(team_btn)
        .child(workspace)
        .child(when(in_session, rule))
        .child(results)
        .child(tools)
        .child(when(move || has_after() && all_fits(), rule))
        .child(cmd)
        .child(gear);
    let rex_panes = rex::top_bar_panes(desk, ways.rex);
    let quiet = move || host().shown_session().is_none() && !ways.rex.is_active() && !desk.glancing();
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
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(
        move || desk.current().has_host(),
        move || {
            let label = move || new_session_label(desk, rex_open);
            let name = action_tooltip(label, ActionId::SessionNew);
            let do_new = move || new_session(desk, field, composing, rex_open);
            bindable(
                ActionId::SessionNew,
                sidebar_icon_button(Icon::Compose, name, on_sidebar)
                    .accessibility_label(move || Some(label()))
                    .test_id("new-session")
                    .on_press(do_new)
                    .nav_focus_scoped(NavZone::Sidebar, 0, 30, false, move || {
                        do_new();
                        if let Some(kb) = crate::keybindings::current_keybindings() {
                            kb.nav().set_mode(NavMode::Session);
                        }
                        true
                    }),
            )
        },
    )
}

/// Above the sessions beside the open one on a computer: the `Sessions | Rex` tabs (when any Rex
/// server is configured) and the scoped search field.
fn side_head(desk: Desk, finder: ElementRef, rex_open: rex::Open) -> impl IntoElement {
    let typed = move || desk.searching().unwrap_or_default();
    let placeholder = move || {
        if effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex {
            crate::i18n::tr("sessions.search.rex")
        } else {
            crate::i18n::tr("common.search")
        }
    };
    let named = move || {
        if effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex {
            crate::i18n::tr("sessions.search.rex_sessions")
        } else {
            crate::i18n::tr("sessions.search.sessions")
        }
    };
    let search = side_search_with(
        finder,
        placeholder,
        named,
        typed,
        move |typed| desk.set_search(Some(typed)),
        move || desk.set_search(None),
    )
    .flex_1()
    .min_w(px(0.0));
    let filter = rex_filter_control(desk, rex_open, || true);
    let plus = when(
        move || effective_sidebar_tab(desk, rex_open) == rex::SidebarTab::Rex && any_rex_shown(desk),
        move || rex::rex_plus_button(desk, rex_open, false),
    );
    let search_row = view().flex_row().items_center().gap_1().child(search).child(filter).child(plus);
    view().gap_1p5().mt_1().mb_1p5().child(sidebar_tab_bar(desk, rex_open)).child(search_row)
}

fn screen(desk: Desk, open: Open, ways: Ways) -> impl IntoElement {
    leave_room_underneath();
    provide_context(WhereListed::new());
    let _rex_plus_drag = rex::RexPlusDrag::provide();
    let field = ways.field;
    let terminal_host = ways.terminal_host;
    let finder = element_ref();
    let right_stage = desk.stage();
    let toast_in_cover = move || ways.over() || right_stage.is_full() || ways.stage_sheet();
    let trouble = when(
        move || !toast_in_cover() && desk.trouble().is_some(),
        move || toast(move || desk.trouble().unwrap_or_default()),
    );
    let speaks_to = computed(move || desk.current());
    let active_terminal = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));
    let composing = ways.composing;
    let quota = ways.quota;
    let restore_focus = ways.was_focused.replace(false);
    let now_panes = panes();
    let folded_from_panes = ways.was_panes.replace(Some(now_panes)) == Some(true) && !now_panes;
    let (phone, bars) =
        (!now_panes && !is_desktop(), Bars::new(desk, field, open, ways.gh, ways.rex, composing, quota, terminal_host));
    if !phone {
        composing.set(false);
        if untracked(|| beside(desk)) {
            quota.set(false);
        }
    } else {
        if folded_from_panes {
            let host = untracked(|| desk.current());
            let has_draft = untracked(|| {
                !desk.drafts().draft().with(|t| t.trim().is_empty())
                    || desk.drafts().has_attached()
                    || desk.drafts().quotes().with(|q| !q.is_empty())
            });
            if untracked(|| host.has_host() && host.shown_session().is_none() && !ways.rex.is_active())
                && (has_draft || restore_focus)
            {
                composing.set(true);
            }
        }
        effect(move || {
            let host = desk.current();
            if host.shown_session().is_some() || !host.has_host() {
                composing.set(false);
            }
        });
    }
    let plugins = desk.plugins();
    let composer_blocked = move || {
        ways.covered()
            || ways.rex.is_active()
            || plugins.has_open_overlay()
            || right_stage.is_full()
            || desk.pending_rex_pair().is_some()
    };
    if restore_focus && untracked(|| desk.current().has_host() && !composer_blocked() && !ways.stage_sheet()) {
        field.focus();
    }
    let line = focus_scope(
        NavZone::Session,
        move || !composer_blocked(),
        false,
        None,
        move || composer::bar(desk, field, ways.gh, composing, composer_blocked, phone, phone.then(|| bars.dock())),
    );
    if !panes() {
        desk.set_glancing(false);
    }
    let over_result = QuoteCover::new(move || ways.over_result());
    let tray_host = computed(move || {
        let host = speaks_to.get();
        (!is_desktop() && host.tray().is_some()).then_some(host)
    });
    let github_open = computed(move || ways.gh.is_open());
    let background_host = computed(move || {
        let host = speaks_to.get();
        host.background().is_some().then_some(host)
    });
    let pictures_host = computed(move || pictures_host_of(desk, speaks_to.get()));
    let cycle_nav_mode = move || {
        let kb = desk.keybindings();
        let next = kb.nav().cycle_mode(untracked(|| right_stage.is_open()));
        if next == NavMode::Navigate {
            desk.set_glancing(false);
            if panes() && !untracked(|| desk.side()) {
                desk.set_side(None);
            }
        }
    };
    let is_new_session = move || desk.current().open_session().is_none() && !ways.rex.is_active() && !desk.glancing();
    let corner_foot_shown = move || {
        is_desktop()
            && panes()
            && desk.side()
            && !beside(desk)
            && !right_stage.is_full()
            && !ways.rex.is_active()
            && !desk.glancing()
            && {
                let stage_w = if right_stage.is_open() { right_stage.width() } else { 0.0 };
                (across() - stage_w - COLUMN) * 0.5 >= 140.0
            }
    };
    let cover = view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(rex::rex_plus_drag_overlay())
        .child(rex::rex_pair_confirm_overlay(desk))
        .child(when(corner_foot_shown, move || {
            focus_scope(
                NavZone::Sidebar,
                move || !desk.glancing() && !right_stage.is_full() && !ways.over(),
                false,
                None,
                move || corner_foot(desk, open, ways.gh),
            )
        }))
        .child(dynamic(move || tray_host.get().map(|host| untracked(|| tray::sheet(host, ways.gh).into_element()))))
        .child(dynamic(move || {
            github_open.get().then(|| {
                provide_context(over_result);
                untracked(|| github::screen(ways.gh).into_element())
            })
        }))
        .child(dynamic(move || {
            background_host.get().map(|host| {
                provide_context(over_result);
                untracked(|| background::background(host).into_element())
            })
        }))
        .child((!panes()).then(|| stage::sheet(desk, field)))
        .child(dynamic(move || {
            pictures_host.get().map(|host| untracked(|| looked_at(desk, host, field).into_element()))
        }))
        .child(is_desktop().then(|| looking::screen(desk)))
        .child(when(move || quota.get(), move || agents_quota_sheet(desk, move || quota.set(false))))
        .child(settings::settings(desk, ways.gh.settings()))
        .child(palette::screen(
            ways.palette,
            palette::Actions { desk, field, settings: open, gh: ways.gh, rex: ways.rex, composing, terminal_host },
        ))
        .child(quick_bind_overlay(desk.keybindings()))
        .child(plugins.cover_overlays(move || ways.over()))
        .child(toast_over(move || toast_in_cover().then(|| desk.trouble()).flatten()));
    let kb = desk.keybindings();
    kb.set_open_shortcuts_handler(move || {
        let _ = open.try_set(Some(settings::SHORTCUTS));
    });
    kb.set_blur_empty_composer(move || {
        if desk.drafts().draft().with_untracked(|text| text.trim().is_empty()) {
            dismiss_keyboard();
        }
    });
    effect(move || {
        let covered = kb.quick_bind_target().is_some() || plugins.has_open_overlay();
        kb.set_keys_of(if covered { KeysOf::Nobody } else { ways.keys_of() });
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
        plugins.register_actions();
        kb.register_action(ActionId::NavCycleMode, move || {
            let _ = plugins.dismiss_overlay();
            let next = kb.nav().toggle_navigate();
            if next == NavMode::Navigate {
                desk.set_glancing(false);
                if panes() && !untracked(|| desk.side()) {
                    desk.set_side(None);
                }
            }
            true
        });
        kb.register_action(ActionId::NavStageMode, move || {
            let _ = plugins.dismiss_overlay();
            desk.set_glancing(false);
            if !untracked(|| right_stage.is_open()) {
                if !right_stage.reopen_last() {
                    let _ = kb.dispatch_action(ActionId::StageToggleTerminal);
                }
                if untracked(|| right_stage.is_open()) {
                    kb.nav().set_mode(NavMode::Stage);
                    return true;
                }
                return false;
            }
            kb.nav().toggle_stage();
            true
        });
        kb.register_action(ActionId::StageToggleFull, move || {
            let _ = plugins.dismiss_overlay();
            desk.set_glancing(false);
            if !untracked(|| right_stage.is_open()) && !right_stage.reopen_last() {
                let _ = kb.dispatch_action(ActionId::StageToggleTerminal);
            }
            if !untracked(|| right_stage.is_open()) {
                return false;
            }
            right_stage.toggle_full();
            if untracked(|| right_stage.is_full()) && matches!(untracked(|| kb.last_input()), LastInput::Plugin(_)) {
                kb.nav().set_mode(NavMode::Stage);
            }
            true
        });
        effect(move || {
            if !right_stage.is_open() {
                if kb.nav().mode_untracked() == NavMode::Stage {
                    kb.nav().set_mode(NavMode::Session);
                } else if kb.nav().mode_untracked() == NavMode::Navigate && kb.nav().zone_untracked() == NavZone::Stage
                {
                    let _ = kb.nav().step_zone(-1);
                }
            }
        });
        // Blank New Session screen: Up/Down open Repos picker, Left cycles agent, Right toggles worktree branching.
        kb.nav().register_nav(
            NavPriority::Surface,
            move || kb.nav().mode() == NavMode::Session && is_new_session() && !ways.over(),
            NavHandlers {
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
                ..NavHandlers::default()
            },
        );
        // Session mode while Stage is open: Hold Right pushes straight into Stage scroll mode.
        kb.nav().register_nav(
            NavPriority::Surface,
            move || kb.nav().mode() == NavMode::Session && right_stage.is_open() && !ways.over() && !desk.glancing(),
            NavHandlers {
                hold_right: Some(Rc::new(move || {
                    kb.nav().set_mode(NavMode::Stage);
                    true
                })),
                ..NavHandlers::default()
            },
        );
        // Navigate · Stage: stepping Down past the last focusable row drops into Stage scroll mode.
        kb.nav().register_nav(
            NavPriority::Surface,
            move || {
                kb.nav().mode() == NavMode::Navigate
                    && kb.nav().zone() == NavZone::Stage
                    && right_stage.is_open()
                    && !ways.over()
                    && !desk.glancing()
            },
            NavHandlers {
                down: Some(Rc::new(move || {
                    if kb.has_stage_scroll() {
                        kb.nav().set_mode(NavMode::Stage);
                        let _ = kb.scroll_stage(240.0);
                    }
                    true
                })),
                ..NavHandlers::default()
            },
        );
        // Right Stage mode: Up/Down scroll active Stage surface, Left/Right switch tabs, OK acts/zooms.
        kb.nav().register_nav(
            NavPriority::Surface,
            move || kb.nav().mode() == NavMode::Stage && right_stage.is_open() && !ways.over() && !desk.glancing(),
            NavHandlers {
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
                hold_left: Some(Rc::new(move || {
                    kb.nav().set_mode(NavMode::Session);
                    true
                })),
                ok: Some(Rc::new(move || {
                    if !kb.dispatch_action(ActionId::CardPrimary) {
                        right_stage.toggle_full();
                    }
                    true
                })),
                back: Some(Rc::new(move || {
                    kb.nav().set_mode(NavMode::Session);
                    true
                })),
                ..NavHandlers::default()
            },
        );
        kb.register_action(ActionId::NavDismiss, move || {
            if plugins.dismiss_overlay() {
                return true;
            }
            if kb.nav().mode_untracked() != NavMode::Session && !ways.over() && !desk.glancing() {
                kb.nav().set_mode(NavMode::Session);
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
        let prev_overlays = std::cell::Cell::new(0_u16);
        effect(move || {
            let now = ways.non_palette_overlays();
            let opened = now & !prev_overlays.replace(now);
            if opened != 0 {
                dismiss_keyboard();
            }
        });
        kb.register_action(ActionId::SessionFind, move || {
            let host = desk.current();
            let Some(session) = untracked(|| host.open_session()).filter(|_| !untracked(|| ways.over())) else {
                return kb.dispatch_action(ActionId::SessionSearch);
            };
            // The conversation is behind a side panel over the whole window.
            if untracked(|| desk.stage().is_full()) {
                desk.stage().exit_full();
            }
            desk.show_find(&host, &session.id);
            true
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
                let _ = plugins.dismiss_overlay();
                desk.set_glancing(false);
                kb.nav().set_mode(NavMode::Session);
                new_session(desk, field, composing, ways.rex);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::NavPaletteCommands, move || {
            let _ = plugins.dismiss_overlay();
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
            if panes() && !untracked(|| ways.over()) {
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
            if untracked(|| desk.github_shown()) {
                ways.gh.open_default();
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::NavRex, move || {
            if !untracked(|| any_rex_shown(desk)) {
                return false;
            }
            let blocked_host = untracked(|| desk.hosts().into_iter().find(|h| h.rex_blocked_count() > 0));
            if let Some(target_host) = blocked_host {
                let viewing_blocked = untracked(|| {
                    ways.rex.picked().is_some_and(|(h, target)| {
                        h == target_host
                            && h.rex_list().with_untracked(|list| {
                                list.as_ref().is_some_and(|l| {
                                    rex::flatten_panes(l)
                                        .iter()
                                        .any(|row| row.target.key() == target.key() && row.is_blocked())
                                })
                            })
                    })
                });
                if !viewing_blocked {
                    rex::open_default(desk, target_host, ways.rex, true);
                    return true;
                }
            }
            if untracked(|| beside(desk) || !panes()) {
                ways.rex.toggle_sidebar_tab();
                return true;
            }
            if untracked(|| ways.rex.is_active()) {
                rex::close(ways.rex);
                return true;
            }
            let target_host = untracked(|| desk.hosts().into_iter().find(|h| h.rex_shown()))
                .unwrap_or_else(|| untracked(|| desk.current()));
            rex::open_default(desk, target_host, ways.rex, false);
            true
        });
        let step_visible_session = move |dir: isize| -> bool {
            if untracked(|| effective_sidebar_tab(desk, ways.rex)) == rex::SidebarTab::Rex {
                return step_rex_session(desk, ways.rex, dir);
            }
            if desk.step_session(dir) {
                ways.rex.close();
                true
            } else {
                false
            }
        };
        kb.register_action(ActionId::SessionNextWaiting, move || {
            if desk.open_next_waiting() || desk.step_session(1) {
                ways.rex.close();
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::SessionNext, move || step_visible_session(1));
        kb.register_action(ActionId::SessionPrev, move || step_visible_session(-1));
        // On the list it is the highlighted session that settles, which the list sees to.
        let off_list = move || !kb.nav().on_list();
        kb.register_action_when(ActionId::SessionSettle, off_list, move || {
            if ways.rex.acknowledge_active() {
                return true;
            }
            // The session last open lies out of sight behind what Rex shows.
            if untracked(|| ways.rex.is_active()) {
                return false;
            }
            let host = untracked(|| desk.current());
            let Some(session) = untracked(|| host.open_session()) else {
                return false;
            };
            // A button is easily held by mistake, so one that can't settle it says nothing.
            let by_button = matches!(untracked(|| kb.last_input()), LastInput::Plugin(_));
            if by_button && !untracked(|| can_settle(desk, host, &session.id)) {
                return false;
            }
            settle_session(desk, host, &session.id);
            true
        });
        kb.register_action(ActionId::SessionPin, move || {
            let host = untracked(|| desk.current());
            if let Some(session) = untracked(|| host.open_session())
                && !session.archived
            {
                host.command(icebow_proto::Call::Pin { session: session.id, pinned: !session.pinned });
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
            if untracked(|| host.github_enabled())
                && let Some(session) = untracked(|| host.open_session())
                && let Some(link) = github::primary_pull_request(&session)
            {
                let _ = plugins.dismiss_overlay();
                desk.set_glancing(false);
                let showing_same_pr = untracked(|| {
                    right_stage.is_open()
                        && (right_stage.primary() == Some(SurfaceId::github())
                            || right_stage.split_bottom() == Some(SurfaceId::github()))
                        && right_stage.opened_github_item().is_some_and(|item| {
                            item.kind == icebow_proto::GitHubKind::PullRequest && item.number == link.number
                        })
                });
                if showing_same_pr {
                    right_stage.close_opened_github_item();
                } else {
                    if kb.nav().mode_untracked() == NavMode::Navigate {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    github::open_link(host, ways.gh, &link, &session);
                }
                return true;
            }
            if matches!(untracked(|| kb.last_input()), LastInput::Plugin(_)) {
                let _ = plugins.dismiss_overlay();
                desk.set_glancing(false);
                if untracked(|| right_stage.is_open()) {
                    right_stage.close();
                    return true;
                }
                if right_stage.reopen_last() {
                    return true;
                }
                return kb.dispatch_action(ActionId::StageToggleTerminal);
            }
            false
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
                && matches!(session.state, icebow_proto::SessionState::Running | icebow_proto::SessionState::Waiting)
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
    } else {
        // On a touch screen the Line is out of sight under what covers it or the Stage's sheet:
        // take its keyboard away with it, and don't bring it back when the Line shows again.
        let was = std::cell::Cell::new(false);
        effect(move || {
            let hidden = ways.covered() || ways.stage_sheet() || right_stage.is_full();
            if was.replace(hidden) != hidden && hidden {
                field.covered(true);
                field.let_go();
            }
        });
    }
    let stage_full = move || right_stage.is_full() && !desk.glancing();
    provide_window_status(move || {
        activity_row(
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
            move |home, id| {
                ways.rex.close();
                desk.stage().reveal_main_composer();
                desk.open(&home, &id);
            },
        )
    });
    if panes() && !is_desktop() {
        let (groups, folds) = inbox(desk, ways.rex);
        let list = side_list_with_pull(
            quiet_head(desk, open),
            groups,
            folds,
            tablet_foot(desk, bars.side_dock()),
            move || ways.palette.set(Some(palette::Mode::All)),
        );
        let side = stacked_over_picture("side", Some(bars.side()), || {}, list);
        let pane = stacked_over_picture(
            "pane",
            Some(bars.pane()),
            || {},
            glance::over(desk, field, ways.rex, pane(desk, field, ways.gh, ways.rex, composing, open)),
        );
        let (side, pane) = (stack(side, None::<View>), stack(pane, None::<View>));
        let top = Top::<View>::System;
        let line = steps_aside(move || desk.glancing() || ways.rex.is_active(), line);
        let docked_stage = stage::docked(desk, move || beside(desk), field);
        let swipes = PaneSwipes {
            on_hide_side: Some(Rc::new(move || {
                if untracked(|| beside(desk)) {
                    glance::toggle_side(desk);
                }
            })),
            on_show_side: Some(Rc::new(move || {
                if !untracked(|| beside(desk)) {
                    glance::toggle_side(desk);
                }
            })),
            on_open_stage: Some(Rc::new(move || {
                if !untracked(|| desk.glancing()) {
                    let _ = desk.stage().reopen_last();
                }
            })),
            stage_open: Some(Rc::new(move || desk.stage().is_open() || desk.glancing())),
        };
        frame_with_swipes(top, side, pane, move || beside(desk), docked_stage, stage_full, trouble, line, cover, swipes)
    } else if panes() {
        let side_shown = move || beside(desk) && !stage_full() && !ways.full_result();
        let chrome_active = move || !desk.glancing() && !stage_full() && !ways.over();
        let lead = focus_scope(NavZone::Sidebar, chrome_active, false, None, move || {
            sidebar_controls(desk, field, ways.composing, ways.rex, side_shown)
        });
        let plugin_strip = plugins.docked_strips(is_new_session);
        let right_bar = focus_scope(NavZone::Session, chrome_active, false, None, move || {
            let plugin_pill =
                plugins.top_bar_widgets(is_new_session, move || right_stage.is_open(), cycle_nav_mode).into_element();
            top(desk, field, open, ways, finder, terminal_host, plugin_pill, true)
        });
        let pane = glance::over(desk, field, ways.rex, pane(desk, field, ways.gh, ways.rex, composing, open));
        let (groups, folds) = desktop_inbox(desk, ways.rex, move || ways.palette.set(Some(palette::Mode::Repos)));
        let foot = focus_scope(
            NavZone::Sidebar,
            move || side_shown() && chrome_active(),
            false,
            None,
            move || side_foot(desk, open, ways.gh),
        );
        let head = focus_scope(
            NavZone::Sidebar,
            move || side_shown() && chrome_active(),
            false,
            None,
            move || side_head(desk, finder, ways.rex),
        );
        let side = view()
            .flex_1()
            .min_h(px(0.0))
            .style_when(
                move || {
                    let nav = desk.keybindings().nav();
                    nav.mode() == NavMode::Navigate && nav.zone() == NavZone::Sidebar
                },
                |s| s.border_r(px(2.0)).border_color(crate::ui::paint::LIVE),
            )
            .child(side_list(head, groups, folds, foot));
        let line = steps_aside(move || desk.glancing() || ways.rex.is_active(), line);
        let docked_stage = stage::docked(desk, move || beside(desk), field);
        frame_with_sub(
            Top::Split { lead, pane: right_bar },
            plugin_strip,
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
        let plugin_strip = plugins.docked_strips(is_new_session);
        let bar = focus_scope(
            NavZone::Session,
            move || !ways.over(),
            false,
            None,
            move || {
                let plugin_pill = plugins
                    .top_bar_widgets(is_new_session, move || right_stage.is_open(), cycle_nav_mode)
                    .into_element();
                top(desk, field, open, ways, finder, terminal_host, plugin_pill, false)
            },
        );
        let line = steps_aside(move || ways.rex.is_active(), line);
        frame_with_sub(
            Top::Own(bar),
            plugin_strip,
            column(desk, field, finder, None, ways),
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
        let line = steps_aside(move || ways.rex.is_active(), line);
        frame(
            top,
            column(desk, field, finder, Some(bars), ways),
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
    let opener = settings::Opener::new(open);
    provide_context(opener);
    let gh = github::Open::new(desk, opener);
    let rex_open = rex::Open::new();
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
    let field = LineField::default();
    effect(move || desk.set_asked(field.asked()));
    let terminal_host: Signal<Option<Host>> = signal(None);
    let ways = Ways {
        desk,
        open,
        gh,
        rex: rex_open,
        history: History::start(desk, rex_open),
        composing: signal(false),
        quota: signal(false),
        palette: signal(None),
        field,
        terminal_host,
        was_focused: stored(false),
        was_panes: stored(None),
    };
    effect(move || {
        ways.was_focused.replace(field.is_focused());
    });
    let right_stage = desk.stage();
    let speaks_to = computed(move || desk.current());
    let active_terminal = computed(move || terminal_host.get().unwrap_or_else(|| desk.current()));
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
    right_stage.register(files::FilesSurface::new(desk));
    right_stage.register(files::HandedSurface::new(desk));
    files::bind_toggle(desk, field);
    right_stage.register(preview::PreviewSurface::new(desk));
    right_stage.register(team::TeamSurface::new(desk, ways.gh));
    provide_context(desk);
    provide_context(right_stage);
    provide_context(QuoteCover::new(move || ways.covered()));
    provide_context(composer::reply_names(desk));
    stage::controller(desk);
    rex::sync(desk, ways.rex);
    canvas::sync_canvases(desk);
    preview::sync_preview(desk);
    settings::answer(desk);
    team::sync_team(desk);
    effect(move || match desk.take_request() {
        Some(DeskRequest::Settings(section)) => {
            open.set(Some(section.unwrap_or_else(|| settings::first(desk))));
        }
        Some(DeskRequest::Quota) => ways.quota.set(true),
        Some(DeskRequest::Rex(target)) => {
            open.set(None);
            let target_host = target.map(|host| *host).unwrap_or_else(|| {
                untracked(|| {
                    desk.hosts().into_iter().find(|h| h.rex_blocked_count() > 0).unwrap_or_else(|| desk.current())
                })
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
        install_desktop_application_menu(kb);
    } else {
        on_back_press(move || ways.takes_back());
        let hw_keys = KeyOptions { over_focused: true.into(), ..KeyOptions::default() };
        on_key_with("mod+k", hw_keys, move |_| ways.palette.set(Some(palette::Mode::All)));
        on_key_with("mod+shift+p", hw_keys, move |_| ways.palette.set(Some(palette::Mode::Commands)));
        on_key_with("mod+shift+\\", hw_keys, move |_| {
            if panes() && !untracked(|| ways.over()) {
                desk.set_glancing(!untracked(|| desk.glancing()));
            }
        });
        let esc_keys = KeyOptions { when: When::NotEditing, ..KeyOptions::default() };
        on_key_with("escape", esc_keys, move |_| {
            if untracked(|| desk.glancing()) && !untracked(|| ways.over()) {
                desk.set_glancing(false);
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
    }
    let whole = view().relative().flex_1().bg(crate::ui::paint::BACKGROUND).test_id("screen");
    let whole = match is_desktop() {
        true => whole.on_mouse_up(move |up: &MouseEvent| match up.button {
            Some(MouseButton::Back) => ways.go(Go::Back),
            Some(MouseButton::Forward) => ways.go(Go::Forward),
            _ => {}
        }),
        false => whole,
    };
    whole
        .child(kb.keyboard_host())
        .child((!is_desktop()).then(|| looking::screen(desk)))
        .child(for_form(move || screen(desk, open, ways)))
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
        host.rex_list().with(|list| {
            list.as_ref().is_some_and(|l| {
                rex::flatten_panes(l).iter().any(|row| row.target.key() == target.key() && row.is_blocked())
            })
        })
    });
    when(
        move || blocked_total.get() > 0 && !viewing_only_blocked.get(),
        move || {
            let caption = move || tr_args("app.screens_sessions.n_rex_blocked", &[("n", &blocked_total.get())]);
            let tip = action_tooltip(|| tr("app.screens_sessions.open_blocked_rex_pane"), ActionId::NavRex);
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
                .bg(crate::ui::paint::ATTENTION_WASH)
                .hover(|s| s.bg(|| ink(Ink::Attention).opacity(0.2)))
                .test_id("rex-blocked-pill")
                .accessibility_label(move || Some(caption()))
                .on_press(open_blocked)
                .nav_focus_scoped(NavZone::Session, 0, 100, false, move || {
                    open_blocked();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })
                .child(hint_on(tip, Placement::Bottom))
                .child(view().size(px(6.0)).rounded_full().bg(crate::ui::paint::ATTENTION))
                .child(
                    label(caption, Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::ATTENTION_TEXT),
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
    match host.branching() {
        Branching::Here => host.choose_branching(Branching::New { from: Base::Trunk }),
        _ => host.choose_branching(Branching::Here),
    }
    true
}

fn install_desktop_application_menu(kb: crate::keybindings::Keybindings) {
    use crate::keybindings::Binding;
    use nsh_core::{
        desktop::{MenuRole, Shortcut},
        element::desktop::{MenuItem, set_application_menu},
        platform::Os,
    };

    let build_action = move |action: ActionId| -> MenuItem {
        let is_mac = os() == Os::MacOs;
        let label = action.label().to_string();
        let shortcut = kb.bindings_for(action).into_iter().find_map(|binding| match binding {
            Binding::Key(stroke)
                if (stroke.contains("mod+")
                    || stroke.contains("ctrl+")
                    || stroke.contains("cmd+")
                    || stroke.contains("alt+")
                    || stroke.starts_with('f'))
                    && Shortcut::parse(&stroke, is_mac).is_ok() =>
            {
                Some(stroke)
            }
            _ => None,
        });
        let mut item = MenuItem::new(label).on_select(move || {
            let _ = kb.dispatch_action(action);
        });
        if let Some(ref stroke) = shortcut {
            item = item.shortcut(stroke);
        }
        item
    };

    effect(move || {
        let is_mac = os() == Os::MacOs;
        let mut menus = Vec::new();
        if is_mac {
            menus.push(MenuItem::submenu(
                "Icebow",
                [
                    MenuItem::role(MenuRole::About),
                    MenuItem::separator(),
                    build_action(ActionId::NavSettings),
                    MenuItem::separator(),
                    MenuItem::role(MenuRole::Hide),
                    MenuItem::role(MenuRole::HideOthers),
                    MenuItem::role(MenuRole::ShowAll),
                    MenuItem::separator(),
                    MenuItem::role(MenuRole::Quit),
                ],
            ));
        }

        let mut file_items = vec![
            build_action(ActionId::SessionNew),
            build_action(ActionId::NavPaletteSessions),
            build_action(ActionId::NavPaletteCommands),
            build_action(ActionId::SessionFind),
            build_action(ActionId::SessionSearch),
        ];
        if !is_mac {
            file_items.push(MenuItem::separator());
            file_items.push(build_action(ActionId::NavSettings));
            file_items.push(MenuItem::separator());
            file_items.push(MenuItem::role(MenuRole::Quit));
        }
        menus.push(MenuItem::submenu(ActionId::SessionNew.group().title().to_string(), file_items));

        menus.push(MenuItem::submenu(
            "Edit",
            [
                MenuItem::role(MenuRole::Undo),
                MenuItem::role(MenuRole::Redo),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Cut),
                MenuItem::role(MenuRole::Copy),
                MenuItem::role(MenuRole::Paste),
                MenuItem::role(MenuRole::SelectAll),
            ],
        ));

        menus.push(MenuItem::submenu(
            ActionId::StageToggleTerminal.group().title().to_string(),
            [
                build_action(ActionId::NavSidebar),
                build_action(ActionId::NavGlance),
                MenuItem::separator(),
                build_action(ActionId::StageToggleTerminal),
                build_action(ActionId::StageToggleFiles),
                build_action(ActionId::StageToggleFull),
                MenuItem::separator(),
                build_action(ActionId::NavBack),
                build_action(ActionId::NavForward),
            ],
        ));

        menus.push(MenuItem::submenu(
            "Window",
            [
                MenuItem::role(MenuRole::Minimize),
                MenuItem::role(MenuRole::Zoom),
                MenuItem::role(MenuRole::ToggleFullScreen),
                MenuItem::separator(),
                MenuItem::role(MenuRole::Close),
            ],
        ));

        set_application_menu(Some(menus));
    });
}

#[cfg(test)]
mod tests;
