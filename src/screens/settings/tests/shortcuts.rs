//! Headless UI and end-to-end tests for customizable card button keybindings, BadgeMode::Auto,
//! right-click Quick-Bind flow, and the decoupled `tv-remote` plugin.

use std::{
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use nsh_core::{platform::Os, prelude::*};
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

use super::super::app::shortcuts_view;
use crate::{
    keybindings::{
        ActionId, BadgeMode, Binding, CardHandlers, CardPriority, Keybindings, KeybindingsConfig, NavHandlers, NavMode,
        NavPriority, NavZone, Preset,
    },
    plugins::{
        DesktopPlugins,
        tv_remote::{
            RemoteButton, RemoteInfo, RemoteTrigger, TV_REMOTE_NAMESPACE, TV_REMOTE_PRESET_KEY, TvRemoteConfig,
            TvRemotePlugin,
            ui::{remote_connected_banner, remote_hud_overlay, remote_mode_hint_strip, remote_mode_pill},
        },
    },
    ui::{BAR, Icon, Size as ButtonSize, Variant, action_button, bindable, icon_action_button, quick_bind_overlay},
};

fn enable_tv_remote(kb: Keybindings) -> (DesktopPlugins, TvRemotePlugin) {
    let plugins = DesktopPlugins::new(kb, &std::env::temp_dir());
    let remote = plugins.tv_remote();
    remote.set_active(true, TvRemoteConfig::default());
    kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
    (plugins, remote)
}

#[test]
fn card_button_auto_badges_and_right_click_quick_bind_work_end_to_end() {
    static APPROVED: AtomicUsize = AtomicUsize::new(0);
    APPROVED.store(0, Ordering::SeqCst);

    #[component]
    fn CardBindHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let cfg =
                KeybindingsConfig { arrival_guard_ms: 0, badge_mode: BadgeMode::Auto, ..KeybindingsConfig::default() };
            let kb = Keybindings::in_memory(cfg);
            let (_plugins, remote) = enable_tv_remote(kb);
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

            assert!(kb.show_card_badges());

            let allow = bindable(
                ActionId::CardPrimary,
                action_button(Variant::Primary, ButtonSize::Sm, "Allow", ActionId::CardPrimary, active)
                    .test_id("allow-btn")
                    .on_press(move || {
                        let _ = do_approve();
                    }),
            );

            let trigger_conflict = nsh_base::button()
                .test_id("sim-remote-hold-ok")
                .on_press(move || {
                    remote.handle_trigger(RemoteTrigger::hold(RemoteButton::Ok), false);
                })
                .child(text("SimHoldOk"));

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
                    let bindings = kb.bindings_for(ActionId::CardPrimary);
                    assert!(
                        bindings.contains(&Binding::plugin(RemoteTrigger::hold(RemoteButton::Ok).canonical())),
                        "replaced plugin binding must remain alongside new custom keyboard binding"
                    );
                    assert!(bindings.contains(&Binding::key("f8")));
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
                .child(view().absolute().bottom_2().right_2().child(trigger_conflict))
        })
    }

    let mut config = EngineConfig::new(Root::of::<CardBindHarness>());
    config.environment.os = Os::Windows;
    config.viewport = Size::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:allow-btn").unwrap();

    app.right_click("id:allow-btn").unwrap();
    app.wait_for("text:/^Bind key/").unwrap();
    app.press("text:/^Bind key/").unwrap();
    app.wait_for("id:quick-bind-dialog").unwrap();
    app.wait_for("id:key-recorder").unwrap();

    app.press("id:sim-remote-hold-ok").unwrap();
    app.wait_for("text:/already bound to Secondary card action/").unwrap();
    app.press("text:/^Replace$/").unwrap();
    app.wait_for("text:/Hold OK/").unwrap();

    // Add a custom keyboard binding alongside the replaced plugin binding and fire it.
    app.press("id:bind-f8").unwrap();
    app.press("id:sim-f8").unwrap();
    assert_eq!(APPROVED.load(Ordering::SeqCst), 1);
    app.wait_for("text:/Hold OK/").unwrap();
}

