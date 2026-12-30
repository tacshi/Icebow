//! TV Remote UI overlays and status chrome (connected banner, top-bar mode pill, docked hint
//! strip, translucent button cheat sheet, and Settings -> Shortcuts status row).

use std::{cell::Cell, fmt::Display, rc::Rc, time::Duration};

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    i18n::{l, tr, tr_args},
    keybindings::{ActionId, NavMode, NavZone, Preset, focus_scope},
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, button, icon, label, mono, overlay_presence,
        palette_closes, palette_opens, pressable, remote_strip_arrives, remote_strip_moves, rule, small_icon_button,
        status_note,
    },
};

use super::{RemoteButton, RemoteTrigger, TV_REMOTE_PRESET_KEY, TvRemotePlugin, trigger_name};

/// Non-blocking banner shown at the bottom of the window when a native HID TV remote connects
/// while the user is not yet on the TV Remote preset.
pub(crate) fn remote_connected_banner(plugin: TvRemotePlugin) -> impl IntoElement {
    when(
        move || plugin.is_enabled() && plugin.prompt().is_some(),
        move || {
            let arrives = motion().entering(palette_opens());
            let title = move || -> SharedString {
                match plugin.prompt() {
                    Some(info) if info.has_mic => tr_args("app.tv_remote.connected_mic_ready", &[("name", &info.name)]),
                    Some(info) => tr_args("app.tv_remote.connected", &[("name", &info.name)]),
                    None => tr("app.tv_remote.some_remote_connected"),
                }
            };
            view()
                .absolute()
                .left_0()
                .right_0()
                .bottom_4()
                .px_3()
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .child(
                    view()
                        .bind_motion(&arrives)
                        .max_w(relative(1.0))
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .pl_3()
                        .pr_2()
                        .py_1p5()
                        .rounded_full()
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::CARD)
                        .shadow_lg()
                        .test_id("remote-connected-banner")
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(|| crate::ui::ink(Ink::Live))
                                .child(icon(Icon::Remote, 14.0)),
                        )
                        .child(
                            label(title, Type::Step)
                                .font_weight(FontWeight::MEDIUM)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .child(
                            button(Variant::Primary, Size::Xs, l("app.tv_remote.use_tv_remote"))
                                .test_id("remote-prompt-accept")
                                .on_press(move || plugin.accept_prompt())
                                .nav_focus_scoped(NavZone::Session, 90, 20, false, move || {
                                    plugin.accept_prompt();
                                    true
                                }),
                        )
                        .child(
                            small_icon_button(Icon::Close, l("app.screens_tray.dismiss"))
                                .test_id("remote-prompt-dismiss")
                                .on_press(move || plugin.dismiss_prompt())
                                .nav_focus_scoped(NavZone::Session, 90, 21, false, move || {
                                    plugin.dismiss_prompt();
                                    true
                                }),
                        ),
                )
        },
    )
}

fn mode_segment(plugin: TvRemotePlugin, target: NavMode, text_override: impl Fn() -> SharedString + 'static) -> View {
    let nav = plugin.keybindings().nav();
    let active = move || !plugin.paused() && nav.mode() == target;
    let bg = move || {
        if !active() {
            return theme().card.opacity(0.0);
        }
        match target {
            NavMode::Navigate => crate::ui::ink(Ink::Live),
            NavMode::Stage => crate::ui::ink(Ink::Attention),
            NavMode::Session => theme().muted,
        }
    };
    let fg = move || {
        if !active() {
            return theme().muted_foreground;
        }
        match target {
            NavMode::Navigate => theme().primary_foreground,
            NavMode::Stage => theme().color("attention-foreground").unwrap_or_else(|| theme().primary_foreground),
            NavMode::Session => theme().foreground,
        }
    };
    view()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(bg)
        .child(label(text_override, Type::Micro).font_weight(STRONG).text_color(fg))
}

fn remote_mode_expanded(plugin: TvRemotePlugin, is_new_session: impl Fn() -> bool) -> bool {
    let nav = plugin.keybindings().nav();
    plugin.paused() || nav.mode() != NavMode::Session || is_new_session()
}

