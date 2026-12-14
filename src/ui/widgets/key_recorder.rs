//! Inline Quick-Bind modal opened by right-clicking any bindable button ("Bind key…"), plus
//! the reusable live key + gamepad recorder control shared with Settings → Shortcuts.

use std::{cell::Cell, time::Duration};

use nsh_base::theme;
use nsh_core::{KeyCapture, KeyEvent, platform::Os, prelude::*};

use crate::{
    keybindings::{ActionId, Binding, Keybindings, Preset, RemoteMode, RemoteNavZone, key_event_to_binding},
    ui::{
        Corner, INSTANT, Icon, Ink, STRONG, Size, Type, Variant, button, corner, icon, label, mono, overlay_presence,
        palette_closes, palette_opens, remote_strip_arrives, remote_strip_moves, small_icon_button,
    },
};

/// Result of pressing a key or gamepad button inside the live recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingCapture {
    None,
    Error(String),
    Conflict { binding: Binding, conflicts: Vec<ActionId> },
}

/// Reusable live key & controller button recorder box. Focuses automatically on mount so the user
/// can immediately press a keyboard shortcut, TV remote button, or game controller button/chord.
pub(crate) fn key_recorder(kb: Keybindings, action: ActionId, on_done: impl Fn() + Copy + 'static) -> impl IntoElement {
    let pending = signal(PendingCapture::None);
    let capture_ref = element_ref();

    let commit = move |binding: Binding| {
        let conflicts = untracked(|| kb.conflicts(action, &binding));
        if conflicts.is_empty() {
            let _ = pending.try_set(PendingCapture::None);
            kb.add_binding(action, binding, false);
            on_done();
        } else {
            let _ = pending.try_set(PendingCapture::Conflict { binding, conflicts });
        }
    };

    // Intercept gamepad chords and native HID remote taps/holds while this recorder is mounted.
    let pad_id = kb.start_pad_capture(move |chord| {
        commit(Binding::Gamepad(chord));
    });
    let remote_id = kb.start_remote_capture(move |trigger| {
        commit(Binding::Remote(trigger));
    });
    cleanup(move || {
        kb.stop_pad_capture(pad_id);
        kb.stop_remote_capture(remote_id);
    });

    // Focus the capture surface on mount so `on_key_down` receives every keystroke.
    effect(move || {
        capture_ref.focus();
    });

    let on_key_down = move |event: &KeyEvent| {
        if event.repeat {
            return;
        }
        let no_mods = !event.modifiers.ctrl && !event.modifiers.alt && !event.modifiers.shift && !event.modifiers.cmd;
        if no_mods && matches!(event.key.as_str(), "Escape" | "Esc") {
            // Let Esc cancel unless the user is explicitly binding NavDismiss/CardReject via Settings button.
            pending.set(PendingCapture::None);
            on_done();
            return;
        }
        let current_os = try_os().unwrap_or(Os::Windows);
        match key_event_to_binding(event, current_os) {
            Ok(Some(binding)) => commit(binding),
            Ok(None) => {}
            Err(err) => pending.set(PendingCapture::Error(err)),
        }
    };

    let prompt_text = move || -> SharedString {
        if kb.connected_remote().is_some() || kb.preset() == Preset::TvRemote {
            SharedString::from("Press or hold any remote button or key\u{2026}")
        } else if kb.connected_pad().is_some() || kb.preset() == Preset::Gamepad {
            SharedString::from("Press any key or controller button\u{2026}")
        } else {
            SharedString::from("Press any key\u{2026}")
        }
    };
    let prompt_icon = move || {
        if kb.connected_remote().is_some() || kb.preset() == Preset::TvRemote {
            Icon::Remote
        } else if kb.preset() == Preset::Gamepad {
            Icon::Gamepad
        } else {
            Icon::Keyboard
        }
    };

    let capture_box = view()
        .element_ref(&capture_ref)
        .focusable(true)
        .capture_keys(KeyCapture::All)
        .on_key_down(on_key_down)
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py_2p5()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().ring)
        .bg(|| crate::ui::ink(Ink::LiveWash))
        .test_id("key-recorder")
        .accessible(true)
        .label("Press any key, remote button, or controller button to bind. Press Escape to cancel.")
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(|| crate::ui::ink(Ink::Live))
                        .child(dynamic(move || icon(prompt_icon(), 15.0))),
                )
                .child(
                    label(prompt_text, Type::Step)
                        .flex_1()
                        .min_w(px(0.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(|| theme().foreground),
                ),
        )
        .child(button(Variant::Ghost, Size::Xs, "Cancel").test_id("key-recorder-cancel").on_press(move || {
            pending.set(PendingCapture::None);
            on_done();
        }));

    let feedback = dynamic(move || match pending.get() {
        PendingCapture::None => None::<View>,
        PendingCapture::Error(msg) => {
            Some(view().pt_1().child(label(SharedString::from(msg), Type::Micro).text_color(|| theme().destructive)))
        }
        PendingCapture::Conflict { binding, conflicts } => {
            let current_os = try_os().unwrap_or(Os::Windows);
            let style = kb.resolved_glyph_style();
            let shown = binding.display(current_os, style);
            let names: Vec<&str> = conflicts.iter().map(|a| a.label()).collect();
            let msg = format!("{shown} is already bound to {}.", names.join(", "));
            let b_replace = binding.clone();
            let b_keep = binding;
            Some(
                view()
                    .mt_2()
                    .p_2p5()
                    .gap_2()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| crate::ui::ink(Ink::Attention).opacity(0.4))
                    .bg(|| crate::ui::ink(Ink::AttentionWash))
                    .child(label(SharedString::from(msg), Type::Micro).text_pretty().text_color(|| theme().foreground))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_1p5()
                            .child(button(Variant::Default, Size::Xs, "Keep both").on_press(move || {
                                let _ = pending.try_set(PendingCapture::None);
                                kb.add_binding(action, b_keep.clone(), false);
                                on_done();
                            }))
                            .child(button(Variant::Primary, Size::Xs, "Replace").on_press(move || {
                                let _ = pending.try_set(PendingCapture::None);
                                kb.add_binding(action, b_replace.clone(), true);
                                on_done();
                            })),
                    ),
            )
        }
    });

    view().gap_1().child(capture_box).child(feedback)
}

