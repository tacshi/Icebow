//! Settings → Shortcuts: keybinding profiles (Default, Gamepad, TV Remote), connected game
//! controller status & legend style, couch/remote mode, card badge visibility, and live keyboard +
//! gamepad binding editor.

use nsh_base::{input, theme};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    keybindings::{ActionGroup, ActionId, BadgeMode, GlyphStyle, Preset, RemoteBackgroundMode, RemoteVoiceRelease},
    ui::{
        Corner, Icon, STRONG, SegmentedStyle, Size, Type, Variant, binding_chips, button, corner, group_of, icon,
        key_recorder, label, note, row_button, rule, segmented, setting, status_note, toggle,
    },
};

pub(super) fn shortcuts(desk: Desk) -> impl IntoElement {
    shortcuts_view(desk.keybindings())
}

pub(crate) fn shortcuts_view(kb: crate::keybindings::Keybindings) -> impl IntoElement {
    let filter = signal(String::new());
    let recording_action: Signal<Option<ActionId>> = signal(None);

    // Ensure recording flag stays cleared if Settings closes while a row recorder is active.
    cleanup(move || {
        kb.set_recording_flag(false);
    });

    // --- Profile & controller status -------------------------------------------------------
    let presets = vec![
        (Preset::Default.key(), None, Preset::Default.name()),
        (Preset::Gamepad.key(), None, Preset::Gamepad.name()),
        (Preset::TvRemote.key(), None, Preset::TvRemote.name()),
    ];
    let preset_control = segmented(
        "Shortcut profile",
        SegmentedStyle::Standard,
        presets,
        move || kb.preset().key(),
        move |key| {
            if let Some(preset) = Preset::from_key(key) {
                recording_action.set(None);
                kb.set_preset(preset);
            }
        },
    );
    let preset_about = move || SharedString::from(kb.preset().about());

    let pad_connected = move || kb.connected_pad().is_some();
    let pad_status = move || -> SharedString {
        match kb.connected_pad() {
            Some(info) if kb.preset() == Preset::Gamepad || kb.has_any_gamepad_bindings() => {
                SharedString::from(format!("{} \u{00b7} Connected ({} legends)", info.name, info.style.label()))
            }
            Some(info) => SharedString::from(format!("{} \u{00b7} Connected", info.name)),
            None => SharedString::from("No game controller detected \u{00b7} Plug in or pair a controller anytime."),
        }
    };

    let controller_status_row = when(
        move || kb.show_controller_status(),
        move || {
            let switch_to_gamepad = when(
                move || kb.connected_pad().is_some() && kb.preset() != Preset::Gamepad,
                move || {
                    button(Variant::Soft, Size::Xs, "Use Gamepad").test_id("shortcuts-use-gamepad").on_press(
                        move || {
                            recording_action.set(None);
                            kb.accept_pad_prompt();
                        },
                    )
                },
            );
            view().child(rule()).child(
                status_note(pad_connected, pad_status).test_id("shortcuts-controller-status").child(switch_to_gamepad),
            )
        },
    );

    let glyph_options = vec![
        (GlyphStyle::Auto.key(), None, GlyphStyle::Auto.label()),
        (GlyphStyle::Xbox.key(), None, GlyphStyle::Xbox.label()),
        (GlyphStyle::PlayStation.key(), None, GlyphStyle::PlayStation.label()),
        (GlyphStyle::Nintendo.key(), None, GlyphStyle::Nintendo.label()),
    ];
    let glyph_row = when(
        move || kb.show_controller_glyphs(),
        move || {
            let glyph_control = segmented(
                "Controller glyphs",
                SegmentedStyle::Standard,
                glyph_options.clone(),
                move || kb.glyph_style().key(),
                move |key| {
                    if let Some(style) = GlyphStyle::from_key(key) {
                        kb.set_glyph_style(style);
                    }
                },
            );
            view().test_id("shortcuts-controller-glyphs").child(rule()).child(setting(
                "Controller button glyphs",
                "Choose how gamepad buttons appear on cards and tooltips.",
                glyph_control,
                false,
            ))
        },
    );

    let reset_all = when(
        move || kb.has_any_overrides(),
        move || {
            view().child(rule()).child(setting(
                "Custom overrides",
                "Restore every action in this profile back to its default bindings.",
                row_button("Reset all", false).test_id("shortcuts-reset-all").on_press(move || {
                    recording_action.set(None);
                    kb.reset_all();
                }),
                false,
            ))
        },
    );

    let remote_connected = move || kb.connected_remote().is_some();
    let remote_status = move || -> SharedString {
        match kb.connected_remote() {
            Some(info) if kb.remote_paused() => {
                SharedString::from(format!("{} \u{00b7} Paused (Hold Power to resume)", info.name))
            }
            Some(info) if info.has_mic => {
                SharedString::from(format!("{} \u{00b7} Connected (HID + BLE Mic ready)", info.name))
            }
            Some(info) => SharedString::from(format!("{} \u{00b7} Connected (HID)", info.name)),
            None => SharedString::from("No native TV remote detected \u{00b7} Pair a Bluetooth TV remote anytime."),
        }
    };

    let remote_status_row = when(
        move || kb.show_remote_status(),
        move || {
            let switch_to_remote = when(
                move || kb.connected_remote().is_some() && kb.preset() != Preset::TvRemote,
                move || {
                    button(Variant::Soft, Size::Xs, "Use TV Remote").test_id("shortcuts-use-remote").on_press(
                        move || {
                            recording_action.set(None);
                            kb.accept_remote_prompt();
                        },
                    )
                },
            );
            let pause_toggle = when(
                move || kb.connected_remote().is_some(),
                move || {
                    button(Variant::Ghost, Size::Xs, move || {
                        SharedString::from(if kb.remote_paused() { "Resume" } else { "Pause" })
                    })
                    .test_id("shortcuts-remote-pause")
                    .on_press(move || kb.set_remote_paused(!kb.remote_paused()))
                },
            );
            view().child(rule()).child(
                status_note(remote_connected, remote_status)
                    .test_id("shortcuts-remote-status")
                    .child(pause_toggle)
                    .child(switch_to_remote),
            )
        },
    );

    let profile_group = group_of(
        "Profile",
        view()
            .child(setting("Preset", preset_about, preset_control, false))
            .child(controller_status_row)
            .child(remote_status_row)
            .child(glyph_row)
            .child(reset_all),
    );

    // --- Behavior & badges -----------------------------------------------------------------
    let badge_options = vec![
        (BadgeMode::Auto.key(), None, BadgeMode::Auto.label()),
        (BadgeMode::Always.key(), None, BadgeMode::Always.label()),
        (BadgeMode::Off.key(), None, BadgeMode::Off.label()),
    ];
    let badge_control = segmented(
        "Card button badges",
        SegmentedStyle::Standard,
        badge_options,
        move || kb.badge_mode().key(),
        move |key| {
            if let Some(mode) = BadgeMode::from_key(key) {
                kb.set_badge_mode(mode);
            }
        },
    );
    let badge_about = move || -> SharedString {
        if kb.show_controller_status() {
            SharedString::from(
                "Auto shows inline keycaps or controller badges once a controller, remote, or shortcut is used.",
            )
        } else {
            SharedString::from("Auto shows inline keycaps on card buttons once a remote preset or shortcut is used.")
        }
    };

    let behavior_group = group_of(
        "Behavior",
        view()
            .child(setting("Card button badges", badge_about, badge_control, false))
            .child(rule())
            .child(setting(
                "Couch / remote mode",
                "Blur an empty composer when approval cards arrive so single-key shortcuts work immediately.",
                toggle("Couch / remote mode", move || kb.couch_mode(), move |on| kb.set_couch_mode(on)),
                false,
            ))
            .child(rule())
            .child(setting(
                "Arrival safety guard",
                "Wait 300 ms on new approval cards before accepting commit shortcuts.",
                toggle(
                    "Arrival safety guard",
                    move || kb.arrival_guard_ms() > 0,
                    move |on| kb.set_arrival_guard_ms(if on { 300 } else { 0 }),
                ),
                false,
            ))
            .child(when(
                move || kb.show_remote_status(),
                move || {
                    let voice_opts = vec![
                        (RemoteVoiceRelease::Confirm.key(), None, RemoteVoiceRelease::Confirm.label()),
                        (RemoteVoiceRelease::AutoSend.key(), None, RemoteVoiceRelease::AutoSend.label()),
                    ];
                    let voice_control = segmented(
                        "Remote voice release",
                        SegmentedStyle::Standard,
                        voice_opts,
                        move || kb.remote_voice_release().key(),
                        move |key| {
                            if let Some(mode) = RemoteVoiceRelease::from_key(key) {
                                kb.set_remote_voice_release(mode);
                            }
                        },
                    );
                    let bg_opts = vec![
                        (RemoteBackgroundMode::Pause.key(), None, RemoteBackgroundMode::Pause.label()),
                        (RemoteBackgroundMode::WakeOnPower.key(), None, RemoteBackgroundMode::WakeOnPower.label()),
                    ];
                    let bg_control = segmented(
                        "Remote while minimized",
                        SegmentedStyle::Standard,
                        bg_opts,
                        move || kb.remote_background_mode().key(),
                        move |key| {
                            if let Some(mode) = RemoteBackgroundMode::from_key(key) {
                                kb.set_remote_background_mode(mode);
                            }
                        },
                    );
                    view()
                        .test_id("shortcuts-remote-options")
                        .child(rule())
                        .child(setting(
                            "Exclusive remote capture",
                            "Seize supported TV remotes while Alton is active so voice/media buttons never leak or beep.",
                            toggle(
                                "Exclusive remote capture",
                                move || kb.remote_exclusive(),
                                move |on| kb.set_remote_exclusive(on),
                            ),
                            false,
                        ))
                        .child(rule())
                        .child(setting(
                            "Remote voice button on release",
                            "Review dictated text in the Line and tap OK to send, or auto-send after 1.2 s.",
                            voice_control,
                            false,
                        ))
                        .child(rule())
                        .child(setting(
                            "Remote while minimized",
                            "Release the remote cleanly when Alton is minimized, or allow Power to bring Alton forward.",
                            bg_control,
                            false,
                        ))
                },
            )),
    );

    // --- Filter bar ------------------------------------------------------------------------
    let search_bar = view()
        .mb_2()
        .flex_row()
        .items_center()
        .gap_2()
        .h(px(36.0))
        .px_3()
        .rounded(|| corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 14.0)))
        .child(
            input()
                .value(move || filter.get())
                .on_change(move |text: &str| filter.set(text.to_owned()))
                .placeholder("Filter actions, cards, or keys\u{2026}")
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label("Filter shortcuts")
                .test_id("shortcuts-filter")
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(13.5)),
        )
        .child(when(
            move || filter.with(|q| !q.is_empty()),
            move || button(Variant::Ghost, Size::Xs, "Clear").on_press(move || filter.set(String::new())),
        ));

    // --- Grouped action rows ---------------------------------------------------------------
    let groups_view = dynamic(move || {
        let query = filter.get().trim().to_ascii_lowercase();
        let current_os = try_os().unwrap_or(nsh_core::platform::Os::Windows);
        let style = if query.is_empty() { GlyphStyle::Auto } else { kb.resolved_glyph_style() };
        untracked(|| {
            let mut rendered = Vec::new();
            for group in ActionGroup::ALL {
                let actions: Vec<ActionId> = ActionId::ALL
                    .into_iter()
                    .filter(|&a| {
                        if a.group() != group {
                            return false;
                        }
                        if query.is_empty() {
                            return true;
                        }
                        let bindings_text: String = kb
                            .bindings_for(a)
                            .iter()
                            .map(|b| format!("{} {}", b.canonical(), b.display(current_os, style)))
                            .collect::<Vec<_>>()
                            .join(" ");
                        let hay = format!("{} {} {} {}", a.label(), a.description(), a.id(), bindings_text)
                            .to_ascii_lowercase();
                        query.split_whitespace().all(|tok| hay.contains(tok))
                    })
                    .collect();
                if actions.is_empty() {
                    continue;
                }
                let rows: Vec<View> = actions
                    .into_iter()
                    .enumerate()
                    .map(|(idx, action)| action_row(kb, action, idx > 0, recording_action))
                    .collect();
                rendered.push(group_of(group.title(), view().children(rows)));
            }
            if rendered.is_empty() {
                return view().py_4().child(note("No shortcuts match that filter.")).into_element();
            }
            view().children(rendered).into_element()
        })
    });

    let tip = view().mb_4().px_1().child(
        label(
            "Tip: Right-click any card button or toolbar button anywhere in Alton to bind or change its key directly.",
            Type::Meta,
        )
        .text_pretty()
        .text_color(|| theme().muted_foreground),
    );

    view()
        .test_id("settings-shortcuts")
        .child(profile_group)
        .child(behavior_group)
        .child(search_bar)
        .child(tip)
        .child(groups_view)
}

