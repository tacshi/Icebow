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
        ActionId, BadgeMode, Binding, CardHandlers, CardPriority, GamepadInfo, GlyphStyle, Keybindings,
        KeybindingsConfig, PadButton, PadChord, Preset, RemoteButton, RemoteInfo, RemoteMode, RemoteTrigger,
    },
    ui::{
        BAR, Size as ButtonSize, Variant, action_button, bindable, controller_connected_banner, quick_bind_overlay,
        remote_connected_banner, remote_hud_overlay, remote_mode_hint_strip, remote_mode_pill,
    },
};

#[test]
fn card_button_auto_badges_and_right_click_quick_bind_work_end_to_end() {
    static APPROVED: AtomicUsize = AtomicUsize::new(0);
    APPROVED.store(0, Ordering::SeqCst);

    #[component]
    fn CardBindHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::Gamepad);
            cfg.badge_mode = BadgeMode::Auto;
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

            // Gamepad preset activates Auto card badges immediately.
            assert!(kb.show_card_badges());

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
    for os in [Os::MacOs, Os::Windows, Os::Linux] {
        assert!(!cfg.has_any_gamepad_bindings(os), "Default preset must not predefine gamepad bindings");
    }

    cfg.apply_preset(Preset::TvRemote);
    assert!(cfg.couch_mode, "TV Remote preset enables couch mode");
    let primary = cfg.bindings_for(ActionId::CardPrimary, Os::Windows);
    assert_eq!(primary, vec![Binding::remote(RemoteButton::Ok), Binding::key("enter"), Binding::key("space")]);
    assert!(cfg.has_any_remote_bindings(Os::Windows));
    assert!(!cfg.has_any_gamepad_bindings(Os::Windows));
    let next_waiting = cfg.bindings_for(ActionId::SessionNextWaiting, Os::Windows);
    assert_eq!(next_waiting, vec![Binding::remote(RemoteButton::VolDown), Binding::key("pagedown")]);
    let prev_session = cfg.bindings_for(ActionId::SessionPrev, Os::Windows);
    assert_eq!(prev_session, vec![Binding::remote(RemoteButton::VolUp), Binding::key("pageup")]);
    assert_eq!(cfg.bindings_for(ActionId::RemoteCycleMode, Os::MacOs), vec![Binding::remote_hold(RemoteButton::Home)]);
    assert_eq!(cfg.bindings_for(ActionId::RemoteStageMode, Os::MacOs), vec![Binding::remote_hold(RemoteButton::Tv)]);
    assert_eq!(
        cfg.bindings_for(ActionId::NavPaletteCommands, Os::MacOs),
        vec![Binding::remote_double(RemoteButton::Menu), Binding::key("mod+shift+p")]
    );
    assert_eq!(
        cfg.bindings_for(ActionId::NavPaletteSessions, Os::MacOs),
        vec![Binding::remote(RemoteButton::Menu), Binding::key("mod+k")]
    );
    // Mic button on Xiaomi remotes emits HID F5 — StageToggleTerminal must not bind F5.
    assert_eq!(cfg.bindings_for(ActionId::StageToggleTerminal, Os::MacOs), vec![Binding::remote(RemoteButton::Tv)]);
    assert_eq!(cfg.bindings_for(ActionId::StageToggleFull, Os::MacOs), vec![Binding::remote_double(RemoteButton::Tv)]);
    assert_eq!(
        cfg.bindings_for(ActionId::ComposerAcceptPrediction, Os::MacOs),
        vec![Binding::remote(RemoteButton::Right), Binding::key("right")]
    );
    assert_eq!(
        cfg.bindings_for(ActionId::ComposerSendPrediction, Os::MacOs),
        vec![Binding::remote_double(RemoteButton::Right)]
    );
    assert_eq!(cfg.bindings_for(ActionId::ComposerSend, Os::MacOs), vec![Binding::remote(RemoteButton::Ok)]);
    assert_eq!(cfg.bindings_for(ActionId::ComposerTalk, Os::MacOs), vec![Binding::remote(RemoteButton::Mic)]);
    // Non-remote actions still keep modified desktop shortcuts, without bare single-letter clutter.
    assert_eq!(
        cfg.bindings_for(ActionId::SessionNew, Os::Windows),
        vec![Binding::remote_double(RemoteButton::Home), Binding::key("mod+n")]
    );
    assert_eq!(cfg.bindings_for(ActionId::ComposerFocus, Os::Windows), vec![Binding::key("mod+l")]);

    cfg.apply_preset(Preset::Gamepad);
    assert!(cfg.couch_mode, "Gamepad preset enables couch mode");
    assert!(cfg.has_any_gamepad_bindings(Os::MacOs));
    let pad_primary = cfg.bindings_for(ActionId::CardPrimary, Os::MacOs);
    assert_eq!(pad_primary[0], Binding::pad(PadButton::South));
    assert_eq!(pad_primary[0].display(Os::MacOs, GlyphStyle::PlayStation), "\u{2715}");
    assert_eq!(pad_primary[0].display(Os::Windows, GlyphStyle::Xbox), "A");
}