fn remote_mode_icon_color(plugin: TvRemotePlugin) -> AdaptiveColor {
    let nav = plugin.keybindings().nav();
    if !plugin.paused() && nav.mode() == NavMode::Navigate {
        crate::ui::ink(Ink::Live)
    } else if !plugin.paused() && nav.mode() == NavMode::Stage {
        crate::ui::ink(Ink::AttentionText)
    } else {
        theme().muted_foreground
    }
}

/// Compact single-row TV remote mode pill hosted inside the 44px desktop top bar.
pub(crate) fn remote_mode_pill(
    plugin: TvRemotePlugin,
    is_new_session: impl Fn() -> bool + Copy + 'static,
    stage_open: impl Fn() -> bool + Copy + 'static,
    on_cycle_mode: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let nav = plugin.keybindings().nav();
    when(
        move || plugin.show_mode_indicator(),
        move || {
            let is_navigate = move || !plugin.paused() && nav.mode() == NavMode::Navigate;
            let is_stage = move || !plugin.paused() && nav.mode() == NavMode::Stage;
            let show_stage_seg = move || stage_open() || is_stage();
            let expanded = move || remote_mode_expanded(plugin, is_new_session);
            let border_col = move || {
                if is_navigate() {
                    crate::ui::ink(Ink::Live).opacity(0.65)
                } else if is_stage() {
                    crate::ui::ink(Ink::Attention).opacity(0.75)
                } else {
                    theme().border
                }
            };
            let session_label = move || {
                if nav.mode() == NavMode::Session && is_new_session() {
                    tr("sessions.new_session")
                } else {
                    NavMode::Session.label()
                }
            };
            let mode_name = move || {
                if plugin.paused() { tr("app.tv_remote.paused") } else { nav.mode().label() }
            };
            let segments = when(
                move || !plugin.paused(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .child(mode_segment(plugin, NavMode::Session, session_label))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .child(mode_segment(plugin, NavMode::Navigate, || NavMode::Navigate.label()))
                                .child(when(
                                    move || !expanded(),
                                    move || {
                                        label(|| held(RemoteButton::Home), Type::Micro)
                                            .pr_1()
                                            .text_color(|| theme().muted_foreground.opacity(0.75))
                                    },
                                )),
                        )
                        .child(when(show_stage_seg, move || {
                            view()
                                .flex_row()
                                .items_center()
                                .child(mode_segment(plugin, NavMode::Stage, || NavMode::Stage.label()))
                                .child(when(
                                    move || !expanded(),
                                    move || {
                                        label(|| held(RemoteButton::Tv), Type::Micro)
                                            .pr_0p5()
                                            .text_color(|| theme().muted_foreground.opacity(0.75))
                                    },
                                ))
                        }))
                },
            );
            let paused_chip = when(
                move || plugin.paused(),
                move || {
                    view().px_2().py_0p5().rounded_full().bg(crate::ui::paint::MUTED).child(
                        label(l("app.tv_remote.paused"), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                },
            );
            view().flex_shrink_0().mr_1().window_drag(false).child(
                pressable()
                    .flex_row()
                    .items_center()
                    .flex_shrink_0()
                    .gap_1p5()
                    .h(px(26.0))
                    .pl_2()
                    .pr_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(border_col)
                    .bg(crate::ui::paint::CARD)
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.border_color(|| theme().muted_foreground.opacity(0.65)))
                    .active(|s| s.bg(crate::ui::paint::MUTED))
                    .test_id("remote-mode-indicator")
                    .accessibility_label(move || Some(tr_args("app.tv_remote.mode_a11y", &[("mode", &mode_name())])))
                    .on_press(on_cycle_mode)
                    .nav_focus_scoped(NavZone::Session, 0, 80, false, move || {
                        on_cycle_mode();
                        true
                    })
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(move || remote_mode_icon_color(plugin))
                            .child(icon(Icon::Remote, 13.0)),
                    )
                    .child(segments)
                    .child(paused_chip),
            )
        },
    )
}

const REMOTE_HINT_STRIP_H: f32 = 28.0;

const UP_DOWN: &str = "\u{25b2}\u{25bc}";
const LEFT: &str = "\u{25c0}";
const RIGHT: &str = "\u{25b6}";
const SIDEWAYS: &str = "\u{25c0}\u{25b6}";
const EVERY_WAY: &str = "\u{25b2}\u{25bc}\u{25c0}\u{25b6}";
const OK: &str = "OK";