fn action_row(
    kb: crate::keybindings::Keybindings,
    action: ActionId,
    with_rule: bool,
    recording_action: Signal<Option<ActionId>>,
) -> View {
    let is_recording = move || recording_action.get() == Some(action);
    let words = view()
        .flex_1()
        .min_w(px(0.0))
        .gap_0p5()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(label(action.label(), Type::Body).font_weight(FontWeight::MEDIUM))
                .child(when(
                    move || kb.is_customized(action),
                    || {
                        view()
                            .flex_shrink_0()
                            .px_1p5()
                            .py(px(1.0))
                            .rounded_full()
                            .bg(|| crate::ui::ink(crate::ui::Ink::LiveWash))
                            .child(
                                label("Custom", Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(|| crate::ui::ink(crate::ui::Ink::Live)),
                            )
                    },
                )),
        )
        .child(label(action.description(), Type::Meta).text_pretty().text_color(|| theme().muted_foreground));

    let record_btn =
        button(Variant::Default, Size::Xs, move || SharedString::from(if is_recording() { "Cancel" } else { "Bind" }))
            .test_id(&format!("bind-{}", action.id()))
            .on_press(move || {
                if recording_action.get_untracked() == Some(action) {
                    recording_action.set(None);
                } else {
                    recording_action.set(Some(action));
                }
            });

    let reset_btn = when(
        move || kb.is_customized(action),
        move || {
            button(Variant::Ghost, Size::Xs, "Reset")
                .test_id(&format!("reset-{}", action.id()))
                .on_press(move || kb.reset_action(action))
        },
    );

    let narrow = crate::ui::compact();
    let controls = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .when(!narrow, |v| v.justify_end().max_w(px(280.0)).flex_shrink_0())
        .gap_1p5()
        .child(binding_chips(kb, action))
        .child(record_btn)
        .child(reset_btn);

    let main_row = if narrow {
        view().py_2p5().gap_2().child(words).child(controls)
    } else {
        view().py_2p5().flex_row().items_center().justify_between().gap_4().child(words).child(controls)
    };

    let recorder =
        when(is_recording, move || view().pb_2p5().child(key_recorder(kb, action, move || recording_action.set(None))));

    view().child(with_rule.then(rule)).child(main_row).child(recorder)
}