#[test]
fn settings_shortcuts_hides_controller_controls_until_relevant_and_prompts_on_connect() {
    #[component]
    fn ProgressiveControllerHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);
            let sim_connect = nsh_base::button()
                .test_id("sim-pad-connect")
                .on_press(move || {
                    kb.simulate_pad_connection(Some(GamepadInfo {
                        name: "DualSense Wireless Controller".into(),
                        style: GlyphStyle::PlayStation,
                    }));
                })
                .child(text("ConnectPad"));
            let sim_disconnect = nsh_base::button()
                .test_id("sim-pad-disconnect")
                .on_press(move || {
                    kb.simulate_pad_connection(None);
                })
                .child(text("DisconnectPad"));
            view()
                .relative()
                .flex_1()
                .child(view().flex_row().gap_2().child(sim_connect).child(sim_disconnect))
                .child(scroll().flex_1().child(view().p_4().child(shortcuts_view(kb))))
                .child(controller_connected_banner(kb))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ProgressiveControllerHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:settings-shortcuts").unwrap();

    // Default preset with no controller hides all controller chrome.
    assert_eq!(app.screen().count("id:shortcuts-controller-status").unwrap(), 0);
    assert_eq!(app.screen().count("id:shortcuts-controller-glyphs").unwrap(), 0);
    assert_eq!(app.screen().count("id:pad-connected-banner").unwrap(), 0);

    // TV Remote preset with no controller also hides all controller chrome.
    app.press("text:TV Remote").unwrap();
    app.wait_for("text:Space").unwrap();
    assert_eq!(app.screen().count("id:shortcuts-controller-status").unwrap(), 0);
    assert_eq!(app.screen().count("id:shortcuts-controller-glyphs").unwrap(), 0);

    // Plugging in a controller while on TV Remote reveals the non-blocking prompt and status row
    // with one-click "Use Gamepad", while keeping glyphs hidden until gamepad bindings are active.
    app.press("id:sim-pad-connect").unwrap();
    app.wait_for("id:pad-connected-banner").unwrap();
    app.wait_for("id:shortcuts-controller-status").unwrap();
    app.wait_for("id:shortcuts-use-gamepad").unwrap();
    assert_eq!(app.screen().count("id:shortcuts-controller-glyphs").unwrap(), 0);

    // Accepting the prompt switches to Gamepad preset, dismisses the banner, and reveals glyphs.
    app.press("id:pad-prompt-accept").unwrap();
    app.wait_for("id:shortcuts-controller-glyphs").unwrap();
    assert_eq!(app.screen().count("id:pad-connected-banner").unwrap(), 0);
    assert_eq!(app.screen().count("id:shortcuts-use-gamepad").unwrap(), 0);

    // Disconnecting while on Gamepad keeps controller status + glyphs visible for the Gamepad preset.
    app.press("id:sim-pad-disconnect").unwrap();
    app.wait_for("text:/No game controller detected/").unwrap();
    assert_eq!(app.screen().count("id:shortcuts-controller-glyphs").unwrap(), 1);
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

#[test]
fn settings_shortcuts_prompts_on_native_tv_remote_and_records_remote_buttons() {
    #[component]
    fn RemoteShortcutsHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);
            let sim_connect = nsh_base::button()
                .test_id("sim-remote-connect")
                .on_press(move || {
                    kb.simulate_remote_connection(Some(RemoteInfo {
                        name: "Xiaomi Remote".into(),
                        vendor_id: 0x2717,
                        product_id: 0x32B8,
                        has_mic: true,
                    }));
                })
                .child(text("ConnectRemote"));
            let sim_hold_tv = nsh_base::button()
                .test_id("sim-remote-hold-tv")
                .on_press(move || {
                    kb.handle_remote_trigger(RemoteTrigger::hold(RemoteButton::Tv), false);
                })
                .child(text("HoldTV"));
            view()
                .relative()
                .flex_1()
                .child(view().flex_row().gap_2().child(sim_connect).child(sim_hold_tv))
                .child(scroll().flex_1().child(view().p_4().child(shortcuts_view(kb))))
                .child(remote_connected_banner(kb))
        })
    }

    let mut config = EngineConfig::new(Root::of::<RemoteShortcutsHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:settings-shortcuts").unwrap();

    // Default preset with no remote hides all remote controls and banners.
    assert_eq!(app.screen().count("id:shortcuts-remote-status").unwrap(), 0);
    assert_eq!(app.screen().count("id:shortcuts-remote-options").unwrap(), 0);
    assert_eq!(app.screen().count("id:remote-connected-banner").unwrap(), 0);

    // Connecting Xiaomi BLE remote reveals the floating banner + remote status/options in Settings.
    app.press("id:sim-remote-connect").unwrap();
    app.wait_for("id:remote-connected-banner").unwrap();
    app.wait_for("text:/Mic ready/").unwrap();
    app.wait_for("id:shortcuts-remote-status").unwrap();
    app.wait_for("id:shortcuts-remote-options").unwrap();
    app.wait_for("id:shortcuts-use-remote").unwrap();

    // Accepting switches to TV Remote preset and dismisses the prompt banner.
    app.press("id:remote-prompt-accept").unwrap();
    app.wait_for("text:OK").unwrap();
    assert_eq!(app.screen().count("id:remote-connected-banner").unwrap(), 0);
    assert_eq!(app.screen().count("id:shortcuts-use-remote").unwrap(), 0);

    // Recording a remote long-press binds it to Primary card action cleanly.
    app.press("id:bind-card.primary").unwrap();
    app.wait_for("id:key-recorder").unwrap();
    app.press("id:sim-remote-hold-tv").unwrap();
    app.wait_for("text:Hold TV").unwrap();
    app.wait_for("text:Custom").unwrap();
}