#[test]
fn tv_remote_preset_enables_couch_mode_and_expected_bindings() {
    #[component]
    fn PresetHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        assert!(!kb.couch_mode());
        assert_eq!(kb.badge_mode(), BadgeMode::Auto);
        assert!(kb.plugin_presets().is_empty(), "TV Remote preset is absent until tv-remote plugin is enabled");

        let (_plugins, remote) = enable_tv_remote(kb);
        assert!(kb.couch_mode(), "TV Remote preset enables couch mode");
        let primary = kb.bindings_for(ActionId::CardPrimary);
        assert_eq!(
            primary,
            vec![
                Binding::plugin(RemoteTrigger::tap(RemoteButton::Ok).canonical()),
                Binding::key("enter"),
                Binding::key("space"),
            ]
        );
        assert!(kb.has_any_plugin_bindings(TV_REMOTE_NAMESPACE));
        assert_eq!(kb.bindings_for(ActionId::SessionNextWaiting), vec![Binding::key("mod+shift+w")]);
        assert_eq!(
            kb.bindings_for(ActionId::SessionPrev),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::VolUp).canonical()), Binding::key("pageup")]
        );
        assert_eq!(
            kb.bindings_for(ActionId::SessionNext),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::VolDown).canonical()), Binding::key("pagedown")]
        );
        assert_eq!(
            kb.bindings_for(ActionId::NavCycleMode),
            vec![Binding::plugin(RemoteTrigger::hold(RemoteButton::Home).canonical())]
        );
        let hold_back = Binding::plugin(RemoteTrigger::hold(RemoteButton::Back).canonical());
        assert_eq!(kb.bindings_for(ActionId::SessionSettle), vec![hold_back.clone()]);
        assert_eq!(kb.bindings_for(ActionId::CardRejectAlways), vec![hold_back.clone()]);
        assert!(kb.conflicts(ActionId::SessionSettle, &hold_back).is_empty(), "a card has it first");
        assert_eq!(
            kb.bindings_for(ActionId::NavStageMode),
            vec![Binding::plugin(RemoteTrigger::hold(RemoteButton::Tv).canonical())]
        );
        assert_eq!(
            kb.bindings_for(ActionId::NavPaletteCommands),
            vec![
                Binding::plugin(RemoteTrigger::double_tap(RemoteButton::Menu).canonical()),
                Binding::key("mod+shift+p")
            ]
        );
        assert_eq!(
            kb.bindings_for(ActionId::NavPaletteSessions),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::Menu).canonical()), Binding::key("mod+k")]
        );
        assert_eq!(
            kb.bindings_for(ActionId::SessionPr),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::Tv).canonical())]
        );
        assert_eq!(
            kb.bindings_for(ActionId::SessionTodos),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::Left).canonical()), Binding::key("left")]
        );
        assert_eq!(kb.bindings_for(ActionId::StageToggleTerminal), vec![Binding::key("mod+j"), Binding::key("ctrl+`")]);
        assert_eq!(kb.bindings_for(ActionId::StageToggleFiles), vec![Binding::key("mod+shift+e")]);
        let sidebar = kb.bindings_for(ActionId::NavSidebar);
        assert!(sidebar.contains(&Binding::key("mod+/")), "the sidebar toggles as Rex's does");
        assert!(!sidebar.contains(&Binding::key("mod+b")), "mod+b is left to bold text in the composer");
        assert_eq!(
            kb.bindings_for(ActionId::StageToggleFull),
            vec![Binding::plugin(RemoteTrigger::double_tap(RemoteButton::Tv).canonical())]
        );
        assert_eq!(
            kb.bindings_for(ActionId::ComposerAcceptPrediction),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::Right).canonical()), Binding::key("right")]
        );
        assert_eq!(
            kb.bindings_for(ActionId::ComposerSendPrediction),
            vec![Binding::plugin(RemoteTrigger::double_tap(RemoteButton::Right).canonical())]
        );
        assert_eq!(
            kb.bindings_for(ActionId::ComposerSend),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::Ok).canonical()), Binding::key("enter")]
        );
        assert_eq!(
            kb.bindings_for(ActionId::ComposerTalk),
            vec![Binding::plugin(RemoteTrigger::tap(RemoteButton::Mic).canonical())]
        );
        assert_eq!(
            kb.bindings_for(ActionId::SessionNew),
            vec![Binding::plugin(RemoteTrigger::double_tap(RemoteButton::Home).canonical()), Binding::key("mod+n")]
        );
        assert_eq!(kb.bindings_for(ActionId::ComposerFocus), vec![Binding::key("mod+l")]);

        // Disabling tv-remote removes the plugin preset and falls back cleanly to Default bindings.
        remote.set_active(false, TvRemoteConfig::default());
        assert!(kb.plugin_presets().is_empty());
        assert_eq!(kb.effective_preset_key(), "default");
        assert!(!kb.action_visible(ActionId::NavGuide));

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<PresetHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn settings_shortcuts_screen_switches_presets_and_records_custom_bindings() {
    #[component]
    fn SettingsShortcutsHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            let plugins = DesktopPlugins::new(kb, &std::env::temp_dir());
            let remote = plugins.tv_remote();
            remote.set_active(true, TvRemoteConfig::default());
            provide_context(kb);
            let sim_remote = nsh_base::button()
                .test_id("sim-remote-double-tv")
                .on_press(move || {
                    remote.handle_trigger(RemoteTrigger::double_tap(RemoteButton::Tv), false);
                })
                .child(text("SimRemoteDoubleTv"));
            view()
                .flex_1()
                .child(sim_remote)
                .child(scroll().flex_1().child(view().p_4().child(shortcuts_view(kb, Some(plugins)))))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SettingsShortcutsHarness>());
    // The recorder hears keys as a view does, which a headless app does only as on Linux.
    config.environment.os = Os::Linux;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:settings-shortcuts").unwrap();
    app.wait_for("text:Primary card action").unwrap();
    assert_eq!(app.screen().count("text:Gamepad").unwrap(), 0);

    // Switch to TV Remote preset contributed by the enabled tv-remote plugin.
    app.press("text:TV Remote").unwrap();
    app.wait_for("text:Enter").unwrap();

    // Open inline recorder for Primary card action, bind a remote trigger, and verify Custom badge appears.
    app.press("id:bind-card.primary").unwrap();
    app.wait_for("id:key-recorder").unwrap();
    app.press("id:sim-remote-double-tv").unwrap();
    app.wait_for("text:Custom").unwrap();

    // A pressed key is recorded and closes the recorder, and Escape closes it without one.
    app.press("id:bind-card.primary").unwrap();
    app.wait_for("id:key-recorder").unwrap();
    // It takes the keyboard a frame after it shows.
    app.settle();
    app.press_key("ctrl+shift+y").unwrap();
    app.wait_for("text:Ctrl+Shift+Y").unwrap();
    assert_eq!(app.screen().count("id:key-recorder").unwrap(), 0);
    app.press("id:bind-card.primary").unwrap();
    app.wait_for("id:key-recorder").unwrap();
    app.settle();
    app.press_key("escape").unwrap();
    assert_eq!(app.screen().count("id:key-recorder").unwrap(), 0);

    // Reset all restores preset defaults after confirmation.
    app.on_dialog(|_| nsh_testing::DialogAnswer::Press("Reset all".to_owned()));
    app.press("id:shortcuts-reset-all").unwrap();
    app.wait_for("text:Primary card action").unwrap();
}