/// What `button` does, as one of [`hints`].
fn hint(button: &str, does: impl Display) -> String {
    format!("{button} {does}")
}

fn hints(each: &[String]) -> SharedString {
    each.join(" \u{00b7} ").into()
}

fn held(button: RemoteButton) -> String {
    trigger_name(RemoteTrigger::hold(button))
}

/// What the buttons do on the list of sessions, settling the highlighted one among it while it can be.
fn list_hints(plugin: TvRemotePlugin) -> SharedString {
    let kb = plugin.keybindings();
    let mut each = vec![hint(UP_DOWN, tr("app.tv_remote.pick"))];
    if kb.nav().has_focus_in_zone(NavZone::Session) {
        each.push(hint(RIGHT, tr("app.tv_remote.pane")));
    } else if kb.nav().has_focus_in_zone(NavZone::Stage) {
        each.push(hint(RIGHT, tr("app.tv_remote.mode_stage")));
    }
    each.push(hint(OK, tr("common.open")));
    if let Some(button) = plugin.settles_with().filter(|_| kb.has_active_handler(ActionId::SessionSettle)) {
        each.push(hint(&button, tr("sessions.act.settle")));
    }
    each.push(hint(&plugin.buttons().back, tr("app.tv_remote.back")));
    hints(&each)
}

/// What the buttons do now, for the strip below the top bar.
fn strip_hints(plugin: TvRemotePlugin) -> SharedString {
    if plugin.paused() {
        return tr_args("app.tv_remote.paused_resume_with", &[("button", &held(RemoteButton::Power))]);
    }
    let nav = plugin.keybindings().nav();
    let back = plugin.buttons().back;
    let act = || hint(OK, tr("app.tv_remote.act"));
    match nav.mode() {
        NavMode::Session => hints(&[
            hint(LEFT, tr("app.sessions_composer.agent")),
            hint(RIGHT, tr("app.tv_remote.branch")),
            hint("\u{25b2}\u{25bc}/\u{2261}", tr("palette.scope.repos")),
            hint(&held(RemoteButton::Mic), tr("app.tv_remote.speak")),
        ]),
        NavMode::Navigate if nav.has_active_trap_scope() => hints(&[
            hint(EVERY_WAY, tr("app.tv_remote.pick")),
            hint(OK, tr("app.tv_remote.select")),
            hint(&back, tr("common.close")),
        ]),
        NavMode::Navigate => match nav.zone() {
            NavZone::Sidebar if nav.has_focused_item() => hints(&[
                hint(SIDEWAYS, tr("app.tv_remote.controls")),
                hint(UP_DOWN, tr("app.tv_remote.list")),
                act(),
                hint(&back, tr("app.tv_remote.back")),
            ]),
            NavZone::Sidebar => list_hints(plugin),
            NavZone::Session => {
                let mut each =
                    vec![hint(LEFT, tr("app.tv_remote.sidebar")), hint(EVERY_WAY, tr("app.tv_remote.controls"))];
                if nav.has_focus_in_zone(NavZone::Stage) {
                    each.extend([hint(RIGHT, tr("app.tv_remote.mode_stage")), act()]);
                } else {
                    each.extend([act(), hint(&back, tr("app.tv_remote.back"))]);
                }
                hints(&each)
            }
            NavZone::Stage => hints(&[
                hint(LEFT, tr("app.tv_remote.pane")),
                hint(UP_DOWN, tr("app.tv_remote.scroll_or_sections")),
                hint(SIDEWAYS, tr("app.tv_remote.pick")),
                act(),
            ]),
        },
        NavMode::Stage => hints(&[
            hint(UP_DOWN, tr("app.tv_remote.scroll")),
            hint(SIDEWAYS, tr("app.tv_remote.tabs")),
            plugin.keybindings().active_card_says().map_or_else(act, |says| hint(OK, says)),
            hint(&back, tr("app.tv_remote.back")),
        ]),
    }
}

/// Where the remote is, for the strip below the top bar.
fn strip_place(plugin: TvRemotePlugin) -> SharedString {
    if plugin.paused() {
        return tr("app.tv_remote.paused");
    }
    let nav = plugin.keybindings().nav();
    let zone = match (nav.mode(), nav.zone()) {
        (NavMode::Session, _) => return tr("sessions.new_session"),
        (NavMode::Stage, _) => return NavMode::Stage.label(),
        (NavMode::Navigate, NavZone::Sidebar) => tr("app.tv_remote.sidebar"),
        (NavMode::Navigate, NavZone::Session) => tr("app.tv_remote.pane"),
        (NavMode::Navigate, NavZone::Stage) => NavMode::Stage.label(),
    };
    format!("{} \u{00b7} {zone}", NavMode::Navigate.label()).into()
}