#[test]
fn remote_mode_indicator_and_hud_reflect_active_mode_changes() {
    #[component]
    fn ModeVisualHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig::default();
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);
            kb.register_action(ActionId::RemoteCycleMode, move || {
                kb.toggle_remote_navigate();
                true
            });
            kb.register_action(ActionId::RemoteStageMode, move || {
                kb.toggle_remote_stage();
                true
            });
            kb.register_action(ActionId::NavRemoteHud, move || {
                kb.toggle_remote_hud();
                true
            });
            let hold_home = nsh_base::button()
                .test_id("sim-hold-home")
                .on_press(move || {
                    kb.handle_remote_trigger(RemoteTrigger::hold(RemoteButton::Home), false);
                })
                .child(text("HoldHome"));
            let hold_tv = nsh_base::button()
                .test_id("sim-hold-tv")
                .on_press(move || {
                    kb.handle_remote_trigger(RemoteTrigger::hold(RemoteButton::Tv), false);
                })
                .child(text("HoldTv"));
            let hold_menu = nsh_base::button()
                .test_id("sim-hold-menu")
                .on_press(move || {
                    kb.handle_remote_trigger(RemoteTrigger::hold(RemoteButton::Menu), false);
                })
                .child(text("HoldMenu"));
            let bar = view()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(BAR))
                .px_3()
                .child(view().flex_row().gap_2().child(hold_home).child(hold_tv).child(hold_menu))
                .child(remote_mode_pill(
                    kb,
                    || false,
                    || true,
                    move || {
                        kb.cycle_remote_mode(true);
                    },
                ));
            let strip = remote_mode_hint_strip(kb, || false);
            let workspace = view().flex_1().test_id("mock-stage").child(text("Stage header"));
            view().relative().flex_1().child(bar).child(strip).child(workspace).child(remote_hud_overlay(kb))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ModeVisualHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();

    // TV Remote preset shows the compact single-row mode pill inside the 44px top bar right away,
    // with no docked hint strip in normal Session mode.
    app.wait_for("id:remote-mode-indicator").unwrap();
    app.wait_for("text:Session").unwrap();
    app.wait_for("text:Hold ⌂").unwrap();
    assert!(app.screen().layout("id:remote-mode-hint-strip").unwrap().is_none());
    let pill_bounds = app.screen().layout("id:remote-mode-indicator").unwrap().unwrap().bounds;
    let stage_bounds = app.screen().layout("id:mock-stage").unwrap().unwrap().bounds;
    assert!(
        pill_bounds.origin.y.0 + pill_bounds.size.height.0 <= BAR + 0.5,
        "remote pill fits inside 44px top bar: {pill_bounds:?}"
    );
    assert!(
        (stage_bounds.origin.y.0 - BAR).abs() <= 0.5,
        "workspace starts right below top bar in Session mode: {stage_bounds:?}"
    );

    // Hold Home switches directly to Navigate mode and docks the hint strip strictly above workspace.
    app.press("id:sim-hold-home").unwrap();
    app.wait_for("id:remote-mode-hint-strip").unwrap();
    app.wait_for("text:Navigate · Sidebar").unwrap();
    app.wait_for("text:/OK Open/").unwrap();
    let strip_bounds = app.screen().layout("id:remote-mode-hint-strip").unwrap().unwrap().bounds;
    let stage_after = app.screen().layout("id:mock-stage").unwrap().unwrap().bounds;
    assert!(
        strip_bounds.origin.y.0 + strip_bounds.size.height.0 <= stage_after.origin.y.0 + 0.5,
        "docked hint strip never overlaps Stage/workspace: strip={strip_bounds:?}, stage={stage_after:?}"
    );

    // Hold Menu opens the mode-aware Remote HUD showing "Navigate mode"; the docked strip stays
    // in place behind the modal scrim so the workspace underneath never jumps vertically.
    app.press("id:sim-hold-menu").unwrap();
    app.wait_for("id:remote-hud-overlay").unwrap();
    app.wait_for("text:Navigate mode").unwrap();
    let stage_under_hud = app.screen().layout("id:mock-stage").unwrap().unwrap().bounds;
    assert!(
        (stage_under_hud.origin.y.0 - stage_after.origin.y.0).abs() <= 0.5,
        "opening modal overlay must not shift workspace beneath strip: before={stage_after:?}, under_hud={stage_under_hud:?}"
    );

    // Close the HUD overlay via its close button, then Hold TV jumps straight into Stage mode.
    app.press("label:Close").unwrap();
    app.press("id:sim-hold-tv").unwrap();
    app.wait_for("id:remote-mode-hint-strip").unwrap();
    app.wait_for("text:/Scroll/").unwrap();
    assert_eq!(RemoteMode::Stage.label(), "Stage");

    // Returning to normal Session mode collapses the docked strip slot back to zero height.
    app.press("id:sim-hold-tv").unwrap();
    app.wait_for("text:Hold ⌂").unwrap();
    let stage_collapsed = app.screen().layout("id:mock-stage").unwrap().unwrap().bounds;
    assert!(
        (stage_collapsed.origin.y.0 - BAR).abs() <= 0.5,
        "workspace returns right below top bar in Session mode: {stage_collapsed:?}"
    );
}