/// Renders removable binding pills for an `ActionId`.
pub(crate) fn binding_chips(kb: Keybindings, action: ActionId) -> impl IntoElement {
    dynamic(move || {
        let current_os = try_os().unwrap_or(Os::Windows);
        let style = kb.resolved_glyph_style();
        let bindings = kb.bindings_for(action);
        untracked(|| {
            if bindings.is_empty() {
                return label("Unbound", Type::Micro).text_color(|| theme().muted_foreground).into_element();
            }
            let chips: Vec<View> = bindings
                .into_iter()
                .map(|binding| {
                    let is_pad = binding.is_gamepad();
                    let is_remote = binding.is_remote();
                    let is_hw = is_pad || is_remote;
                    let display = binding.display(current_os, style);
                    let remove_target = binding.clone();
                    let spoken = SharedString::from(if is_pad {
                        format!("Remove controller button {display}")
                    } else if is_remote {
                        format!("Remove remote button {display}")
                    } else {
                        format!("Remove {display}")
                    });
                    let remove_btn = nsh_base::button()
                        .size(px(16.0))
                        .items_center()
                        .justify_center()
                        .when(is_hw, |b| b.rounded_full())
                        .when(!is_hw, |b| b.rounded(|| corner(Corner::Small)))
                        .text_color(|| theme().muted_foreground)
                        .transition_all()
                        .duration(INSTANT)
                        .hover(move |s| {
                            s.bg(move || if is_hw { theme().background } else { theme().muted })
                                .text_color(|| theme().foreground)
                        })
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || kb.remove_binding(action, &remove_target))
                        .child(icon(Icon::Close, 10.0));
                    if is_hw {
                        let hw_glyph = if is_pad { Icon::Gamepad } else { Icon::Remote };
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .pl_2()
                            .pr_1()
                            .h(px(24.0))
                            .rounded_full()
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().muted)
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .text_color(|| theme().muted_foreground)
                                    .child(icon(hw_glyph, 11.0)),
                            )
                            .child(
                                mono(SharedString::from(display), Type::Micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(|| theme().foreground),
                            )
                            .child(remove_btn)
                    } else {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .pl_2()
                            .pr_1()
                            .h(px(24.0))
                            .rounded(|| corner(Corner::Small))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().background)
                            .child(mono(SharedString::from(display), Type::Micro).text_color(|| theme().foreground))
                            .child(remove_btn)
                    }
                })
                .collect();
            view().flex_row().flex_wrap().items_center().gap_1p5().children(chips).into_element()
        })
    })
}