#[test]
fn settings_shortcuts_prompts_on_native_tv_remote_and_records_remote_buttons() {
    #[component]
    fn RemoteShortcutsHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            let plugins = DesktopPlugins::new(kb, &std::env::temp_dir());
            let remote = plugins.tv_remote();
            provide_context(kb);
            let enable_btn = nsh_base::button()
                .test_id("enable-tv-remote")
                .on_press(move || remote.set_active(true, TvRemoteConfig::default()))
                .child(text("EnablePlugin"));
            let disable_btn = nsh_base::button()
                .test_id("disable-tv-remote")
                .on_press(move || remote.set_active(false, TvRemoteConfig::default()))
                .child(text("DisablePlugin"));
            let sim_connect = nsh_base::button()
                .test_id("sim-remote-connect")
                .on_press(move || {
                    remote.simulate_connection(Some(RemoteInfo {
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
                    remote.handle_trigger(RemoteTrigger::hold(RemoteButton::Tv), false);
                })
                .child(text("HoldTV"));
            view()
                .relative()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(enable_btn)
                        .child(disable_btn)
                        .child(sim_connect)
                        .child(sim_hold_tv),
                )
                .child(scroll().flex_1().child(view().p_4().child(shortcuts_view(kb, Some(plugins)))))
                .child(remote_connected_banner(remote))
        })
    }

    let mut config = EngineConfig::new(Root::of::<RemoteShortcutsHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:settings-shortcuts").unwrap();

    // While tv-remote plugin is disabled, connecting a remote is ignored and Profile/Preset chrome stays hidden.
    assert_eq!(app.screen().count("text:TV Remote").unwrap(), 0);
    assert_eq!(app.screen().count("text:Preset").unwrap(), 0);
    app.press("id:sim-remote-connect").unwrap();
    assert_eq!(app.screen().count("id:shortcuts-remote-status").unwrap(), 0);
    assert_eq!(app.screen().count("id:remote-connected-banner").unwrap(), 0);

    // Enabling tv-remote exposes the preset, and connecting Xiaomi BLE remote reveals the banner + status row.
    app.press("id:enable-tv-remote").unwrap();
    app.wait_for("text:TV Remote").unwrap();
    app.press("id:sim-remote-connect").unwrap();
    app.wait_for("id:remote-connected-banner").unwrap();
    app.wait_for("text:/Mic ready/").unwrap();
    app.wait_for("id:shortcuts-remote-status").unwrap();
    app.wait_for("id:shortcuts-use-remote").unwrap();

    // Accepting switches to TV Remote preset and dismisses the prompt banner.
    app.press("id:remote-prompt-accept").unwrap();
    app.wait_for("text:OK").unwrap();
    app.wait_for_gone("id:remote-connected-banner", std::time::Duration::from_secs(2)).unwrap();
    assert_eq!(app.screen().count("id:shortcuts-use-remote").unwrap(), 0);

    // Recording a remote long-press binds it to Primary card action cleanly.
    app.press("id:bind-card.primary").unwrap();
    app.wait_for("id:key-recorder").unwrap();
    app.press("id:sim-remote-hold-tv").unwrap();
    app.wait_for("text:Hold TV").unwrap();
    app.wait_for("text:Custom").unwrap();

    // Disabling tv-remote cleans up all remote UI chrome and hides the preset again.
    app.press("id:disable-tv-remote").unwrap();
    assert_eq!(app.screen().count("id:shortcuts-remote-status").unwrap(), 0);
    assert_eq!(app.screen().count("text:TV Remote").unwrap(), 0);
}