/// Slim docked contextual D-pad hint strip placed directly below the top bar whenever TV remote
/// mode is expanded (`New session`, `Navigate`, `Stage`, or `Paused`).
pub(crate) fn remote_mode_hint_strip(
    plugin: TvRemotePlugin,
    is_new_session: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let expanded = computed(move || plugin.show_mode_indicator() && remote_mode_expanded(plugin, is_new_session));
    let on_screen = signal(untracked(|| expanded.get()));
    let animate_enter = stored(false);
    let slot_ref = element_ref();
    let hide_gen = stored(0_u64);
    let was = Cell::new(None::<bool>);
    effect(move || {
        let shown = expanded.get();
        let Some(was_shown) = was.replace(Some(shown)) else {
            return;
        };
        if shown == was_shown {
            return;
        }
        untracked(|| {
            let epoch = hide_gen.with(|g| {
                *g = g.wrapping_add(1);
                *g
            });
            let animated = !reduce_motion();
            if animated {
                remote_strip_moves(slot_ref, shown);
            }
            if shown {
                animate_enter.replace(animated && !on_screen.get_untracked());
                on_screen.set(true);
            } else if !animated {
                on_screen.set(false);
            } else {
                drop(set_timeout(Duration::from_millis(INSTANT as u64), move || {
                    let current = hide_gen.try_with(|g| *g);
                    if current == Some(epoch) && !expanded.get_untracked() {
                        let _ = on_screen.try_set(false);
                    }
                }));
            }
        });
    });

    view()
        .element_ref(&slot_ref)
        .relative()
        .flex_shrink_0()
        .overflow_hidden()
        .accessibility_elements_hidden(move || !expanded.get())
        .style_with(move |s| {
            if expanded.get() { s.h(px(REMOTE_HINT_STRIP_H)) } else { s.h(px(0.0)).pointer_events(PointerEvents::None) }
        })
        .child(when(
            move || on_screen.get(),
            move || {
                let content = view()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        view()
                            .flex_row()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .text_color(move || remote_mode_icon_color(plugin))
                                    .child(icon(Icon::Remote, 12.0)),
                            )
                            .child(
                                label(move || strip_place(plugin), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            ),
                    )
                    .child(
                        label(move || strip_hints(plugin), Type::Micro)
                            .text_color(crate::ui::paint::MUTED_FG)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w_0(),
                    );
                let content = if animate_enter.get() {
                    let arrives = motion().entering(remote_strip_arrives());
                    content.bind_motion(&arrives)
                } else {
                    content
                };
                view()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(REMOTE_HINT_STRIP_H))
                    .flex_row()
                    .items_center()
                    .px_3()
                    .border_b(px(1.0))
                    .border_color(|| theme().border.opacity(0.6))
                    .transition_opacity()
                    .duration(INSTANT)
                    .ease_in()
                    .opacity(move || if expanded.get() { 1.0_f32 } else { 0.0_f32 })
                    .test_id("remote-mode-hint-strip")
                    .child(content)
            },
        ))
}

fn hud_legend_row(keys: impl Fn() -> SharedString + 'static, desc: impl Fn() -> SharedString + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .py_1p5()
        .child(
            view()
                .px_2()
                .py_0p5()
                .rounded_full()
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::MUTED)
                .child(mono(keys, Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)),
        )
        .child(label(desc, Type::Step).text_color(crate::ui::paint::MUTED_FG).flex_1().text_right())
}

/// Names `triggers`, for a row that says what each does in the same order.
fn keys(triggers: &[RemoteTrigger]) -> SharedString {
    triggers.iter().copied().map(trigger_name).collect::<Vec<_>>().join(" / ").into()
}