/// Lightweight overlay dialog shown when the user right-clicks any bindable button and chooses
/// "Bind key…".
pub(crate) fn quick_bind_overlay(kb: Keybindings) -> impl IntoElement {
    let is_open = move || kb.quick_bind_target().is_some();
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    let last_action = signal(ActionId::CardPrimary);
    effect(move || {
        if let Some(action) = kb.quick_bind_target() {
            last_action.set(action);
        }
    });

    when(on_screen, move || {
        let close = move || kb.close_quick_bind();
        let backdrop = view()
            .absolute()
            .inset_0()
            .bg(|| crate::ui::ink(Ink::Scrim).opacity(0.3))
            .bind_motion(&backdrop_motion)
            .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
            .on_press(close);

        let content = dynamic(move || {
            let action = last_action.get();
            untracked(|| {
                let head = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap_0p5()
                            .child(label(action.label(), Type::Body).font_weight(STRONG))
                            .child(
                                label(action.description(), Type::Micro)
                                    .text_pretty()
                                    .text_color(|| theme().muted_foreground),
                            ),
                    )
                    .child(small_icon_button(Icon::Close, || "Close".into()).on_press(close));

                let current_row = view()
                    .gap_1()
                    .child(
                        label("Current bindings", Type::Micro)
                            .font_weight(STRONG)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(binding_chips(kb, action));

                let footer = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(
                        button(Variant::Ghost, Size::Xs, "All shortcuts\u{2026}")
                            .on_press(move || kb.open_shortcuts_settings()),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(when(
                                move || kb.is_customized(action),
                                move || {
                                    button(Variant::Default, Size::Xs, "Reset")
                                        .on_press(move || kb.reset_action(action))
                                },
                            ))
                            .child(button(Variant::Default, Size::Xs, "Done").on_press(close)),
                    );

                view()
                    .w_full()
                    .max_w(px(420.0))
                    .p_4()
                    .gap_3()
                    .rounded(|| corner(Corner::Largest))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_2xl()
                    .test_id("quick-bind-dialog")
                    .child(head)
                    .child(when(is_open, move || key_recorder(kb, action, close)))
                    .child(current_row)
                    .child(footer)
            })
        });

        let center = view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .p_4()
            .pointer_events(PointerEvents::BoxNone)
            .child(view().w_full().max_w(px(420.0)).bind_motion(&card_motion).child(content));

        view()
            .absolute()
            .inset_0()
            .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
            .child(backdrop)
            .child(center)
    })
}

/// Non-blocking floating prompt shown when a game controller connects while no gamepad bindings are
/// active, offering one-click switching to the Gamepad preset without cluttering keyboard-only setups.
pub(crate) fn controller_connected_banner(kb: Keybindings) -> impl IntoElement {
    when(
        move || kb.pad_prompt().is_some(),
        move || {
            let arrives = motion().entering(crate::ui::motion::line_arrives());
            let title = move || {
                kb.pad_prompt()
                    .map(|info| SharedString::from(format!("{} connected", info.name)))
                    .unwrap_or_else(|| SharedString::from("Controller connected"))
            };
            view().absolute().left_0().right_0().bottom_4().items_center().pointer_events(PointerEvents::BoxNone).child(
                view()
                    .bind_motion(&arrives)
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .pl_3()
                    .pr_2()
                    .py_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .test_id("pad-connected-banner")
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(|| crate::ui::ink(Ink::Live))
                            .child(icon(Icon::Gamepad, 14.0)),
                    )
                    .child(label(title, Type::Step).font_weight(FontWeight::MEDIUM).text_color(|| theme().foreground))
                    .child(
                        button(Variant::Primary, Size::Xs, "Use Gamepad")
                            .test_id("pad-prompt-accept")
                            .on_press(move || kb.accept_pad_prompt()),
                    )
                    .child(
                        small_icon_button(Icon::Close, || SharedString::from("Dismiss"))
                            .test_id("pad-prompt-dismiss")
                            .on_press(move || kb.dismiss_pad_prompt()),
                    ),
            )
        },
    )
}

