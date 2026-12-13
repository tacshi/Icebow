//! Inline Quick-Bind modal opened by right-clicking any bindable button ("Bind key…"), plus
//! the reusable live key + gamepad recorder control shared with Settings → Shortcuts.

use nsh_base::theme;
use nsh_core::{KeyCapture, KeyEvent, platform::Os, prelude::*};

use crate::{
    keybindings::{ActionId, Binding, Keybindings, Preset, key_event_to_binding},
    ui::{
        Corner, INSTANT, Icon, Ink, STRONG, Size, Type, Variant, button, corner, icon, label, mono, overlay_presence,
        palette_closes, palette_opens, small_icon_button,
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
            let arrives = motion().entering(super::super::motion::line_arrives());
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
            let arrives = motion().entering(super::super::motion::line_arrives());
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

/// Translucent on-screen TV remote button cheat sheet toggled by holding Menu (`ActionId::NavRemoteHud`).
pub(crate) fn remote_hud_overlay(kb: Keybindings) -> impl IntoElement {
    let is_open = move || kb.remote_hud_open();
    let (card_motion, backdrop_motion, on_screen) = overlay_presence(is_open, palette_opens, palette_closes);
    let legend_row = |keys: &'static str, desc: &'static str| {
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
    };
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
                    .max_w(px(420.0))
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
                                    .child(label("TV Remote Guide", Type::Body).font_weight(STRONG)),
                            )
                            .child(small_icon_button(Icon::Close, || SharedString::from("Close")).on_press(close)),
                    )
                    .child(label(status_text, Type::Meta).text_color(|| theme().muted_foreground))
                    .child(
                        view()
                            .mt_1()
                            .child(legend_row("Hold Mic", "Talk into remote mic (release to finish)"))
                            .child(legend_row("OK / Hold OK", "Approve or send draft / Allow always"))
                            .child(legend_row("< / Hold <", "Reject, dismiss, or discard / Never allow"))
                            .child(legend_row("+ / \u{2212}", "Next waiting session / Previous session"))
                            .child(legend_row("\u{2302} / Hold \u{2302}", "Toggle Glance / Jump to waiting"))
                            .child(legend_row("\u{2261} / Hold \u{2261}", "Inspect card details / Toggle this guide"))
                            .child(legend_row("TV / Hold TV", "Toggle Right Stage / Split Stage"))
                            .child(legend_row("\u{23fb} / Hold \u{23fb}", "Stop agent / Pause remote (pocket lock)")),
                    ),
            )
    })
}