/// Translucent on-screen TV remote button cheat sheet toggled by holding Menu (`ActionId::NavGuide`).
pub(crate) fn remote_hud_overlay(plugin: TvRemotePlugin) -> impl IntoElement {
    let nav = plugin.keybindings().nav();
    let is_open = move || plugin.is_enabled() && plugin.hud_open();
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    when(on_screen, move || {
        let close = move || plugin.set_hud_open(false);
        let status_text = move || -> SharedString {
            if plugin.paused() {
                tr_args("app.tv_remote.paused_resume_with", &[("button", &held(RemoteButton::Power))])
            } else if let Some(info) = plugin.connected() {
                if info.has_mic {
                    tr_args("app.tv_remote.mic_ready", &[("name", &info.name)])
                } else {
                    SharedString::from(info.name)
                }
            } else {
                tr("app.tv_remote.none_connected")
            }
        };
        let mode_label = move || tr_args("app.tv_remote.mode_named", &[("mode", &nav.mode().label())]);
        let mode_chip_bg = move || match nav.mode() {
            NavMode::Navigate => crate::ui::ink(Ink::Live),
            NavMode::Stage => crate::ui::ink(Ink::Attention),
            NavMode::Session => theme().muted,
        };
        let mode_chip_fg = move || match nav.mode() {
            NavMode::Navigate | NavMode::Stage => theme().primary_foreground,
            NavMode::Session => theme().foreground,
        };
        let dpad_desc = move || match nav.mode() {
            NavMode::Session => hints(&[
                hint(UP_DOWN, tr("app.tv_remote.feed")),
                hint("\u{25b6}/2\u{00d7}\u{25b6}", tr("app.tv_remote.suggestion")),
                hint(&held(RemoteButton::Right), NavMode::Stage.label()),
            ]),
            NavMode::Navigate => {
                hints(&[hint(UP_DOWN, tr("app.tv_remote.pick")), hint(SIDEWAYS, tr("app.tv_remote.move_across"))])
            }
            NavMode::Stage => hints(&[
                hint(UP_DOWN, tr("app.tv_remote.scroll_stage")),
                hint(SIDEWAYS, tr("app.tv_remote.tabs")),
                hint(&held(RemoteButton::Left), NavMode::Session.label()),
            ]),
        };
        let ok_desc = move || match nav.mode() {
            NavMode::Session => tr("app.tv_remote.guide_ok_session"),
            NavMode::Navigate => tr("app.tv_remote.guide_ok_navigate"),
            NavMode::Stage => tr("app.tv_remote.guide_ok_stage"),
        };
        let mic_desc = move || match nav.mode() {
            NavMode::Navigate => tr("app.tv_remote.guide_mic_navigate"),
            _ => tr("app.tv_remote.guide_mic"),
        };
        let (tap, double, hold) = (RemoteTrigger::tap, RemoteTrigger::double_tap, RemoteTrigger::hold);
        let all_of = move |button| keys(&[tap(button), double(button), hold(button)]);
        let tap_or_hold = move |button| keys(&[tap(button), hold(button)]);
        focus_scope(
            NavZone::Session,
            is_open,
            true,
            Some(Rc::new(move || {
                close();
                true
            })),
            move || {
                view()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .child(
                        view()
                            .bind_motion(&backdrop_motion)
                            .absolute()
                            .inset_0()
                            .bg(|| crate::ui::ink(Ink::Scrim).opacity(0.35))
                            .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
                            .on_press(close),
                    )
                    .child(
                        view()
                            .bind_motion(&card_motion)
                            .w_full()
                            .max_w(px(440.0))
                            .p_4()
                            .gap_2()
                            .rounded(crate::ui::paint::CORNER_LG)
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .bg(crate::ui::paint::CARD)
                            .shadow_lg()
                            .test_id("remote-hud-overlay")
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                view()
                                                    .text_color(|| crate::ui::ink(Ink::Live))
                                                    .child(icon(Icon::Remote, 15.0)),
                                            )
                                            .child(
                                                label(l("app.tv_remote.guide_title"), Type::Body).font_weight(STRONG),
                                            )
                                            .child(
                                                view().px_2().py_0p5().rounded_full().bg(mode_chip_bg).child(
                                                    label(mode_label, Type::Micro)
                                                        .font_weight(STRONG)
                                                        .text_color(mode_chip_fg),
                                                ),
                                            ),
                                    )
                                    .child(
                                        small_icon_button(Icon::Close, l("common.close"))
                                            .on_press(close)
                                            .nav_focus_in_trap(0, 100, true, move || {
                                                close();
                                                true
                                            }),
                                    ),
                            )
                            .child(label(status_text, Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                            .child(
                                view()
                                    .mt_1()
                                    .child(hud_legend_row(
                                        move || all_of(RemoteButton::Home),
                                        l("app.tv_remote.guide_home"),
                                    ))
                                    .child(hud_legend_row(
                                        move || all_of(RemoteButton::Tv),
                                        l("app.tv_remote.guide_tv"),
                                    ))
                                    .child(hud_legend_row(|| EVERY_WAY.into(), dpad_desc))
                                    .child(hud_legend_row(move || tap_or_hold(RemoteButton::Ok), ok_desc))
                                    .child(hud_legend_row(
                                        move || keys(&[hold(RemoteButton::Mic), double(RemoteButton::Mic)]),
                                        mic_desc,
                                    ))
                                    .child(when(
                                        move || !plugin.loses_back_and_volume(),
                                        move || {
                                            hud_legend_row(
                                                move || tap_or_hold(RemoteButton::Back),
                                                l("app.tv_remote.guide_back_and_hold"),
                                            )
                                        },
                                    ))
                                    .child(when(
                                        move || plugin.loses_back_and_volume(),
                                        || {
                                            hud_legend_row(
                                                || held(RemoteButton::Left).into(),
                                                l("app.tv_remote.guide_back"),
                                            )
                                        },
                                    ))
                                    .child(hud_legend_row(
                                        move || all_of(RemoteButton::Menu),
                                        l("app.tv_remote.guide_menu"),
                                    ))
                                    .child(when(
                                        move || !plugin.loses_back_and_volume(),
                                        move || {
                                            hud_legend_row(
                                                move || keys(&[tap(RemoteButton::VolUp), tap(RemoteButton::VolDown)]),
                                                l("app.tv_remote.guide_volume"),
                                            )
                                        },
                                    ))
                                    .child(hud_legend_row(
                                        move || tap_or_hold(RemoteButton::Power),
                                        l("app.tv_remote.guide_power"),
                                    )),
                            ),
                    )
            },
        )
    })
}