/// Non-blocking floating prompt shown when a native HID TV remote connects while TV Remote
/// bindings are not yet active, offering one-click activation without cluttering keyboard setups.
pub(crate) fn remote_connected_banner(kb: Keybindings) -> impl IntoElement {
    when(
        move || kb.remote_prompt().is_some(),
        move || {
            let arrives = motion().entering(crate::ui::motion::line_arrives());
            let title = move || match kb.remote_prompt() {
                Some(info) if info.has_mic => SharedString::from(format!("{} connected \u{00b7} Mic ready", info.name)),
                Some(info) => SharedString::from(format!("{} connected", info.name)),
                None => SharedString::from("TV Remote connected"),
            };
            view().absolute().left_0().right_0().bottom_4().items_center().pointer_events(PointerEvents::BoxNone).child(
                view()
                    .bind_motion(&arrives)
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .pl_3()
                    .pr_2()
                    .py_1p5()
                    .rounded_full()
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .test_id("remote-connected-banner")
                    .child(
                        view().flex_shrink_0().text_color(|| crate::ui::ink(Ink::Live)).child(icon(Icon::Remote, 14.0)),
                    )
                    .child(label(title, Type::Step).font_weight(FontWeight::MEDIUM).text_color(|| theme().foreground))
                    .child(
                        button(Variant::Primary, Size::Xs, "Use TV Remote")
                            .test_id("remote-prompt-accept")
                            .on_press(move || kb.accept_remote_prompt()),
                    )
                    .child(
                        small_icon_button(Icon::Close, || SharedString::from("Dismiss"))
                            .test_id("remote-prompt-dismiss")
                            .on_press(move || kb.dismiss_remote_prompt()),
                    ),
            )
        },
    )
}

fn mode_segment(kb: Keybindings, target: RemoteMode, text_override: impl Fn() -> SharedString + 'static) -> View {
    let active = move || !kb.remote_paused() && kb.remote_mode() == target;
    let bg = move || {
        if !active() {
            return theme().card.opacity(0.0);
        }
        match target {
            RemoteMode::Navigate => crate::ui::ink(Ink::Live),
            RemoteMode::Stage => crate::ui::ink(Ink::Attention),
            RemoteMode::Session => theme().muted,
        }
    };
    let fg = move || {
        if !active() {
            return theme().muted_foreground;
        }
        match target {
            RemoteMode::Navigate => theme().primary_foreground,
            RemoteMode::Stage => theme().color("attention-foreground").unwrap_or_else(|| theme().primary_foreground),
            RemoteMode::Session => theme().foreground,
        }
    };
    view()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(bg)
        .child(label(text_override, Type::Micro).font_weight(STRONG).text_color(fg))
}

fn remote_mode_expanded(kb: Keybindings, is_new_session: impl Fn() -> bool) -> bool {
    kb.remote_paused() || kb.remote_mode() != RemoteMode::Session || is_new_session()
}

fn remote_mode_icon_color(kb: Keybindings) -> AdaptiveColor {
    if !kb.remote_paused() && kb.remote_mode() == RemoteMode::Navigate {
        crate::ui::ink(Ink::Live)
    } else if !kb.remote_paused() && kb.remote_mode() == RemoteMode::Stage {
        crate::ui::ink(Ink::AttentionText)
    } else {
        theme().muted_foreground
    }
}

