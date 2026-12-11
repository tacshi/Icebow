//! Headless UI and end-to-end tests for customizable card button keybindings, BadgeMode::Auto,
//! right-click Quick-Bind flow, TV Remote preset, and Gamepad chords.

use std::{
    rc::Rc,
    sync::atomic::{AtomicUsize, Ordering},
};

use nsh_core::{platform::Os, prelude::*};
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

use super::shortcuts::shortcuts_view;
use crate::{
    keybindings::{
        ActionId, BadgeMode, Binding, CardHandlers, CardPriority, GlyphStyle, Keybindings, KeybindingsConfig,
        PadButton, PadChord, Preset,
    },
    ui::{Size as ButtonSize, Variant, action_button, bindable, quick_bind_overlay},
};

#[test]
fn card_button_auto_badges_and_right_click_quick_bind_work_end_to_end() {
    static APPROVED: AtomicUsize = AtomicUsize::new(0);
    APPROVED.store(0, Ordering::SeqCst);

    #[component]
    fn CardBindHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            let active_sig = signal(false);
            let active = move || active_sig.get();
            let do_approve = Rc::new(move || {
                APPROVED.fetch_add(1, Ordering::SeqCst);
                true
            });
            let card_id = kb.register_card(
                CardPriority::Request,
                CardHandlers { primary: Some(do_approve.clone()), ..CardHandlers::default() },
            );
            effect(move || active_sig.set(kb.is_active_card(card_id)));

            // Auto mode starts quiet (no inline badge before controller/custom/shortcut).
            assert!(!kb.show_card_badges());

            let allow = bindable(
                ActionId::CardPrimary,
                action_button(Variant::Primary, ButtonSize::Sm, "Allow", ActionId::CardPrimary, active)
                    .test_id("allow-btn")
                    .on_press(move || {
                        let _ = do_approve();
                    }),
            );

            let trigger_pad = nsh_base::button()
                .test_id("sim-pad-north")
                .on_press(move || {
                    kb.handle_gamepad_chord(PadChord::single(PadButton::North), false);
                })
                .child(text("SimPadY"));

            let fire_custom_key = nsh_base::button()
                .test_id("sim-f8")
                .on_press(move || {
                    kb.dispatch_keystroke("f8");
                })
                .child(text("SimF8"));

            let bind_f8 = nsh_base::button()
                .test_id("bind-f8")
                .on_press(move || {
                    kb.add_binding(ActionId::CardPrimary, Binding::key("f8"), false);
                })
                .child(text("BindF8"));

            view()
                .relative()
                .flex_1()
                .p_4()
                .gap_2()
                .child(allow)
                .child(bind_f8)
                .child(fire_custom_key)
                .child(quick_bind_overlay(kb))
                .child(view().absolute().bottom_2().right_2().child(trigger_pad))
        })
    }

    let mut config = EngineConfig::new(Root::of::<CardBindHarness>());
    config.environment.os = Os::Windows;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:allow-btn").unwrap();

    // Right-click the card button -> "Bind key…" opens the quick-bind modal.
    app.right_click("id:allow-btn").unwrap();
    app.wait_for("text:/^Bind key/").unwrap();
    app.press("text:/^Bind key/").unwrap();
    app.wait_for("id:quick-bind-dialog").unwrap();
    app.wait_for("id:key-recorder").unwrap();

    // Simulate pressing controller North (Y) while recorder is open -> conflicts with CardSecondary
    // in the same Card scope and shows the inline conflict resolver ("Keep both" / "Replace").
    app.press("id:sim-pad-north").unwrap();
    app.wait_for("text:/already bound to Secondary card action/").unwrap();
    app.press("text:/^Replace$/").unwrap();
    // Modal closes and Auto badge mode now reveals the controller badge on Allow!
    app.wait_for("text:/^Y$/").unwrap();

    // Now bind a custom keyboard key (F8) and verify firing F8 triggers Allow!
    app.press("id:bind-f8").unwrap();
    app.press("id:sim-f8").unwrap();
    app.wait_for("text:/^F8$/").unwrap();
    assert_eq!(APPROVED.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_and_gamepad_presets_enable_couch_mode_and_expected_bindings() {
    let mut cfg = KeybindingsConfig::default();
    assert!(!cfg.couch_mode);
    assert_eq!(cfg.badge_mode, BadgeMode::Auto);

    cfg.apply_preset(Preset::TvRemote);
    assert!(cfg.couch_mode, "TV Remote preset enables couch mode");
    let primary = cfg.bindings_for(ActionId::CardPrimary, Os::Windows);
    assert!(primary.contains(&Binding::key("enter")));
    let next_waiting = cfg.bindings_for(ActionId::SessionNextWaiting, Os::Windows);
    assert!(next_waiting.contains(&Binding::key("pagedown")));

    cfg.apply_preset(Preset::Gamepad);
    assert!(cfg.couch_mode, "Gamepad preset enables couch mode");
    let pad_primary = cfg.bindings_for(ActionId::CardPrimary, Os::MacOs);
    assert_eq!(pad_primary[0], Binding::pad(PadButton::South));
    assert_eq!(pad_primary[0].display(Os::MacOs, GlyphStyle::PlayStation), "\u{2715}");
    assert_eq!(pad_primary[0].display(Os::Windows, GlyphStyle::Xbox), "A");
}

#[test]
fn settings_shortcuts_screen_switches_presets_and_records_custom_bindings() {
    #[component]
    fn SettingsShortcutsHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);
            let sim_pad = nsh_base::button()
                .test_id("sim-pad-west")
                .on_press(move || {
                    kb.handle_gamepad_chord(PadChord::single(PadButton::West), false);
                })
                .child(text("SimPadWest"));
            view().flex_1().child(sim_pad).child(scroll().flex_1().child(view().p_4().child(shortcuts_view(kb))))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SettingsShortcutsHarness>());
    config.environment.os = Os::Windows;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:settings-shortcuts").unwrap();
    app.wait_for("text:Primary card action").unwrap();

    // Switch to TV Remote preset.
    app.press("text:TV Remote").unwrap();
    app.wait_for("text:Enter").unwrap();

    // Open inline recorder for Primary card action, bind controller West (X), and verify Custom badge appears.
    app.press("id:bind-card.primary").unwrap();
    app.wait_for("id:key-recorder").unwrap();
    app.press("id:sim-pad-west").unwrap();
    app.wait_for("text:Custom").unwrap();

    // Reset all restores preset defaults.
    app.press("id:shortcuts-reset-all").unwrap();
    app.wait_for("text:Primary card action").unwrap();
}
