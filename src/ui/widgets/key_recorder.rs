//! Inline Quick-Bind modal opened by right-clicking any bindable button ("Bind key…"), plus
//! the reusable live key + gamepad + plugin trigger recorder control shared with Settings → Shortcuts.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::{KeyCapture, KeyEvent, platform::Os, prelude::*};

use crate::{
    keybindings::{ActionId, Binding, Keybindings, NavZone, Preset, focus_scope, key_event_to_binding},
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, button, corner, icon, label, mono,
        overlay_presence, palette_closes, palette_opens, small_icon_button,
    },
};

/// Result of pressing a key or controller button inside the live recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingCapture {
    None,
    Error(String),
    Conflict { binding: Binding, conflicts: Vec<ActionId> },
}

/// Reusable live key & controller/plugin button recorder box. Focuses automatically on mount so
/// the user can immediately press a keyboard shortcut, game controller button/chord, or enabled
/// input-plugin trigger.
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

    let pad_id = kb.start_pad_capture(move |chord| {
        commit(Binding::Gamepad(chord));
    });
    let plugin_id = kb.start_plugin_capture(move |binding| {
        commit(binding);
    });
    cleanup(move || {
        kb.stop_pad_capture(pad_id);
        kb.stop_plugin_capture(plugin_id);
    });

    effect(move || {
        capture_ref.focus();
    });

    let on_key_down = move |event: &KeyEvent| {
        if event.repeat || event.is_composing {
            return;
        }
        let no_mods = !event.modifiers.ctrl && !event.modifiers.alt && !event.modifiers.shift && !event.modifiers.cmd;
        if no_mods && matches!(event.key.as_str(), "Escape" | "Esc") {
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
        if let Some((_, prompt)) = kb.active_recorder_hint() {
            SharedString::from(prompt)
        } else if kb.connected_pad().is_some() || kb.preset() == Preset::Gamepad {
            SharedString::from("Press any key or controller button\u{2026}")
        } else {
            SharedString::from("Press any key\u{2026}")
        }
    };
    let prompt_icon = move || {
        if let Some((ic, _)) = kb.active_recorder_hint() {
            Icon::of_input_plugin(ic)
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
        .label("Press any key or controller button to bind. Press Escape to cancel.")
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
        .child(
            button(Variant::Ghost, Size::Xs, "Cancel")
                .test_id("key-recorder-cancel")
                .on_press(move || {
                    pending.set(PendingCapture::None);
                    on_done();
                })
                .nav_focus_in_trap(2, 70, false, move || {
                    pending.set(PendingCapture::None);
                    on_done();
                    true
                }),
        );

    let feedback = dynamic(move || match pending.get() {
        PendingCapture::None => None::<View>,
        PendingCapture::Error(msg) => {
            Some(view().pt_1().child(label(SharedString::from(msg), Type::Micro).text_color(|| theme().destructive)))
        }
        PendingCapture::Conflict { binding, conflicts } => {
            let current_os = try_os().unwrap_or(Os::Windows);
            let style = kb.resolved_glyph_style();
            let shown = kb.format_binding(&binding, current_os, style);
            let names: Vec<&str> = conflicts.iter().map(|a| a.label()).collect();
            let msg = format!("{shown} is already bound to {}.", names.join(", "));
            let b_replace = binding.clone();
            let b_replace_nav = binding.clone();
            let b_keep = binding.clone();
            let b_keep_nav = binding;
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
                            .child(
                                button(Variant::Default, Size::Xs, "Keep both")
                                    .on_press(move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_keep.clone(), false);
                                        on_done();
                                    })
                                    .nav_focus_in_trap(2, 71, false, move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_keep_nav.clone(), false);
                                        on_done();
                                        true
                                    }),
                            )
                            .child(
                                button(Variant::Primary, Size::Xs, "Replace")
                                    .on_press(move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_replace.clone(), true);
                                        on_done();
                                    })
                                    .nav_focus_in_trap(2, 72, false, move || {
                                        let _ = pending.try_set(PendingCapture::None);
                                        kb.add_binding(action, b_replace_nav.clone(), true);
                                        on_done();
                                        true
                                    }),
                            ),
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
                    let plugin_icon = kb.plugin_icon_for_binding(&binding).map(Icon::of_input_plugin);
                    let is_plugin = binding.is_plugin();
                    let is_hw = is_pad || is_plugin;
                    let display = kb.format_binding(&binding, current_os, style);
                    let remove_target = binding.clone();
                    let remove_target_nav = binding;
                    let spoken = SharedString::from(if is_pad {
                        format!("Remove controller button {display}")
                    } else if is_plugin {
                        format!("Remove button {display}")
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
                        .nav_focus_in_trap(2, 55, false, move || {
                            kb.remove_binding(action, &remove_target_nav);
                            true
                        })
                        .child(icon(Icon::Close, 10.0));
                    if is_hw {
                        let hw_glyph = if is_pad { Some(Icon::Gamepad) } else { plugin_icon };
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
                            .child(hw_glyph.map(|glyph| {
                                view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(glyph, 11.0))
                            }))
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
        focus_scope(
            NavZone::Session,
            is_open,
            true,
            Some(Rc::new(move || {
                close();
                true
            })),
            move || {
                let backdrop = view()
                    .absolute()
                    .inset_0()
                    .bg(|| crate::ui::ink(Ink::Scrim).opacity(0.3))
                    .bind_motion(&backdrop_motion)
                    .style_when(move || !is_open(), |s| s.pointer_events(PointerEvents::None))
                    .on_press(close);

                let content =
                    dynamic(move || {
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
                                .child(
                                    small_icon_button(Icon::Close, || "Close".into())
                                        .on_press(close)
                                        .nav_focus_in_trap(0, 100, false, move || {
                                            close();
                                            true
                                        }),
                                );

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
                                        .on_press(move || kb.open_shortcuts_settings())
                                        .nav_focus_in_trap(3, 10, false, move || {
                                            kb.open_shortcuts_settings();
                                            true
                                        }),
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
                                                    .nav_focus_in_trap(3, 20, false, move || {
                                                        kb.reset_action(action);
                                                        true
                                                    })
                                            },
                                        ))
                                        .child(
                                            button(Variant::Default, Size::Xs, "Done")
                                                .on_press(close)
                                                .nav_focus_in_trap(3, 30, true, move || {
                                                    close();
                                                    true
                                                }),
                                        ),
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
            },
        )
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
                        .pr_1p5()
                        .py_1p5()
                        .rounded_full()
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_lg()
                        .role(AccessibilityRole::Status)
                        .test_id("pad-connected-banner")
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(|| crate::ui::ink(Ink::Live))
                                .child(icon(Icon::Gamepad, 14.0)),
                        )
                        .child(
                            label(title, Type::Step)
                                .font_weight(FontWeight::MEDIUM)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(|| theme().foreground),
                        )
                        .child(
                            button(Variant::Primary, Size::Xs, "Use Gamepad")
                                .flex_shrink_0()
                                .rounded_full()
                                .test_id("pad-prompt-accept")
                                .on_press(move || kb.accept_pad_prompt())
                                .nav_focus_scoped(NavZone::Session, 90, 10, false, move || {
                                    kb.accept_pad_prompt();
                                    true
                                }),
                        )
                        .child(
                            small_icon_button(Icon::Close, || SharedString::from("Dismiss"))
                                .rounded_full()
                                .test_id("pad-prompt-dismiss")
                                .on_press(move || kb.dismiss_pad_prompt())
                                .nav_focus_scoped(NavZone::Session, 90, 11, false, move || {
                                    kb.dismiss_pad_prompt();
                                    true
                                }),
                        ),
                )
        },
    )
}