#[test]
fn remote_mode_indicator_and_hud_reflect_active_mode_changes() {
    #[component]
    fn ModeVisualHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            let (plugins, remote) = enable_tv_remote(kb);
            provide_context(kb);
            plugins.register_actions();
            kb.register_action(ActionId::NavCycleMode, move || {
                kb.nav().toggle_navigate();
                true
            });
            kb.register_action(ActionId::NavStageMode, move || {
                kb.nav().toggle_stage();
                true
            });
            let hold_home = nsh_base::button()
                .test_id("sim-hold-home")
                .on_press(move || {
                    remote.handle_trigger(RemoteTrigger::hold(RemoteButton::Home), false);
                })
                .child(text("HoldHome"));
            let hold_tv = nsh_base::button()
                .test_id("sim-hold-tv")
                .on_press(move || {
                    remote.handle_trigger(RemoteTrigger::hold(RemoteButton::Tv), false);
                })
                .child(text("HoldTv"));
            let hold_menu = nsh_base::button()
                .test_id("sim-hold-menu")
                .on_press(move || {
                    remote.handle_trigger(RemoteTrigger::hold(RemoteButton::Menu), false);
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
                    remote,
                    || false,
                    || true,
                    move || {
                        kb.nav().cycle_mode(true);
                    },
                ));
            let strip = remote_mode_hint_strip(remote, || false);
            let workspace = view().flex_1().test_id("mock-stage").child(text("Stage header"));
            view().relative().flex_1().child(bar).child(strip).child(workspace).child(remote_hud_overlay(remote))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ModeVisualHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:remote-mode-indicator").unwrap();
    app.wait_for("text:Session").unwrap();
    app.wait_for("text:Hold ⌂").unwrap();
    app.wait_for("text:Hold TV").unwrap();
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

    app.press("id:sim-hold-menu").unwrap();
    app.wait_for("id:remote-hud-overlay").unwrap();
    app.wait_for("text:Navigate mode").unwrap();
    let stage_under_hud = app.screen().layout("id:mock-stage").unwrap().unwrap().bounds;
    assert!(
        (stage_under_hud.origin.y.0 - stage_after.origin.y.0).abs() <= 0.5,
        "opening modal overlay must not shift workspace beneath strip: before={stage_after:?}, under_hud={stage_under_hud:?}"
    );

    app.press("label:Close").unwrap();
    app.press("id:sim-hold-tv").unwrap();
    app.wait_for("id:remote-mode-hint-strip").unwrap();
    app.wait_for("text:/Scroll/").unwrap();
    assert_eq!(NavMode::Stage.label(), "Side panel");

    app.press("id:sim-hold-tv").unwrap();
    app.wait_for("text:Hold ⌂").unwrap();
    app.wait_for("text:Hold TV").unwrap();
    let stage_collapsed = app.screen().layout("id:mock-stage").unwrap().unwrap().bounds;
    assert!(
        (stage_collapsed.origin.y.0 - BAR).abs() <= 0.5,
        "workspace returns right below top bar in Session mode: {stage_collapsed:?}"
    );
}