/// Compact single-row TV remote mode pill hosted inside the 44px desktop top bar.
/// Stays flat and unobtrusive beside the trailing toolbar controls; contextual D-pad hints live
/// in [`remote_mode_hint_strip`] directly below the top bar whenever expanded.
pub(crate) fn remote_mode_pill(
    kb: Keybindings,
    is_new_session: impl Fn() -> bool + Copy + 'static,
    stage_open: impl Fn() -> bool + Copy + 'static,
    on_cycle_mode: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    when(
        move || kb.show_remote_mode_indicator(),
        move || {
            let is_navigate = move || !kb.remote_paused() && kb.remote_mode() == RemoteMode::Navigate;
            let is_stage = move || !kb.remote_paused() && kb.remote_mode() == RemoteMode::Stage;
            let show_stage_seg = move || stage_open() || is_stage();
            let expanded = move || remote_mode_expanded(kb, is_new_session);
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
                if kb.remote_mode() == RemoteMode::Session && is_new_session() {
                    SharedString::from("New session")
                } else {
                    SharedString::from("Session")
                }
            };
            let mode_name = move || {
                if kb.remote_paused() {
                    SharedString::from("Paused")
                } else {
                    SharedString::from(kb.remote_mode().label())
                }
            };
            let segments = when(
                move || !kb.remote_paused(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .child(mode_segment(kb, RemoteMode::Session, session_label))
                        .child(mode_segment(kb, RemoteMode::Navigate, || SharedString::from("Navigate")))
                        .child(when(show_stage_seg, move || {
                            mode_segment(kb, RemoteMode::Stage, || SharedString::from("Stage"))
                        }))
                },
            );
            let paused_chip = when(
                move || kb.remote_paused(),
                move || {
                    view()
                        .px_2()
                        .py_0p5()
                        .rounded_full()
                        .bg(|| theme().muted)
                        .child(label("Paused", Type::Micro).font_weight(STRONG).text_color(|| theme().foreground))
                },
            );
            view().flex_shrink_0().mr_1().window_drag(false).child(
                crate::ui::pressable()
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
                    .bg(|| theme().card)
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.border_color(|| theme().muted_foreground.opacity(0.65)))
                    .active(|s| s.bg(|| theme().muted))
                    .test_id("remote-mode-indicator")
                    .accessibility_label(move || Some(SharedString::from(format!("TV remote mode: {}", mode_name()))))
                    .on_press(on_cycle_mode)
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(move || remote_mode_icon_color(kb))
                            .child(icon(Icon::Remote, 13.0)),
                    )
                    .child(segments)
                    .child(paused_chip)
                    .child(when(
                        move || !expanded(),
                        move || label("Hold \u{2302}", Type::Micro).px_0p5().text_color(|| theme().muted_foreground),
                    )),
            )
        },
    )
}

const REMOTE_HINT_STRIP_H: f32 = 28.0;