#[test]
fn top_bar_palette_button_is_excluded_from_remote_navigate_focus() {
    #[component]
    fn TopBarFocusHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);
            let palette_open = signal(None);
            let has_session_focus = move || kb.has_remote_focus_in_zone(crate::keybindings::RemoteNavZone::Session);
            view()
                .flex_row()
                .child(crate::screens::palette::button(palette_open))
                .child(text(move || format!("session_focus:{}", has_session_focus())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TopBarFocusHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:open-palette").unwrap();
    app.wait_for("text:session_focus:false").unwrap();
}

#[test]
fn tv_remote_tap_right_accepts_prediction_and_tap_ok_sends_with_card_priority() {
    static NEXT_PAGE_HITS: AtomicUsize = AtomicUsize::new(0);
    static SENT_HITS: AtomicUsize = AtomicUsize::new(0);
    NEXT_PAGE_HITS.store(0, Ordering::SeqCst);
    SENT_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn PredictionRemoteHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            let has_card = signal(true);
            let draft = signal(String::new());
            let sent = signal(String::new());
            let prediction = signal(Some(SharedString::from("Yes, fix it and add a test.")));

            kb.register_action(ActionId::ComposerAcceptPrediction, move || {
                if !draft.with_untracked(|t| t.is_empty()) {
                    return false;
                }
                let Some(next) = prediction.get_untracked() else {
                    return false;
                };
                draft.set(next.to_string());
                true
            });
            kb.register_action(ActionId::ComposerSend, move || {
                let text = draft.get_untracked().trim().to_owned();
                if text.is_empty() {
                    return false;
                }
                draft.set(String::new());
                prediction.set(None);
                sent.set(text);
                SENT_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });

            let card = when(
                move || has_card.get(),
                move || {
                    kb.register_card(
                        CardPriority::Request,
                        CardHandlers {
                            next_page: Some(Rc::new(|| {
                                NEXT_PAGE_HITS.fetch_add(1, Ordering::SeqCst);
                                true
                            })),
                            ..CardHandlers::default()
                        },
                    );
                    view().child(text("ActiveCard"))
                },
            );

            view()
                .gap_2()
                .child(card)
                .child(
                    nsh_base::button()
                        .test_id("tap-right")
                        .on_press(move || {
                            kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Right), false);
                        })
                        .child(text("TapRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("tap-ok")
                        .on_press(move || {
                            kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Ok), false);
                        })
                        .child(text("TapOk")),
                )
                .child(
                    nsh_base::button()
                        .test_id("dismiss-card")
                        .on_press(move || has_card.set(false))
                        .child(text("DismissCard")),
                )
                .child(text(move || format!("draft:{}", draft.get())))
                .child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<PredictionRemoteHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:ActiveCard").unwrap();

    // While a multi-page card is active, Tap Right flips the card page instead of accepting the prediction.
    app.press("id:tap-right").unwrap();
    assert_eq!(NEXT_PAGE_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:draft:").unwrap();

    // Once no card handles next_page, Tap Right fills the draft with the predicted prompt and Tap OK sends it.
    app.press("id:dismiss-card").unwrap();
    app.press("id:tap-right").unwrap();
    app.wait_for("text:draft:Yes, fix it and add a test.").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 0);

    app.press("id:tap-ok").unwrap();
    app.wait_for("text:sent:Yes, fix it and add a test.").unwrap();
    app.wait_for("text:draft:").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_double_tap_right_sends_prediction_and_steps_twice_in_nav_surface() {
    static NAV_RIGHT_STEPS: AtomicUsize = AtomicUsize::new(0);
    NAV_RIGHT_STEPS.store(0, Ordering::SeqCst);

    #[component]
    fn DoubleRightHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            let nav_active = signal(true);
            let sent = signal(String::new());
            let prediction = signal(Some(SharedString::from("Run tests and merge PR #399.")));

            kb.register_remote_nav(
                crate::keybindings::RemoteNavPriority::Pane,
                move || nav_active.get(),
                crate::keybindings::RemoteNavHandlers {
                    right: Some(Rc::new(|| {
                        NAV_RIGHT_STEPS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..crate::keybindings::RemoteNavHandlers::default()
                },
            );

            kb.register_action(ActionId::ComposerSendPrediction, move || {
                let Some(next) = prediction.get_untracked() else {
                    return false;
                };
                prediction.set(None);
                sent.set(next.to_string());
                true
            });

            view()
                .gap_2()
                .child(
                    nsh_base::button()
                        .test_id("double-right")
                        .on_press(move || {
                            kb.handle_remote_trigger(RemoteTrigger::double_tap(RemoteButton::Right), false);
                        })
                        .child(text("DoubleRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("close-nav")
                        .on_press(move || nav_active.set(false))
                        .child(text("CloseNav")),
                )
                .child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<DoubleRightHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:double-right").unwrap();

    // While a nav surface (like Glance) is active, rapid double-tap Right moves 2 steps right without sending.
    app.press("id:double-right").unwrap();
    assert_eq!(NAV_RIGHT_STEPS.load(Ordering::SeqCst), 2);
    app.wait_for("text:sent:").unwrap();

    // Back in Session mode, double-tap Right accepts & immediately sends the prediction.
    app.press("id:close-nav").unwrap();
    app.press("id:double-right").unwrap();
    app.wait_for("text:sent:Run tests and merge PR #399.").unwrap();
}

#[test]
fn tv_remote_multi_zone_navigate_focuses_pr_chip_and_flows_into_stage_merge_confirm() {
    use crate::keybindings::RemoteNavZone;

    static MERGED_HITS: AtomicUsize = AtomicUsize::new(0);
    static TOOLBAR_HITS: AtomicUsize = AtomicUsize::new(0);
    MERGED_HITS.store(0, Ordering::SeqCst);
    TOOLBAR_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn MultiZoneHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            let stage_open = signal(false);
            let merging = signal(false);
            let active_tab = signal("conversation");

            // Sidebar surface handler: Right steps into Session zone.
            kb.register_remote_nav(
                crate::keybindings::RemoteNavPriority::Surface,
                move || kb.remote_mode() == RemoteMode::Navigate && kb.remote_nav_zone() == RemoteNavZone::Sidebar,
                crate::keybindings::RemoteNavHandlers {
                    right: Some(Rc::new(move || kb.step_remote_zone(1))),
                    ..crate::keybindings::RemoteNavHandlers::default()
                },
            );

            // Session zone Row 0: Toolbar button.
            let toolbar_focus = kb.register_remote_focus(RemoteNavZone::Session, 0, 100, false, move || {
                TOOLBAR_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            // Session zone Row 1: Preferred PR chip -> opens PR in Stage and jumps focus to Stage.
            let pr_focus = kb.register_remote_focus(RemoteNavZone::Session, 1, 400, true, move || {
                stage_open.set(true);
                kb.focus_remote_zone(RemoteNavZone::Stage);
                true
            });

            // Right Stage (mounted dynamically after PR chip activation).
            let stage_panel = when(
                move || stage_open.get(),
                move || {
                    let tab_conv = kb.register_remote_focus(RemoteNavZone::Stage, 1, 0, false, move || {
                        active_tab.set("conversation");
                        true
                    });
                    let tab_checks = kb.register_remote_focus(RemoteNavZone::Stage, 1, 1, false, move || {
                        active_tab.set("checks");
                        true
                    });
                    let resting = when(
                        move || !merging.get(),
                        move || {
                            let merge_focus = kb.register_remote_focus(RemoteNavZone::Stage, 2, 0, true, move || {
                                merging.set(true);
                                true
                            });
                            let review_focus = kb.register_remote_focus(RemoteNavZone::Stage, 2, 1, false, || true);
                            view()
                                .child(text(move || format!("merge_focused:{}", merge_focus.is_focused())))
                                .child(text(move || format!("review_focused:{}", review_focus.is_focused())))
                        },
                    );
                    let confirm = when(
                        move || merging.get(),
                        move || {
                            kb.register_card(
                                CardPriority::PlanSurface,
                                CardHandlers {
                                    reject: Some(Rc::new(move || {
                                        merging.set(false);
                                        true
                                    })),
                                    ..CardHandlers::default()
                                },
                            );
                            let confirm_focus = kb.register_remote_focus(RemoteNavZone::Stage, 2, 0, true, move || {
                                MERGED_HITS.fetch_add(1, Ordering::SeqCst);
                                true
                            });
                            let cancel_focus = kb.register_remote_focus(RemoteNavZone::Stage, 2, 1, false, move || {
                                merging.set(false);
                                true
                            });
                            view()
                                .child(text(move || format!("confirm_focused:{}", confirm_focus.is_focused())))
                                .child(text(move || format!("cancel_focused:{}", cancel_focus.is_focused())))
                        },
                    );
                    view()
                        .child(text(move || format!("tab_conv:{}", tab_conv.is_focused())))
                        .child(text(move || format!("tab_checks:{}", tab_checks.is_focused())))
                        .child(resting)
                        .child(confirm)
                },
            );

            let send_trig = |id: &'static str, trig: RemoteTrigger| {
                nsh_base::button()
                    .test_id(id)
                    .on_press(move || {
                        kb.handle_remote_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view()
                .gap_1()
                .child(
                    nsh_base::button()
                        .test_id("enter-nav")
                        .on_press(move || kb.set_remote_mode(RemoteMode::Navigate))
                        .child(text("EnterNav")),
                )
                .child(send_trig("r-right", RemoteTrigger::tap(RemoteButton::Right)))
                .child(send_trig("r-left", RemoteTrigger::tap(RemoteButton::Left)))
                .child(send_trig("r-up", RemoteTrigger::tap(RemoteButton::Up)))
                .child(send_trig("r-down", RemoteTrigger::tap(RemoteButton::Down)))
                .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok)))
                .child(send_trig("r-back", RemoteTrigger::tap(RemoteButton::Back)))
                .child(text(move || format!("zone:{}", kb.remote_nav_zone().label())))
                .child(text(move || format!("mode:{}", kb.remote_mode().label())))
                .child(text(move || format!("tab:{}", active_tab.get())))
                .child(text(move || format!("toolbar_focused:{}", toolbar_focus.is_focused())))
                .child(text(move || format!("pr_focused:{}", pr_focus.is_focused())))
                .child(stage_panel)
        })
    }

    let mut config = EngineConfig::new(Root::of::<MultiZoneHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(700.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();

    // Enter Navigate mode -> starts in Sidebar; Right moves to Pane and focuses preferred PR chip.
    app.wait_for("id:enter-nav").unwrap();
    app.press("id:enter-nav").unwrap();
    app.wait_for("text:zone:Sidebar").unwrap();
    app.press("id:r-right").unwrap();
    app.wait_for("text:zone:Pane").unwrap();
    app.wait_for("text:pr_focused:true").unwrap();

    // Up moves from bottom PR tray to top toolbar; OK triggers toolbar; Down returns to PR chip.
    app.press("id:r-up").unwrap();
    app.wait_for("text:toolbar_focused:true").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(TOOLBAR_HITS.load(Ordering::SeqCst), 1);
    app.press("id:r-down").unwrap();
    app.wait_for("text:pr_focused:true").unwrap();

    // OK on PR chip opens Right Stage and auto-focuses Merge PR.
    app.press("id:r-ok").unwrap();
    app.wait_for("text:zone:Stage").unwrap();
    app.wait_for("text:merge_focused:true").unwrap();

    // Up moves to PR tabs, Right picks Checks, OK switches tab, Down returns to Merge PR.
    app.press("id:r-up").unwrap();
    app.wait_for("text:tab_conv:true").unwrap();
    app.press("id:r-right").unwrap();
    app.wait_for("text:tab_checks:true").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:tab:checks").unwrap();
    app.press("id:r-down").unwrap();
    app.wait_for("text:review_focused:true").unwrap();
    app.press("id:r-left").unwrap();
    app.wait_for("text:merge_focused:true").unwrap();

    // OK on Merge PR transitions to Confirm merge and auto-focuses Confirm merge!
    app.press("id:r-ok").unwrap();
    app.wait_for("text:confirm_focused:true").unwrap();

    // Back cancels Confirm merge cleanly and restores focus onto Merge PR.
    app.press("id:r-back").unwrap();
    app.wait_for("text:merge_focused:true").unwrap();
    assert_eq!(MERGED_HITS.load(Ordering::SeqCst), 0);

    // OK -> Merge PR -> OK -> Confirm merge fires the merge!
    app.press("id:r-ok").unwrap();
    app.wait_for("text:confirm_focused:true").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(MERGED_HITS.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_accepted_prediction_and_focused_line_send_instead_of_opening_plugin_canvas() {
    use crate::keybindings::{RemoteNavHandlers, RemoteNavPriority};

    static CANVAS_OPENED: AtomicUsize = AtomicUsize::new(0);
    static CARD_REJECTED: AtomicUsize = AtomicUsize::new(0);
    static SENT_HITS: AtomicUsize = AtomicUsize::new(0);
    CANVAS_OPENED.store(0, Ordering::SeqCst);
    CARD_REJECTED.store(0, Ordering::SeqCst);
    SENT_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn ComposerOverPluginCardHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            let draft = signal(String::new());
            let sent = signal(String::new());
            let prediction = signal(Some(SharedString::from("Go ahead with Option 2 and the bundled plugin.")));
            let remote_draft_ready = signal(false);
            let line_focused = signal(false);

            let card_id = kb.register_card(
                CardPriority::Plugin,
                CardHandlers {
                    primary: Some(Rc::new(|| {
                        CANVAS_OPENED.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    reject: Some(Rc::new(|| {
                        CARD_REJECTED.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..CardHandlers::default()
                },
            );

            let send_current_draft = move || -> bool {
                let text = draft.get_untracked().trim().to_owned();
                if text.is_empty() {
                    return false;
                }
                remote_draft_ready.set(false);
                draft.set(String::new());
                sent.set(text);
                SENT_HITS.fetch_add(1, Ordering::SeqCst);
                true
            };

            let dismiss_remote_composer = move || -> bool {
                if remote_draft_ready.get_untracked() {
                    remote_draft_ready.set(false);
                    draft.set(String::new());
                    return true;
                }
                false
            };

            effect(move || {
                kb.set_composer_confirm_active(kb.remote_mode() == RemoteMode::Session && remote_draft_ready.get());
            });

            kb.register_remote_nav(
                RemoteNavPriority::Composer,
                move || kb.remote_mode() == RemoteMode::Session && (remote_draft_ready.get() || line_focused.get()),
                RemoteNavHandlers {
                    ok: Some(Rc::new(send_current_draft)),
                    back: Some(Rc::new(dismiss_remote_composer)),
                    ..RemoteNavHandlers::default()
                },
            );

            kb.register_action(ActionId::ComposerAcceptPrediction, move || {
                if !draft.with_untracked(|t| t.is_empty()) {
                    return false;
                }
                let Some(next) = prediction.get_untracked() else {
                    return false;
                };
                draft.set(next.to_string());
                remote_draft_ready.set(true);
                true
            });
            kb.register_action(ActionId::ComposerSend, send_current_draft);
            kb.register_action(ActionId::NavDismiss, dismiss_remote_composer);

            view()
                .gap_1()
                .child(
                    nsh_base::button()
                        .test_id("tap-right")
                        .on_press(move || {
                            kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Right), false);
                        })
                        .child(text("TapRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("tap-ok")
                        .on_press(move || {
                            kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Ok), false);
                        })
                        .child(text("TapOk")),
                )
                .child(
                    nsh_base::button()
                        .test_id("tap-back")
                        .on_press(move || {
                            kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Back), false);
                        })
                        .child(text("TapBack")),
                )
                .child(
                    nsh_base::button()
                        .test_id("key-enter")
                        .on_press(move || {
                            kb.dispatch_keystroke("enter");
                        })
                        .child(text("KeyEnter")),
                )
                .child(
                    nsh_base::button()
                        .test_id("focus-with-text")
                        .on_press(move || {
                            draft.set("Manual focused reply".to_owned());
                            line_focused.set(true);
                        })
                        .child(text("FocusWithText")),
                )
                .child(
                    nsh_base::button()
                        .test_id("focus-empty")
                        .on_press(move || {
                            draft.set(String::new());
                            line_focused.set(true);
                        })
                        .child(text("FocusEmpty")),
                )
                .child(text(move || format!("card_active:{}", kb.is_active_card(card_id))))
                .child(text(move || format!("draft:{}", draft.get())))
                .child(text(move || format!("sent:{}", sent.get())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ComposerOverPluginCardHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:card_active:true").unwrap();

    // 1. Tap Right accepts prediction while a Plugin (Canvas) card is mounted; card badge hides.
    app.press("id:tap-right").unwrap();
    app.wait_for("text:draft:Go ahead with Option 2 and the bundled plugin.").unwrap();
    app.wait_for("text:card_active:false").unwrap();

    // 2. First Tap OK sends the accepted draft instead of opening the plugin Canvas!
    app.press("id:tap-ok").unwrap();
    app.wait_for("text:sent:Go ahead with Option 2 and the bundled plugin.").unwrap();
    app.wait_for("text:draft:").unwrap();
    app.wait_for("text:card_active:true").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 1);
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 0);

    // 3. Tap Right then Tap Back discards the draft instead of rejecting the card.
    app.press("id:tap-right").unwrap();
    app.wait_for("text:card_active:false").unwrap();
    app.press("id:tap-back").unwrap();
    app.wait_for("text:draft:").unwrap();
    app.wait_for("text:card_active:true").unwrap();
    assert_eq!(CARD_REJECTED.load(Ordering::SeqCst), 0);

    // 4. Tap Right then keyboard Enter sends the draft instead of opening the Canvas.
    app.press("id:tap-right").unwrap();
    app.press("id:key-enter").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 2);
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 0);

    // 5. Even without remote_draft_ready, a focused Line with text sends on remote OK.
    app.press("id:focus-with-text").unwrap();
    app.press("id:tap-ok").unwrap();
    app.wait_for("text:sent:Manual focused reply").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 3);
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 0);

    // 6. Focused empty Line lets remote OK fall through to the Plugin card.
    app.press("id:focus-empty").unwrap();
    app.press("id:tap-ok").unwrap();
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_gated_focus_skips_hidden_stage_and_hides_card_ok_badges_in_navigate() {
    use crate::keybindings::RemoteNavZone;

    #[component]
    fn GatedNavigateHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            let stage_visible = signal(false);
            let card_id = kb.register_card(
                CardPriority::Notice,
                CardHandlers { primary: Some(Rc::new(|| true)), ..CardHandlers::default() },
            );
            let card_active = move || kb.is_active_card(card_id);

            // Hidden keep_alive Stage control stays mounted, gated via register_remote_focus_when.
            let stage_focus = kb.register_remote_focus_when(
                RemoteNavZone::Stage,
                0,
                800,
                false,
                move || stage_visible.get(),
                || true,
            );
            let pane_focus = kb.register_remote_focus(RemoteNavZone::Session, 1, 400, true, || true);

            let card_btn = action_button(Variant::Default, ButtonSize::Sm, "Open", ActionId::CardPrimary, card_active)
                .test_id("card-open");
            let pr_chip = crate::ui::pull_request_chip(
                || crate::ui::PullRequestChipStatus::Clear,
                || SharedString::from("PR #411"),
            )
            .style_when(move || pane_focus.is_focused(), crate::ui::remote_focus_surface)
            .test_id("pr-chip");

            view()
                .gap_1()
                .child(remote_mode_hint_strip(kb, || false))
                .child(card_btn)
                .child(pr_chip)
                .child(
                    nsh_base::button()
                        .test_id("enter-nav")
                        .on_press(move || kb.set_remote_mode(RemoteMode::Navigate))
                        .child(text("EnterNav")),
                )
                .child(
                    nsh_base::button()
                        .test_id("exit-nav")
                        .on_press(move || kb.set_remote_mode(RemoteMode::Session))
                        .child(text("ExitNav")),
                )
                .child(
                    nsh_base::button()
                        .test_id("step-right")
                        .on_press(move || {
                            let _ = kb.step_remote_zone(1);
                        })
                        .child(text("StepRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-stage")
                        .on_press(move || stage_visible.set(!stage_visible.get_untracked()))
                        .child(text("ToggleStage")),
                )
                .child(text(move || format!("zone:{}", kb.remote_nav_zone().label())))
                .child(text(move || format!("has_stage:{}", kb.has_remote_focus_in_zone(RemoteNavZone::Stage))))
                .child(text(move || format!("pane_focused:{}", pane_focus.is_focused())))
                .child(text(move || format!("stage_focused:{}", stage_focus.is_focused())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<GatedNavigateHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(700.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();

    // In Session mode, the feed card button displays its remote OK badge and Stage is not registered.
    app.wait_for("text:has_stage:false").unwrap();
    app.wait_for("text:/^OK$/").unwrap();

    // Entering Navigate mode hides the misleading remote OK badge on the feed card and renders a
    // transparent hint strip.
    app.press("id:enter-nav").unwrap();
    app.wait_for("text:Navigate · Sidebar").unwrap();
    app.wait_for("text:zone:Sidebar").unwrap();
    assert_eq!(
        app.screen().count("text:/^OK$/").unwrap(),
        0,
        "feed card remote OK badge should hide during Navigate mode"
    );
    let strip_style = app.screen().view_style("id:remote-mode-hint-strip").unwrap().expect("hint strip style");
    assert!(
        strip_style.background_color.is_none_or(|c| c & 0xff == 0),
        "remote hint strip should be transparent, got {:?}",
        strip_style.background_color
    );
    let unfocused_chip = app.screen().view_style("id:pr-chip").unwrap().expect("unfocused pr chip style");
    assert!(
        unfocused_chip.background_color.is_none_or(|c| c & 0xff == 0),
        "unfocused clear PR chip should start transparent"
    );

    // Stepping Right moves to Pane and focuses the PR chip with a visible surface fill;
    // stepping Right again does NOT enter hidden Stage.
    app.press("id:step-right").unwrap();
    app.wait_for("text:zone:Pane").unwrap();
    app.wait_for("text:pane_focused:true").unwrap();
    let chip_style = app.screen().view_style("id:pr-chip").unwrap().expect("pr chip style");
    assert!(
        chip_style.background_color.is_some_and(|c| c & 0xff > 0),
        "focused PR chip should have a visible surface wash, got {:?}",
        chip_style.background_color
    );

    app.press("id:step-right").unwrap();
    app.wait_for("text:zone:Pane").unwrap();
    app.wait_for("text:stage_focused:false").unwrap();

    // Once Stage becomes visible, stepping Right enters Stage and focuses its button.
    app.press("id:toggle-stage").unwrap();
    app.wait_for("text:has_stage:true").unwrap();
    app.press("id:step-right").unwrap();
    app.wait_for("text:zone:Stage").unwrap();
    app.wait_for("text:stage_focused:true").unwrap();

    // Hiding Stage again automatically unregisters its focus and steps back to Pane.
    app.press("id:toggle-stage").unwrap();
    app.wait_for("text:has_stage:false").unwrap();
    app.wait_for("text:zone:Pane").unwrap();
    app.wait_for("text:pane_focused:true").unwrap();

    // Exiting Navigate restores the feed card's remote OK badge.
    app.press("id:exit-nav").unwrap();
    app.wait_for("text:/^OK$/").unwrap();
}