/// Connected-remote status row rendered inside Settings -> Shortcuts only while the `tv-remote`
/// plugin is enabled and relevant.
pub(crate) fn shortcuts_status_row(
    plugin: TvRemotePlugin,
    on_clear_recording: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let kb = plugin.keybindings();
    let remote_connected = move || plugin.connected().is_some();
    let remote_status = move || -> SharedString {
        match plugin.connected() {
            Some(info) if plugin.paused() => {
                let button = held(RemoteButton::Power);
                tr_args("app.tv_remote.status_paused", &[("name", &info.name), ("button", &button)])
            }
            Some(info) if info.has_mic => tr_args("app.tv_remote.status_mic_ready", &[("name", &info.name)]),
            Some(info) => tr_args("app.tv_remote.status", &[("name", &info.name)]),
            None => tr("app.tv_remote.status_none"),
        }
    };
    when(
        move || plugin.show_status(),
        move || {
            let switch_to_remote = when(
                move || plugin.connected().is_some() && kb.preset() != Preset::plugin(TV_REMOTE_PRESET_KEY),
                move || {
                    button(Variant::Soft, Size::Xs, l("app.tv_remote.use_tv_remote"))
                        .test_id("shortcuts-use-remote")
                        .on_press(move || {
                            on_clear_recording();
                            plugin.accept_prompt();
                        })
                        .nav_focus_in_trap(2, 17, false, move || {
                            on_clear_recording();
                            plugin.accept_prompt();
                            true
                        })
                },
            );
            let pause_toggle = when(
                move || plugin.connected().is_some(),
                move || {
                    button(Variant::Ghost, Size::Xs, move || {
                        if plugin.paused() { tr("common.resume") } else { tr("common.pause") }
                    })
                    .test_id("shortcuts-remote-pause")
                    .on_press(move || plugin.set_paused(!plugin.paused()))
                    .nav_focus_in_trap(2, 16, false, move || {
                        plugin.set_paused(!plugin.paused());
                        true
                    })
                },
            );
            view().child(rule()).child(
                status_note(remote_connected, remote_status)
                    .test_id("shortcuts-remote-status")
                    .child(pause_toggle)
                    .child(switch_to_remote),
            )
        },
    )
}