/// Slim docked contextual D-pad hint strip placed directly below the top bar whenever TV remote
/// mode is expanded (`New session`, `Navigate`, `Stage`, or `Paused`). Collapses smoothly in
/// normal `Session` mode and stays docked behind `cover_layer` overlays so opening or closing
/// palettes, dialogs, or the TV Remote Guide never shifts the workspace underneath.
pub(crate) fn remote_mode_hint_strip(
    kb: Keybindings,
    is_new_session: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let expanded = computed(move || kb.show_remote_mode_indicator() && remote_mode_expanded(kb, is_new_session));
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
                    if kb.remote_paused() {
                        SharedString::from("Paused")
                    } else {
                        match kb.remote_mode() {
                            RemoteMode::Session => SharedString::from("New session"),
                            RemoteMode::Navigate => match kb.remote_nav_zone() {
                                RemoteNavZone::Sidebar => SharedString::from("Navigate \u{00b7} Sidebar"),
                                RemoteNavZone::Session => SharedString::from("Navigate \u{00b7} Pane"),
                                RemoteNavZone::Stage => SharedString::from("Navigate \u{00b7} Stage"),
                            },
                            RemoteMode::Stage => SharedString::from("Stage"),
                        }
                    }
                };
                let hints = move || -> SharedString {
                    if kb.remote_paused() {
                        SharedString::from("Remote paused \u{00b7} Hold \u{23fb} to resume")
                    } else {
                        match kb.remote_mode() {
                            RemoteMode::Session => SharedString::from(
                                "\u{25c0} Agent \u{00b7} \u{25b6} Branch \u{00b7} \u{25b2}\u{25bc}/\u{2261} Repos \u{00b7} Hold Mic Speak",
                            ),
                            RemoteMode::Navigate => {
                                if kb.has_active_trap_scope() {
                                    SharedString::from(
                                        "\u{25b2}\u{25bc}\u{25c0}\u{25b6} Pick \u{00b7} OK Select \u{00b7} < Close",
                                    )
                                } else {
                                    match kb.remote_nav_zone() {
                                        RemoteNavZone::Sidebar => {
                                            if kb.has_remote_focused_item() {
                                                SharedString::from(
                                                    "\u{25c0}\u{25b6} Controls \u{00b7} \u{25b2}\u{25bc} List \u{00b7} OK Act \u{00b7} < Back",
                                                )
                                            } else if kb.has_remote_focus_in_zone(RemoteNavZone::Session) {
                                                SharedString::from(
                                                    "\u{25b2}\u{25bc} Pick \u{00b7} \u{25b6} Pane \u{00b7} OK Open \u{00b7} < Back",
                                                )
                                            } else if kb.has_remote_focus_in_zone(RemoteNavZone::Stage) {
                                                SharedString::from(
                                                    "\u{25b2}\u{25bc} Pick \u{00b7} \u{25b6} Stage \u{00b7} OK Open \u{00b7} < Back",
                                                )
                                            } else {
                                                SharedString::from("\u{25b2}\u{25bc} Pick \u{00b7} OK Open \u{00b7} < Back")
                                            }
                                        }
                                        RemoteNavZone::Session => {
                                            if kb.has_remote_focus_in_zone(RemoteNavZone::Stage) {
                                                SharedString::from(
                                                    "\u{25c0} Sidebar \u{00b7} \u{25b2}\u{25bc}\u{25c0}\u{25b6} Controls \u{00b7} \u{25b6} Stage \u{00b7} OK Act",
                                                )
                                            } else {
                                                SharedString::from(
                                                    "\u{25c0} Sidebar \u{00b7} \u{25b2}\u{25bc}\u{25c0}\u{25b6} Controls \u{00b7} OK Act \u{00b7} < Back",
                                                )
                                            }
                                        }
                                        RemoteNavZone::Stage => SharedString::from(
                                            "\u{25c0} Pane \u{00b7} \u{25b2}\u{25bc} Sections \u{00b7} \u{25c0}\u{25b6} Pick \u{00b7} OK Act",
                                        ),
                                    }
                                }
                            }
                            RemoteMode::Stage => SharedString::from(
                                "\u{25b2}\u{25bc} Scroll \u{00b7} \u{25c0}\u{25b6} Tabs \u{00b7} OK Act \u{00b7} < Back",
                            ),
                        }
                    }
                };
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
                                    .text_color(move || remote_mode_icon_color(kb))
                                    .child(icon(Icon::Remote, 12.0)),
                            )
                            .child(label(zone_label, Type::Micro).font_weight(STRONG).text_color(|| theme().foreground)),
                    )
                    .child(
                        label(hints, Type::Micro)
                            .text_color(|| theme().muted_foreground)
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
                .border_color(|| theme().border)
                .bg(|| theme().muted)
                .child(mono(keys, Type::Micro).font_weight(STRONG).text_color(|| theme().foreground)),
        )
        .child(label(desc, Type::Step).text_color(|| theme().muted_foreground).flex_1().text_right())
}

