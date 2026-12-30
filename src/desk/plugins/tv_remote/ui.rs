//! TV Remote UI overlays and status chrome (connected banner, top-bar mode pill, docked hint
//! strip, translucent button cheat sheet, and Settings -> Shortcuts status row).

use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    keybindings::{NavMode, NavZone, Preset, focus_scope},
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, button, icon, label, mono, overlay_presence,
        palette_closes, palette_opens, pressable, remote_strip_arrives, remote_strip_moves, rule, small_icon_button,
        status_note,
    },
};

use super::{TV_REMOTE_PRESET_KEY, TvRemotePlugin};

/// Non-blocking banner shown at the bottom of the window when a native HID TV remote connects
/// while the user is not yet on the TV Remote preset.
pub(crate) fn remote_connected_banner(plugin: TvRemotePlugin) -> impl IntoElement {
    when(
        move || plugin.is_enabled() && plugin.prompt().is_some(),
        move || {
            let arrives = motion().entering(palette_opens());
            let title = move || -> SharedString {
                match plugin.prompt() {
                    Some(info) if info.has_mic => {
                        SharedString::from(format!("{} connected \u{00b7} Mic ready", info.name))
                    }
                    Some(info) => SharedString::from(format!("{} connected", info.name)),
                    None => SharedString::from("TV remote connected"),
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
                            button(Variant::Primary, Size::Xs, "Use TV Remote")
                                .test_id("remote-prompt-accept")
                                .on_press(move || plugin.accept_prompt())
                                .nav_focus_scoped(NavZone::Session, 90, 20, false, move || {
                                    plugin.accept_prompt();
                                    true
                                }),
                        )
                        .child(
                            small_icon_button(Icon::Close, || SharedString::from("Dismiss"))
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
                    SharedString::from("New session")
                } else {
                    SharedString::from("Session")
                }
            };
            let mode_name = move || {
                if plugin.paused() { SharedString::from("Paused") } else { SharedString::from(nav.mode().label()) }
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
                                .child(mode_segment(plugin, NavMode::Navigate, || SharedString::from("Navigate")))
                                .child(when(
                                    move || !expanded(),
                                    move || {
                                        label("Hold \u{2302}", Type::Micro)
                                            .pr_1()
                                            .text_color(|| theme().muted_foreground.opacity(0.75))
                                    },
                                )),
                        )
                        .child(when(show_stage_seg, move || {
                            view()
                                .flex_row()
                                .items_center()
                                .child(mode_segment(plugin, NavMode::Stage, || SharedString::from("Stage")))
                                .child(when(
                                    move || !expanded(),
                                    move || {
                                        label("Hold TV", Type::Micro)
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
                        label("Paused", Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND),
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
                    .accessibility_label(move || Some(SharedString::from(format!("TV remote mode: {}", mode_name()))))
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

/// The gesture that stands in for Back on a remote whose Back button can't be heard.
pub(crate) const HOLD_LEFT: &str = "Hold \u{25c0}";

/// Names the button that goes back in a hint written for one that has it.
fn with_back_button(plugin: TvRemotePlugin, hint: SharedString) -> SharedString {
    if plugin.loses_back_and_volume() { SharedString::from(hint.replace("< ", &format!("{HOLD_LEFT} "))) } else { hint }
}

/// Slim docked contextual D-pad hint strip placed directly below the top bar whenever TV remote
/// mode is expanded (`New session`, `Navigate`, `Stage`, or `Paused`).
pub(crate) fn remote_mode_hint_strip(
    plugin: TvRemotePlugin,
    is_new_session: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let nav = plugin.keybindings().nav();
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
            if expanded.get() {
                s.h(px(REMOTE_HINT_STRIP_H))
            } else {
                s.h(px(0.0)).pointer_events(PointerEvents::None)
            }
        })
        .child(when(
            move || on_screen.get(),
            move || {
                let zone_label = move || -> SharedString {
                    if plugin.paused() {
                        SharedString::from("Paused")
                    } else {
                        match nav.mode() {
                            NavMode::Session => SharedString::from("New session"),
                            NavMode::Navigate => match nav.zone() {
                                NavZone::Sidebar => SharedString::from("Navigate \u{00b7} Sidebar"),
                                NavZone::Session => SharedString::from("Navigate \u{00b7} Pane"),
                                NavZone::Stage => SharedString::from("Navigate \u{00b7} Stage"),
                            },
                            NavMode::Stage => SharedString::from("Stage"),
                        }
                    }
                };
                let hints = move || -> SharedString {
                    if plugin.paused() {
                        SharedString::from("Remote paused \u{00b7} Hold \u{23fb} to resume")
                    } else {
                        match nav.mode() {
                            NavMode::Session => SharedString::from(
                                "\u{25c0} Agent \u{00b7} \u{25b6} Branch \u{00b7} \u{25b2}\u{25bc}/\u{2261} Repos \u{00b7} Hold Mic Speak",
                            ),
                            NavMode::Navigate => {
                                if nav.has_active_trap_scope() {
                                    SharedString::from(
                                        "\u{25b2}\u{25bc}\u{25c0}\u{25b6} Pick \u{00b7} OK Select \u{00b7} < Close",
                                    )
                                } else {
                                    match nav.zone() {
                                        NavZone::Sidebar => {
                                            if nav.has_focused_item() {
                                                SharedString::from(
                                                    "\u{25c0}\u{25b6} Controls \u{00b7} \u{25b2}\u{25bc} List \u{00b7} OK Act \u{00b7} < Back",
                                                )
                                            } else if nav.has_focus_in_zone(NavZone::Session) {
                                                SharedString::from(
                                                    "\u{25b2}\u{25bc} Pick \u{00b7} \u{25b6} Pane \u{00b7} OK Open \u{00b7} < Back",
                                                )
                                            } else if nav.has_focus_in_zone(NavZone::Stage) {
                                                SharedString::from(
                                                    "\u{25b2}\u{25bc} Pick \u{00b7} \u{25b6} Stage \u{00b7} OK Open \u{00b7} < Back",
                                                )
                                            } else {
                                                SharedString::from("\u{25b2}\u{25bc} Pick \u{00b7} OK Open \u{00b7} < Back")
                                            }
                                        }
                                        NavZone::Session => {
                                            if nav.has_focus_in_zone(NavZone::Stage) {
                                                SharedString::from(
                                                    "\u{25c0} Sidebar \u{00b7} \u{25b2}\u{25bc}\u{25c0}\u{25b6} Controls \u{00b7} \u{25b6} Stage \u{00b7} OK Act",
                                                )
                                            } else {
                                                SharedString::from(
                                                    "\u{25c0} Sidebar \u{00b7} \u{25b2}\u{25bc}\u{25c0}\u{25b6} Controls \u{00b7} OK Act \u{00b7} < Back",
                                                )
                                            }
                                        }
                                        NavZone::Stage => SharedString::from(
                                            "\u{25c0} Pane \u{00b7} \u{25b2}\u{25bc} Scroll/Sections \u{00b7} \u{25c0}\u{25b6} Pick \u{00b7} OK Act",
                                        ),
                                    }
                                }
                            }
                            NavMode::Stage => {
                                let act = plugin.keybindings().active_card_says().unwrap_or_else(|| SharedString::from("Act"));
                                SharedString::from(format!(
                                    "\u{25b2}\u{25bc} Scroll \u{00b7} \u{25c0}\u{25b6} Tabs \u{00b7} OK {act} \u{00b7} < Back"
                                ))
                            }
                        }
                    }
                };
                let hints = move || with_back_button(plugin, hints());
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
                            .child(label(zone_label, Type::Micro).font_weight(STRONG).text_color(crate::ui::paint::FOREGROUND)),
                    )
                    .child(
                        label(hints, Type::Micro)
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

fn hud_legend_row(keys: &'static str, desc: impl Fn() -> SharedString + 'static) -> View {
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

/// Translucent on-screen TV remote button cheat sheet toggled by holding Menu (`ActionId::NavGuide`).
pub(crate) fn remote_hud_overlay(plugin: TvRemotePlugin) -> impl IntoElement {
    let nav = plugin.keybindings().nav();
    let is_open = move || plugin.is_enabled() && plugin.hud_open();
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    when(on_screen, move || {
        let close = move || plugin.set_hud_open(false);
        let status_text = move || -> SharedString {
            if plugin.paused() {
                SharedString::from("Remote paused \u{00b7} Hold Power to resume")
            } else if let Some(info) = plugin.connected() {
                if info.has_mic {
                    SharedString::from(format!("{} \u{00b7} Mic ready", info.name))
                } else {
                    SharedString::from(info.name)
                }
            } else {
                SharedString::from("TV Remote controls")
            }
        };
        let mode_label = move || SharedString::from(format!("{} mode", nav.mode().label()));
        let mode_chip_bg = move || match nav.mode() {
            NavMode::Navigate => crate::ui::ink(Ink::Live),
            NavMode::Stage => crate::ui::ink(Ink::Attention),
            NavMode::Session => theme().muted,
        };
        let mode_chip_fg = move || match nav.mode() {
            NavMode::Navigate | NavMode::Stage => theme().primary_foreground,
            NavMode::Session => theme().foreground,
        };
        let dpad_desc = move || -> SharedString {
            match nav.mode() {
                NavMode::Session => SharedString::from(
                    "\u{25b2}\u{25bc} Feed \u{00b7} \u{25b6}/2\u{00d7}\u{25b6} Suggestion \u{00b7} Hold \u{25b6} Stage",
                ),
                NavMode::Navigate => SharedString::from(
                    "\u{25b2}\u{25bc} Pick \u{00b7} \u{25c0}\u{25b6} Move across Sidebar / PR tray / Stage",
                ),
                NavMode::Stage => SharedString::from(
                    "\u{25b2}\u{25bc} Scroll Stage \u{00b7} \u{25c0}\u{25b6} Tabs \u{00b7} Hold \u{25c0} Session",
                ),
            }
        };
        let ok_desc = move || -> SharedString {
            match nav.mode() {
                NavMode::Session => SharedString::from("Approve or send draft / Allow always, or pick who gets it"),
                NavMode::Navigate => SharedString::from("Open session / Settle or pin"),
                NavMode::Stage => SharedString::from("Quote, approve or merge / Toggle zoom"),
            }
        };
        let mic_desc = move || -> SharedString {
            match nav.mode() {
                NavMode::Navigate => SharedString::from("Voice-start a new session"),
                _ => SharedString::from("Hold to talk / 2\u{00d7} Mic hands-free toggle"),
            }
        };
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
                                            .child(label("TV Remote Guide", Type::Body).font_weight(STRONG))
                                            .child(
                                                view().px_2().py_0p5().rounded_full().bg(mode_chip_bg).child(
                                                    label(mode_label, Type::Micro)
                                                        .font_weight(STRONG)
                                                        .text_color(mode_chip_fg),
                                                ),
                                            ),
                                    )
                                    .child(
                                        small_icon_button(Icon::Close, || SharedString::from("Close"))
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
                                    .child(hud_legend_row("\u{2302} / 2\u{00d7}\u{2302} / Hold \u{2302}", || {
                                        SharedString::from("Glance / New session / Navigate mode")
                                    }))
                                    .child(hud_legend_row("TV / 2\u{00d7}TV / Hold TV", || {
                                        SharedString::from(
                                            "Toggle PR (or side panel) / Zoom side panel / Scroll side panel",
                                        )
                                    }))
                                    .child(hud_legend_row("\u{25b2}\u{25bc}\u{25c0}\u{25b6}", dpad_desc))
                                    .child(hud_legend_row("OK / Hold OK", ok_desc))
                                    .child(hud_legend_row("Hold / 2\u{00d7} Mic", mic_desc))
                                    .child(when(
                                        move || !plugin.loses_back_and_volume(),
                                        || {
                                            hud_legend_row("< / Hold <", || {
                                                SharedString::from("Exit mode, reject, or dismiss / Never allow")
                                            })
                                        },
                                    ))
                                    .child(when(
                                        move || plugin.loses_back_and_volume(),
                                        || {
                                            hud_legend_row(HOLD_LEFT, || {
                                                SharedString::from("Exit mode, reject, or dismiss")
                                            })
                                        },
                                    ))
                                    .child(hud_legend_row("\u{2261} / 2\u{00d7}\u{2261} / Hold \u{2261}", || {
                                        SharedString::from("Quick Switcher / Commands / Guide")
                                    }))
                                    .child(when(
                                        move || !plugin.loses_back_and_volume(),
                                        || {
                                            hud_legend_row("+ / \u{2212}", || {
                                                SharedString::from("Previous / Next session")
                                            })
                                        },
                                    ))
                                    .child(hud_legend_row("\u{23fb} / Hold \u{23fb}", || {
                                        SharedString::from("Stop agent / Pause remote (pocket lock)")
                                    })),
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
                SharedString::from(format!("{} \u{00b7} Paused (Hold Power to resume)", info.name))
            }
            Some(info) if info.has_mic => {
                SharedString::from(format!("{} \u{00b7} Connected (HID + BLE Mic ready)", info.name))
            }
            Some(info) => SharedString::from(format!("{} \u{00b7} Connected (HID)", info.name)),
            None => SharedString::from(
                "No native TV remote detected \u{00b7} Configure remote options in Settings \u{2192} Plugins.",
            ),
        }
    };
    when(
        move || plugin.show_status(),
        move || {
            let switch_to_remote = when(
                move || plugin.connected().is_some() && kb.preset() != Preset::plugin(TV_REMOTE_PRESET_KEY),
                move || {
                    button(Variant::Soft, Size::Xs, "Use TV Remote")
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
                        SharedString::from(if plugin.paused() { "Resume" } else { "Pause" })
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