#[test]
fn top_bar_palette_button_is_focusable_and_opens_palette_in_remote_navigate() {
    #[component]
    fn TopBarFocusHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
            provide_context(kb);
            let palette_open = signal(None);
            let has_session_focus = move || kb.nav().has_focus_in_zone(NavZone::Session);
            view()
                .flex_row()
                .gap_2()
                .child(crate::screens::palette::button(palette_open))
                .child(
                    nsh_base::button()
                        .test_id("focus-pane")
                        .on_press(move || kb.nav().focus_zone(NavZone::Session))
                        .child(text("FocusPane")),
                )
                .child(
                    nsh_base::button()
                        .test_id("r-ok")
                        .on_press(move || {
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Ok), false);
                        })
                        .child(text("OK")),
                )
                .child(text(move || {
                    format!("session_focus:{} opened:{}", has_session_focus(), palette_open.get().is_some())
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TopBarFocusHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(760.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("id:open-palette").unwrap();
    app.wait_for("text:session_focus:true opened:false").unwrap();
    app.press("id:focus-pane").unwrap();
    app.press("id:r-ok").unwrap();
    app.wait_for("text:session_focus:true opened:true").unwrap();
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
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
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
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Right), false);
                        })
                        .child(text("TapRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("tap-ok")
                        .on_press(move || {
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Ok), false);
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

    app.press("id:tap-right").unwrap();
    assert_eq!(NEXT_PAGE_HITS.load(Ordering::SeqCst), 1);
    app.wait_for("text:draft:").unwrap();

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
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
            provide_context(kb);

            let nav_active = signal(true);
            let sent = signal(String::new());
            let prediction = signal(Some(SharedString::from("Run tests and merge PR #399.")));

            kb.nav().register_nav(
                NavPriority::Pane,
                move || nav_active.get(),
                NavHandlers {
                    right: Some(Rc::new(|| {
                        NAV_RIGHT_STEPS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..NavHandlers::default()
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
                            remote.handle_trigger(RemoteTrigger::double_tap(RemoteButton::Right), false);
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

    app.press("id:double-right").unwrap();
    assert_eq!(NAV_RIGHT_STEPS.load(Ordering::SeqCst), 2);
    app.wait_for("text:sent:").unwrap();

    app.press("id:close-nav").unwrap();
    app.press("id:double-right").unwrap();
    app.wait_for("text:sent:Run tests and merge PR #399.").unwrap();
}

#[test]
fn tv_remote_multi_zone_navigate_focuses_pr_chip_and_flows_into_stage_merge_confirm() {
    static MERGED_HITS: AtomicUsize = AtomicUsize::new(0);
    static TOOLBAR_HITS: AtomicUsize = AtomicUsize::new(0);
    MERGED_HITS.store(0, Ordering::SeqCst);
    TOOLBAR_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn MultiZoneHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
            provide_context(kb);

            let stage_open = signal(false);
            let merging = signal(false);
            let active_tab = signal("conversation");

            kb.nav().register_nav(
                NavPriority::Surface,
                move || kb.nav().mode() == NavMode::Navigate && kb.nav().zone() == NavZone::Sidebar,
                NavHandlers { right: Some(Rc::new(move || kb.nav().step_zone(1))), ..NavHandlers::default() },
            );

            let toolbar_focus = kb.nav().register_focus(NavZone::Session, 0, 100, false, move || {
                TOOLBAR_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            let pr_focus = kb.nav().register_focus(NavZone::Session, 1, 400, true, move || {
                stage_open.set(true);
                kb.nav().focus_zone(NavZone::Stage);
                true
            });

            let stage_panel = when(
                move || stage_open.get(),
                move || {
                    let tab_conv = kb.nav().register_focus(NavZone::Stage, 1, 0, false, move || {
                        active_tab.set("conversation");
                        true
                    });
                    let tab_checks = kb.nav().register_focus(NavZone::Stage, 1, 1, false, move || {
                        active_tab.set("checks");
                        true
                    });
                    let resting = when(
                        move || !merging.get(),
                        move || {
                            let merge_focus = kb.nav().register_focus(NavZone::Stage, 2, 0, true, move || {
                                merging.set(true);
                                true
                            });
                            let review_focus = kb.nav().register_focus(NavZone::Stage, 2, 1, false, || true);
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
                            let confirm_focus = kb.nav().register_focus(NavZone::Stage, 2, 0, true, move || {
                                MERGED_HITS.fetch_add(1, Ordering::SeqCst);
                                true
                            });
                            let cancel_focus = kb.nav().register_focus(NavZone::Stage, 2, 1, false, move || {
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
                        remote.handle_trigger(trig, false);
                    })
                    .child(text(id))
            };

            view()
                .gap_1()
                .child(
                    nsh_base::button()
                        .test_id("enter-nav")
                        .on_press(move || kb.nav().set_mode(NavMode::Navigate))
                        .child(text("EnterNav")),
                )
                .child(send_trig("r-right", RemoteTrigger::tap(RemoteButton::Right)))
                .child(send_trig("r-left", RemoteTrigger::tap(RemoteButton::Left)))
                .child(send_trig("r-up", RemoteTrigger::tap(RemoteButton::Up)))
                .child(send_trig("r-down", RemoteTrigger::tap(RemoteButton::Down)))
                .child(send_trig("r-ok", RemoteTrigger::tap(RemoteButton::Ok)))
                .child(send_trig("r-back", RemoteTrigger::tap(RemoteButton::Back)))
                .child(text(move || format!("zone:{}", kb.nav().zone().label())))
                .child(text(move || format!("mode:{}", kb.nav().mode().label())))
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

    app.wait_for("id:enter-nav").unwrap();
    app.press("id:enter-nav").unwrap();
    app.wait_for("text:zone:Sidebar").unwrap();
    app.press("id:r-right").unwrap();
    app.wait_for("text:zone:Pane").unwrap();
    app.wait_for("text:pr_focused:true").unwrap();

    app.press("id:r-up").unwrap();
    app.wait_for("text:toolbar_focused:true").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(TOOLBAR_HITS.load(Ordering::SeqCst), 1);
    app.press("id:r-down").unwrap();
    app.wait_for("text:pr_focused:true").unwrap();

    app.press("id:r-ok").unwrap();
    app.wait_for("text:zone:Stage").unwrap();
    app.wait_for("text:merge_focused:true").unwrap();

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

    app.press("id:r-ok").unwrap();
    app.wait_for("text:confirm_focused:true").unwrap();

    app.press("id:r-back").unwrap();
    app.wait_for("text:merge_focused:true").unwrap();
    assert_eq!(MERGED_HITS.load(Ordering::SeqCst), 0);

    app.press("id:r-ok").unwrap();
    app.wait_for("text:confirm_focused:true").unwrap();
    app.press("id:r-ok").unwrap();
    assert_eq!(MERGED_HITS.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_accepted_prediction_and_focused_line_send_instead_of_opening_plugin_canvas() {
    static CANVAS_OPENED: AtomicUsize = AtomicUsize::new(0);
    static CARD_REJECTED: AtomicUsize = AtomicUsize::new(0);
    static SENT_HITS: AtomicUsize = AtomicUsize::new(0);
    CANVAS_OPENED.store(0, Ordering::SeqCst);
    CARD_REJECTED.store(0, Ordering::SeqCst);
    SENT_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn ComposerOverPluginCardHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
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
                kb.set_composer_confirm_active(kb.nav().mode() == NavMode::Session && remote_draft_ready.get());
            });

            kb.nav().register_nav(
                NavPriority::Composer,
                move || kb.nav().mode() == NavMode::Session && (remote_draft_ready.get() || line_focused.get()),
                NavHandlers {
                    ok: Some(Rc::new(send_current_draft)),
                    back: Some(Rc::new(dismiss_remote_composer)),
                    ..NavHandlers::default()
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
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Right), false);
                        })
                        .child(text("TapRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("tap-ok")
                        .on_press(move || {
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Ok), false);
                        })
                        .child(text("TapOk")),
                )
                .child(
                    nsh_base::button()
                        .test_id("tap-back")
                        .on_press(move || {
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Back), false);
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

    app.press("id:tap-right").unwrap();
    app.wait_for("text:draft:Go ahead with Option 2 and the bundled plugin.").unwrap();
    app.wait_for("text:card_active:false").unwrap();

    app.press("id:tap-ok").unwrap();
    app.wait_for("text:sent:Go ahead with Option 2 and the bundled plugin.").unwrap();
    app.wait_for("text:draft:").unwrap();
    app.wait_for("text:card_active:true").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 1);
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 0);

    app.press("id:tap-right").unwrap();
    app.wait_for("text:card_active:false").unwrap();
    app.press("id:tap-back").unwrap();
    app.wait_for("text:draft:").unwrap();
    app.wait_for("text:card_active:true").unwrap();
    assert_eq!(CARD_REJECTED.load(Ordering::SeqCst), 0);

    app.press("id:tap-right").unwrap();
    app.press("id:key-enter").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 2);
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 0);

    app.press("id:focus-with-text").unwrap();
    app.press("id:tap-ok").unwrap();
    app.wait_for("text:sent:Manual focused reply").unwrap();
    assert_eq!(SENT_HITS.load(Ordering::SeqCst), 3);
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 0);

    app.press("id:focus-empty").unwrap();
    app.press("id:tap-ok").unwrap();
    assert_eq!(CANVAS_OPENED.load(Ordering::SeqCst), 1);
}

#[test]
fn tv_remote_gated_focus_skips_hidden_stage_and_hides_card_ok_badges_in_navigate() {
    #[component]
    fn GatedNavigateHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
            provide_context(kb);

            let stage_visible = signal(false);
            let card_id = kb.register_card(
                CardPriority::Notice,
                CardHandlers { primary: Some(Rc::new(|| true)), ..CardHandlers::default() },
            );
            let card_active = move || kb.is_active_card(card_id);

            let stage_focus =
                kb.nav().register_focus_when(NavZone::Stage, 0, 800, false, move || stage_visible.get(), || true);
            let pane_focus = kb.nav().register_focus(NavZone::Session, 1, 400, true, || true);

            let card_btn = action_button(Variant::Default, ButtonSize::Sm, "Open", ActionId::CardPrimary, card_active)
                .test_id("card-open");
            let pr_chip = crate::ui::pull_request_chip(
                || crate::ui::PullRequestChipStatus::Clear,
                || SharedString::from("PR #411"),
            )
            .style_when(move || pane_focus.is_focused(), crate::ui::nav_focus_surface)
            .test_id("pr-chip");

            view()
                .gap_1()
                .child(remote_mode_hint_strip(remote, || false))
                .child(card_btn)
                .child(pr_chip)
                .child(
                    nsh_base::button()
                        .test_id("enter-nav")
                        .on_press(move || kb.nav().set_mode(NavMode::Navigate))
                        .child(text("EnterNav")),
                )
                .child(
                    nsh_base::button()
                        .test_id("exit-nav")
                        .on_press(move || kb.nav().set_mode(NavMode::Session))
                        .child(text("ExitNav")),
                )
                .child(
                    nsh_base::button()
                        .test_id("step-right")
                        .on_press(move || {
                            let _ = kb.nav().step_zone(1);
                        })
                        .child(text("StepRight")),
                )
                .child(
                    nsh_base::button()
                        .test_id("toggle-stage")
                        .on_press(move || stage_visible.set(!stage_visible.get_untracked()))
                        .child(text("ToggleStage")),
                )
                .child(text(move || format!("zone:{}", kb.nav().zone().label())))
                .child(text(move || format!("has_stage:{}", kb.nav().has_focus_in_zone(NavZone::Stage))))
                .child(text(move || format!("pane_focused:{}", pane_focus.is_focused())))
                .child(text(move || format!("stage_focused:{}", stage_focus.is_focused())))
        })
    }

    let mut config = EngineConfig::new(Root::of::<GatedNavigateHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(700.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:has_stage:false").unwrap();
    app.wait_for("text:/^OK$/").unwrap();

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

    app.press("id:toggle-stage").unwrap();
    app.wait_for("text:has_stage:true").unwrap();
    app.press("id:step-right").unwrap();
    app.wait_for("text:zone:Stage").unwrap();
    app.wait_for("text:stage_focused:true").unwrap();

    app.press("id:toggle-stage").unwrap();
    app.wait_for("text:has_stage:false").unwrap();
    app.wait_for("text:zone:Pane").unwrap();
    app.wait_for("text:pane_focused:true").unwrap();

    app.press("id:exit-nav").unwrap();
    app.wait_for("text:/^OK$/").unwrap();
}

#[test]
fn tv_remote_pr_chip_shows_tv_badge_and_toggles_on_tap_tv() {
    static PR_TOGGLED: AtomicUsize = AtomicUsize::new(0);
    PR_TOGGLED.store(0, Ordering::SeqCst);

    #[component]
    fn PrChipHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let (_, remote) = enable_tv_remote(kb);
            provide_context(kb);

            kb.register_action(ActionId::SessionPr, move || {
                PR_TOGGLED.fetch_add(1, Ordering::SeqCst);
                true
            });

            let primary_chip = crate::ui::pull_request_chip(
                || crate::ui::PullRequestChipStatus::Clear,
                || SharedString::from("PR #435"),
            )
            .child(crate::ui::action_badge(ActionId::SessionPr, false, || true))
            .test_id("primary-pr-chip");

            let secondary_chip = crate::ui::pull_request_chip(
                || crate::ui::PullRequestChipStatus::Merged,
                || SharedString::from("PR #400 · Merged"),
            )
            .child(crate::ui::action_badge(ActionId::SessionPr, false, || false))
            .test_id("secondary-pr-chip");

            view()
                .gap_1()
                .child(primary_chip)
                .child(secondary_chip)
                .child(
                    nsh_base::button()
                        .test_id("tap-tv")
                        .on_press(move || {
                            remote.handle_trigger(RemoteTrigger::tap(RemoteButton::Tv), false);
                        })
                        .child(text("TapTv")),
                )
                .child(
                    nsh_base::button()
                        .test_id("enter-nav")
                        .on_press(move || kb.nav().set_mode(NavMode::Navigate))
                        .child(text("EnterNav")),
                )
                .child(
                    nsh_base::button()
                        .test_id("exit-nav")
                        .on_press(move || kb.nav().set_mode(NavMode::Session))
                        .child(text("ExitNav")),
                )
        })
    }

    let mut config = EngineConfig::new(Root::of::<PrChipHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(700.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();

    // Only the primary PR chip shows the TV remote badge in Session mode.
    app.wait_for("text:/^TV$/").unwrap();
    assert_eq!(app.screen().count("text:/^TV$/").unwrap(), 1);

    // Tapping TV dispatches ActionId::SessionPr directly.
    app.press("id:tap-tv").unwrap();
    assert_eq!(PR_TOGGLED.load(Ordering::SeqCst), 1);

    // Entering Navigate mode hides the inline remote badge; exiting restores it.
    app.press("id:enter-nav").unwrap();
    assert_eq!(app.screen().count("text:/^TV$/").unwrap(), 0);
    app.press("id:exit-nav").unwrap();
    app.wait_for("text:/^TV$/").unwrap();
}

#[test]
fn a_spelled_out_chord_goes_under_the_words_it_has_no_room_beside() {
    static ROOM: AtomicUsize = AtomicUsize::new(0);
    static WITH_ICON: AtomicBool = AtomicBool::new(false);
    const SAYS: &str = "Yes, manually approve edits";
    const CHORD: &str = "text:/^Alt\\+/";

    #[component]
    fn AskHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            provide_context(Keybindings::in_memory(KeybindingsConfig {
                badge_mode: BadgeMode::Always,
                ..KeybindingsConfig::default()
            }));
            let (look, size, slot) = (Variant::Default, ButtonSize::Sm, ActionId::CardSecondary);
            let answer = if WITH_ICON.load(Ordering::SeqCst) {
                icon_action_button(look, size, Icon::Check, SAYS, slot, || true)
            } else {
                action_button(look, size, SAYS, slot, || true)
            };
            view().w(px(ROOM.load(Ordering::SeqCst) as f32)).child(answer.test_id("answer"))
        })
    }

    // The words' width and how far they are from the button's top, whether the chord is under them,
    // and whether the button holds both, with as much room over them as under. The chord is
    // measured by its text, in a keycap 18pt high. The window is wide: what counts is the room the
    // button has.
    let shown = |room: usize, with_icon: bool| {
        ROOM.store(room, Ordering::SeqCst);
        WITH_ICON.store(with_icon, Ordering::SeqCst);
        let mut config = EngineConfig::new(Root::of::<AskHarness>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(900.0), Points(400.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for(CHORD).unwrap();
        let at = |what: &str| app.screen().layout(what).unwrap().unwrap().bounds;
        let (answer, words, chord) = (at("id:answer"), at(&format!("text:{SAYS}")), at(CHORD));
        let foot = |b: &nsh_core::Bounds<Points>| b.origin.y.0 + b.size.height.0;
        let end = |b: &nsh_core::Bounds<Points>| b.origin.x.0 + b.size.width.0;
        let holds = [&words, &chord].iter().all(|b| {
            b.origin.x.0 >= answer.origin.x.0
                && end(b) <= end(&answer)
                && b.origin.y.0 >= answer.origin.y.0
                && foot(b) <= foot(&answer)
        });
        let edge = (18.0 - chord.size.height.0) / 2.0;
        let over = words.origin.y.0.min(chord.origin.y.0 - edge) - answer.origin.y.0;
        let under = foot(&answer) - foot(&words).max(foot(&chord) + edge);
        let from_top = words.origin.y.0 - answer.origin.y.0;
        (words.size.width.0, from_top, chord.origin.y.0 >= foot(&words), holds && (over - under).abs() <= 1.0)
    };
    let (whole, _, under, holds) = shown(420, false);
    assert!(!under && holds, "with room for both, the button keeps to one line");
    let (narrow, first_line, under, holds) = shown(260, false);
    assert!(under && holds, "short of it, the chord is under the words, inside the button");
    assert!((narrow - whole).abs() < 0.5, "which are whole there: {narrow} of {whole}");
    let (_, beside_icon, under, holds) = shown(260, true);
    assert!(under && holds, "as it is under those with an icon");
    assert!((beside_icon - first_line).abs() < 0.5, "and they stay beside it: {beside_icon}, not {first_line}");
    let (cut, tight, under, holds) = shown(150, true);
    assert!(under && holds && cut < whole, "with too little for the words alone, they are cut");
    assert!((tight - first_line).abs() < 0.5, "still beside their icon: {tight}, not {first_line}");
}