/// Translucent on-screen TV remote button cheat sheet toggled by holding Menu (`ActionId::NavRemoteHud`).
pub(crate) fn remote_hud_overlay(kb: Keybindings) -> impl IntoElement {
    let is_open = move || kb.remote_hud_open();
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    when(on_screen, move || {
        let close = move || kb.set_remote_hud_open(false);
        let status_text = move || -> SharedString {
            if kb.remote_paused() {
                SharedString::from("Remote paused \u{00b7} Hold Power to resume")
            } else if let Some(info) = kb.connected_remote() {
                if info.has_mic {
                    SharedString::from(format!("{} \u{00b7} Mic ready", info.name))
                } else {
                    SharedString::from(info.name)
                }
            } else {
                SharedString::from("TV Remote controls")
            }
        };
        let mode_label = move || SharedString::from(format!("{} mode", kb.remote_mode().label()));
        let mode_chip_bg = move || match kb.remote_mode() {
            RemoteMode::Navigate => crate::ui::ink(Ink::Live),
            RemoteMode::Stage => crate::ui::ink(Ink::Attention),
            RemoteMode::Session => theme().muted,
        };
        let mode_chip_fg = move || match kb.remote_mode() {
            RemoteMode::Navigate | RemoteMode::Stage => theme().primary_foreground,
            RemoteMode::Session => theme().foreground,
        };
        let dpad_desc = move || -> SharedString {
            match kb.remote_mode() {
                RemoteMode::Session => {
                    SharedString::from("Scroll feed \u{00b7} \u{25b6} Accept / 2\u{00d7}\u{25b6} Send suggestion")
                }
                RemoteMode::Navigate => SharedString::from(
                    "\u{25b2}\u{25bc} Pick \u{00b7} \u{25c0}\u{25b6} Move across Sidebar / PR tray / Stage",
                ),
                RemoteMode::Stage => {
                    SharedString::from("\u{25b2}\u{25bc} Scroll Stage \u{00b7} \u{25c0}\u{25b6} Switch Stage tabs")
                }
            }
        };
        let ok_desc = move || -> SharedString {
            match kb.remote_mode() {
                RemoteMode::Session => SharedString::from("Approve or send draft / Allow always"),
                RemoteMode::Navigate => SharedString::from("Open session / Settle or pin"),
                RemoteMode::Stage => SharedString::from("Approve/merge or toggle zoom"),
            }
        };
        let mic_desc = move || -> SharedString {
            match kb.remote_mode() {
                RemoteMode::Navigate => SharedString::from("Voice-start a new session"),
                _ => SharedString::from("Hold to talk / 2\u{00d7} Mic hands-free toggle"),
            }
        };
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
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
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
                                        view().text_color(|| crate::ui::ink(Ink::Live)).child(icon(Icon::Remote, 15.0)),
                                    )
                                    .child(label("TV Remote Guide", Type::Body).font_weight(STRONG))
                                    .child(view().px_2().py_0p5().rounded_full().bg(mode_chip_bg).child(
                                        label(mode_label, Type::Micro).font_weight(STRONG).text_color(mode_chip_fg),
                                    )),
                            )
                            .child(small_icon_button(Icon::Close, || SharedString::from("Close")).on_press(close)),
                    )
                    .child(label(status_text, Type::Meta).text_color(|| theme().muted_foreground))
                    .child(
                        view()
                            .mt_1()
                            .child(hud_legend_row("\u{2302} / 2\u{00d7}\u{2302} / Hold \u{2302}", || {
                                SharedString::from("Glance / New session / Navigate mode")
                            }))
                            .child(hud_legend_row("TV / 2\u{00d7}TV / Hold TV", || {
                                SharedString::from("Right Stage / Zoom Stage / Stage scroll")
                            }))
                            .child(hud_legend_row("\u{25b2}\u{25bc}\u{25c0}\u{25b6}", dpad_desc))
                            .child(hud_legend_row("OK / Hold OK", ok_desc))
                            .child(hud_legend_row("Hold / 2\u{00d7} Mic", mic_desc))
                            .child(hud_legend_row("< / Hold <", || {
                                SharedString::from("Exit mode, reject, or dismiss / Never allow")
                            }))
                            .child(hud_legend_row("\u{2261} / 2\u{00d7}\u{2261} / Hold \u{2261}", || {
                                SharedString::from("Quick Switcher / Commands / Guide")
                            }))
                            .child(hud_legend_row("+ / \u{2212}", || {
                                SharedString::from("Previous session / Next waiting (or active)")
                            }))
                            .child(hud_legend_row("\u{23fb} / Hold \u{23fb}", || {
                                SharedString::from("Stop agent / Pause remote (pocket lock)")
                            })),
                    ),
            )
    })
}
