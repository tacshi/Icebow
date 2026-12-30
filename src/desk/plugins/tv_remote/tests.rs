//! Unit & headless tests for the decoupled `tv-remote` desktop plugin lifecycle, keystroke
//! suppression, config parsing, and spatial nav priority integration.

use std::{
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

use nsh_core::{platform::Os, prelude::*};
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;
use serde_json::json;

use crate::keybindings::{
    ActionId, CardHandlers, CardPriority, Keybindings, KeybindingsConfig, NavHandlers, NavMode, NavPriority, Preset,
};

use super::*;

#[test]
fn config_parses_plugin_values_and_defaults() {
    let empty = BTreeMap::new();
    let def = TvRemoteConfig::from_plugin_values(&empty);
    assert!(def.exclusive_capture);
    assert_eq!(def.voice_release, RemoteVoiceRelease::Confirm);
    assert_eq!(def.background_mode, RemoteBackgroundMode::Pause);

    let mut custom = BTreeMap::new();
    custom.insert("exclusive_capture".into(), json!(false));
    custom.insert("voice_release".into(), json!("auto_send"));
    custom.insert("background_mode".into(), json!("wake_on_power"));
    let parsed = TvRemoteConfig::from_plugin_values(&custom);
    assert!(!parsed.exclusive_capture);
    assert_eq!(parsed.voice_release, RemoteVoiceRelease::AutoSend);
    assert_eq!(parsed.background_mode, RemoteBackgroundMode::WakeOnPower);
}

#[test]
fn remote_hold_ok_suppresses_leaked_enter_and_disabling_plugin_tears_down_cleanly() {
    static PRIMARY_HITS: AtomicUsize = AtomicUsize::new(0);
    static SECONDARY_HITS: AtomicUsize = AtomicUsize::new(0);
    PRIMARY_HITS.store(0, Ordering::SeqCst);
    SECONDARY_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn HoldHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        let plugin = TvRemotePlugin::new(kb);
        plugin.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
        let control = RemoteControl::noop();
        plugin.set_test_control(Arc::clone(&control));

        kb.register_card(
            CardPriority::Request,
            CardHandlers {
                primary: Some(Rc::new(|| {
                    PRIMARY_HITS.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                secondary: Some(Rc::new(|| {
                    SECONDARY_HITS.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                ..CardHandlers::default()
            },
        );

        // Pressing OK on an unseized BLE remote suppresses leaked Enter so Hold OK fires CardSecondary.
        control.record_hid_input(0x07, 0x28, true, Instant::now());
        assert!(!kb.dispatch_keystroke("enter"));
        assert_eq!(PRIMARY_HITS.load(Ordering::SeqCst), 0);

        assert!(plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Ok), false));
        assert_eq!(PRIMARY_HITS.load(Ordering::SeqCst), 0);
        assert_eq!(SECONDARY_HITS.load(Ordering::SeqCst), 1);

        // Disabling the plugin stops the control handle, clears suppression, and ignores further triggers.
        plugin.set_active(false, TvRemoteConfig::default());
        assert!(control.is_stopped());
        assert!(!plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Ok), false));
        assert_eq!(SECONDARY_HITS.load(Ordering::SeqCst), 1);

        // Real keyboard actions continue working cleanly with tv-remote disabled.
        assert!(kb.dispatch_keystroke("y"));
        assert_eq!(PRIMARY_HITS.load(Ordering::SeqCst), 1);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<HoldHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn remote_mode_cycles_nav_targets_respect_priority_and_menu_falls_back_to_palette() {
    static PALETTE_HITS: AtomicUsize = AtomicUsize::new(0);
    static INSPECT_HITS: AtomicUsize = AtomicUsize::new(0);
    static CYCLE_HITS: AtomicUsize = AtomicUsize::new(0);
    static SURFACE_UP: AtomicUsize = AtomicUsize::new(0);
    static OVERLAY_UP: AtomicUsize = AtomicUsize::new(0);
    static NAV_MIC_PREP: AtomicUsize = AtomicUsize::new(0);
    static COMPOSER_MIC: AtomicUsize = AtomicUsize::new(0);
    PALETTE_HITS.store(0, Ordering::SeqCst);
    INSPECT_HITS.store(0, Ordering::SeqCst);
    CYCLE_HITS.store(0, Ordering::SeqCst);
    SURFACE_UP.store(0, Ordering::SeqCst);
    OVERLAY_UP.store(0, Ordering::SeqCst);
    NAV_MIC_PREP.store(0, Ordering::SeqCst);
    COMPOSER_MIC.store(0, Ordering::SeqCst);

    #[component]
    fn ModeHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        let plugin = TvRemotePlugin::new(kb);
        plugin.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));

        assert_eq!(kb.nav().mode(), NavMode::Session);
        assert_eq!(kb.nav().cycle_mode(false), NavMode::Navigate);
        assert_eq!(kb.nav().cycle_mode(false), NavMode::Session);
        assert_eq!(kb.nav().cycle_mode(true), NavMode::Navigate);
        assert_eq!(kb.nav().cycle_mode(true), NavMode::Stage);
        assert_eq!(kb.nav().cycle_mode(true), NavMode::Session);

        assert_eq!(kb.nav().toggle_stage(), NavMode::Stage);
        assert_eq!(kb.nav().toggle_navigate(), NavMode::Navigate);
        assert_eq!(kb.nav().toggle_navigate(), NavMode::Session);
        assert!(kb.has_active_input_plugin());

        kb.register_action(ActionId::NavCycleMode, move || {
            CYCLE_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert!(plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Home), false));
        assert_eq!(CYCLE_HITS.load(Ordering::SeqCst), 1);

        kb.register_action(ActionId::NavPaletteSessions, || {
            PALETTE_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Menu), false));
        assert_eq!(PALETTE_HITS.load(Ordering::SeqCst), 1);

        kb.register_card(
            CardPriority::Request,
            CardHandlers {
                inspect: Some(Rc::new(|| {
                    INSPECT_HITS.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                ..CardHandlers::default()
            },
        );
        assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Menu), false));
        assert_eq!(INSPECT_HITS.load(Ordering::SeqCst), 1);
        assert_eq!(PALETTE_HITS.load(Ordering::SeqCst), 1);

        let overlay_open = signal(false);
        kb.nav().register_nav(
            NavPriority::Surface,
            || true,
            NavHandlers {
                up: Some(Rc::new(|| {
                    SURFACE_UP.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                mic_press: Some(Rc::new(|| {
                    NAV_MIC_PREP.fetch_add(1, Ordering::SeqCst);
                    false
                })),
                ..NavHandlers::default()
            },
        );
        kb.nav().register_nav(
            NavPriority::Overlay,
            move || overlay_open.get(),
            NavHandlers {
                up: Some(Rc::new(|| {
                    OVERLAY_UP.fetch_add(1, Ordering::SeqCst);
                    true
                })),
                ..NavHandlers::default()
            },
        );
        kb.set_external_mic_handlers(
            || {
                COMPOSER_MIC.fetch_add(1, Ordering::SeqCst);
            },
            || {},
            || {},
        );

        assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Up), false));
        assert_eq!(SURFACE_UP.load(Ordering::SeqCst), 1);
        assert_eq!(OVERLAY_UP.load(Ordering::SeqCst), 0);

        overlay_open.set(true);
        assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Up), false));
        assert_eq!(OVERLAY_UP.load(Ordering::SeqCst), 1);

        assert!(plugin.handle_mic(true));
        assert_eq!(NAV_MIC_PREP.load(Ordering::SeqCst), 1);
        assert_eq!(COMPOSER_MIC.load(Ordering::SeqCst), 1);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<ModeHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn plugin_event_loop_survives_host_settings_effect_reruns() {
    use std::sync::Mutex;

    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    static REMOTE_TX: Mutex<Option<UnboundedSender<RemoteEvent>>> = Mutex::new(None);
    static CONTROL_SLOT: Mutex<Option<Arc<RemoteControl>>> = Mutex::new(None);

    #[component]
    fn SettingsRerunHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let plugin = TvRemotePlugin::new(kb);
            kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));

            let settings_rev = signal(0_u32);
            let cycle_hits = signal(0_usize);
            let pr_hits = signal(0_usize);
            let attached = stored(false);

            kb.register_action(ActionId::NavCycleMode, move || {
                cycle_hits.update(|n| *n += 1);
                true
            });
            kb.register_action(ActionId::SessionPr, move || {
                pr_hits.update(|n| *n += 1);
                true
            });

            // Mirrors `DesktopPlugins::watch`: a reactive `effect` watching `host.settings()`
            // activates `tv-remote` and spawns the hardware event loop on first run, then re-runs
            // whenever `HostSettings` refreshes (e.g. opening Settings -> Plugins).
            effect(move || {
                let _rev = settings_rev.get();
                plugin.set_active(true, TvRemoteConfig::default());
                let first = attached.with(|done| {
                    if *done {
                        false
                    } else {
                        *done = true;
                        true
                    }
                });
                if first {
                    let (tx, rx) = unbounded_channel::<RemoteEvent>();
                    let control = RemoteControl::noop();
                    *REMOTE_TX.lock().unwrap() = Some(tx);
                    *CONTROL_SLOT.lock().unwrap() = Some(Arc::clone(&control));
                    plugin.attach_test_event_loop(rx, control);
                }
            });

            view()
                .child(
                    nsh_base::button()
                        .test_id("bump-settings")
                        .on_press(move || settings_rev.update(|n| *n += 1))
                        .child(text("BumpSettings")),
                )
                .child(
                    nsh_base::button()
                        .test_id("disable-plugin")
                        .on_press(move || plugin.set_active(false, TvRemoteConfig::default()))
                        .child(text("Disable")),
                )
                .child(text(move || {
                    format!(
                        "rev:{} conn:{} cycle:{} pr:{}",
                        settings_rev.get(),
                        plugin.connected().is_some(),
                        cycle_hits.get(),
                        pr_hits.get(),
                    )
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SettingsRerunHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:rev:0 conn:false cycle:0 pr:0").unwrap();

    // Connect a simulated native remote.
    let tx = REMOTE_TX.lock().unwrap().as_ref().unwrap().clone();
    tx.send(RemoteEvent::Connected(RemoteInfo {
        name: "Xiaomi RC003".into(),
        vendor_id: 0x2717,
        product_id: 0x32B8,
        has_mic: true,
    }))
    .unwrap();
    app.wait_for("text:rev:0 conn:true cycle:0 pr:0").unwrap();

    // Simulate repeated `HostSettings` updates (opening Settings -> Plugins, polling, etc.).
    app.press("id:bump-settings").unwrap();
    app.wait_for("text:rev:1 conn:true cycle:0 pr:0").unwrap();
    app.press("id:bump-settings").unwrap();
    app.wait_for("text:rev:2 conn:true cycle:0 pr:0").unwrap();
    app.press("id:bump-settings").unwrap();
    app.wait_for("text:rev:3 conn:true cycle:0 pr:0").unwrap();

    // The event loop must still be alive (`tx` open, `control` running) and dispatch triggers!
    assert!(!tx.is_closed(), "remote event loop rx was dropped after HostSettings effect rerun");
    assert!(!CONTROL_SLOT.lock().unwrap().as_ref().unwrap().is_stopped());

    tx.send(RemoteEvent::Trigger { trigger: RemoteTrigger::hold(RemoteButton::Home), repeat: false }).unwrap();
    app.wait_for("text:rev:3 conn:true cycle:1 pr:0").unwrap();

    tx.send(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(RemoteButton::Tv), repeat: false }).unwrap();
    app.wait_for("text:rev:3 conn:true cycle:1 pr:1").unwrap();

    // Disabling the plugin stops the control handle cleanly.
    app.press("id:disable-plugin").unwrap();
    app.wait_for("text:rev:3 conn:false cycle:1 pr:1").unwrap();
    assert!(CONTROL_SLOT.lock().unwrap().as_ref().unwrap().is_stopped());
}

#[test]
fn leaked_home_and_f1_are_suppressed_while_native_remote_is_connected_and_seizing() {
    static GLANCE_HITS: AtomicUsize = AtomicUsize::new(0);
    GLANCE_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn HomeSuppressionHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        let plugin = TvRemotePlugin::new(kb);
        plugin.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
        let control = RemoteControl::noop();
        plugin.set_test_control(Arc::clone(&control));

        kb.register_action(ActionId::NavGlance, || {
            GLANCE_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });

        // While disconnected, keyboard Home still triggers NavGlance.
        assert!(kb.dispatch_keystroke("home"));
        assert_eq!(GLANCE_HITS.load(Ordering::SeqCst), 1);

        // Once a native HID remote is connected and actively seizing, unmodified Home and F1 are
        // suppressed even before `record_hid_input` so leaked NSEvents cannot hijack Hold Home.
        plugin.simulate_connection(Some(RemoteInfo {
            name: "Xiaomi RC003".into(),
            vendor_id: 0x2717,
            product_id: 0x32B8,
            has_mic: true,
        }));
        assert!(!kb.dispatch_keystroke("home"));
        assert!(!kb.dispatch_keystroke("f1"));
        assert_eq!(GLANCE_HITS.load(Ordering::SeqCst), 1);

        // Pausing capture or disconnecting restores normal keyboard Home dispatch.
        control.set_paused(true);
        assert!(kb.dispatch_keystroke("home"));
        assert_eq!(GLANCE_HITS.load(Ordering::SeqCst), 2);

        control.set_paused(false);
        assert!(!kb.dispatch_keystroke("home"));
        plugin.simulate_connection(None);
        assert!(kb.dispatch_keystroke("home"));
        assert_eq!(GLANCE_HITS.load(Ordering::SeqCst), 3);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<HomeSuppressionHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn tv_remote_plus_moves_up_and_minus_moves_down_without_jumping_to_waiting() {
    static PREV_HITS: AtomicUsize = AtomicUsize::new(0);
    static NEXT_HITS: AtomicUsize = AtomicUsize::new(0);
    static WAITING_HITS: AtomicUsize = AtomicUsize::new(0);
    PREV_HITS.store(0, Ordering::SeqCst);
    NEXT_HITS.store(0, Ordering::SeqCst);
    WAITING_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn ChannelStepHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        let plugin = TvRemotePlugin::new(kb);
        plugin.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));

        kb.register_action(ActionId::SessionPrev, || {
            PREV_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        kb.register_action(ActionId::SessionNext, || {
            NEXT_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        kb.register_action(ActionId::SessionNextWaiting, || {
            WAITING_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });

        assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::VolUp), false));
        assert_eq!(PREV_HITS.load(Ordering::SeqCst), 1);
        assert_eq!(NEXT_HITS.load(Ordering::SeqCst), 0);
        assert_eq!(WAITING_HITS.load(Ordering::SeqCst), 0);

        assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::VolDown), false));
        assert_eq!(PREV_HITS.load(Ordering::SeqCst), 1);
        assert_eq!(NEXT_HITS.load(Ordering::SeqCst), 1);
        assert_eq!(WAITING_HITS.load(Ordering::SeqCst), 0);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<ChannelStepHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn stage_scroll_gates_keep_alive_canvases_and_supports_hold_right_and_navigate_handoff() {
    use std::sync::atomic::AtomicI32;

    use crate::{keybindings::NavZone, ui::NavFocusable};

    static CANVAS_A_SCROLL: AtomicI32 = AtomicI32::new(0);
    static CANVAS_B_SCROLL: AtomicI32 = AtomicI32::new(0);
    static FEED_SCROLL: AtomicI32 = AtomicI32::new(0);
    CANVAS_A_SCROLL.store(0, Ordering::SeqCst);
    CANVAS_B_SCROLL.store(0, Ordering::SeqCst);
    FEED_SCROLL.store(0, Ordering::SeqCst);

    #[component]
    fn StageScrollHarness() -> impl IntoElement {
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            let plugin = TvRemotePlugin::new(kb);
            plugin.set_active(true, TvRemoteConfig::default());
            kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
            provide_context(kb);

            let active_tab = signal("a");
            let active_a = computed(move || active_tab.get() == "a");
            let active_b = computed(move || active_tab.get() == "b");

            kb.set_stage_scroll_when(Some(active_a), |delta| {
                CANVAS_A_SCROLL.fetch_add(delta as i32, Ordering::SeqCst);
            });
            kb.set_stage_scroll_when(Some(active_b), |delta| {
                CANVAS_B_SCROLL.fetch_add(delta as i32, Ordering::SeqCst);
            });
            kb.register_action(ActionId::FeedScrollDown, || {
                FEED_SCROLL.fetch_add(240, Ordering::SeqCst);
                true
            });

            // Mirror `sessions/mod.rs` remote Stage entry/exit and Navigate · Stage scroll handoff.
            kb.nav().register_nav(
                NavPriority::Surface,
                move || kb.nav().mode() == NavMode::Session,
                NavHandlers {
                    hold_right: Some(Rc::new(move || {
                        kb.nav().set_mode(NavMode::Stage);
                        true
                    })),
                    ..NavHandlers::default()
                },
            );
            kb.nav().register_nav(
                NavPriority::Surface,
                move || kb.nav().mode() == NavMode::Navigate && kb.nav().zone() == NavZone::Stage,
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
            kb.nav().register_nav(
                NavPriority::Surface,
                move || kb.nav().mode() == NavMode::Stage,
                NavHandlers {
                    up: Some(Rc::new(move || {
                        let _ = kb.scroll_stage(-240.0);
                        true
                    })),
                    down: Some(Rc::new(move || {
                        let _ = kb.scroll_stage(240.0);
                        true
                    })),
                    hold_left: Some(Rc::new(move || {
                        kb.nav().set_mode(NavMode::Session);
                        true
                    })),
                    ..NavHandlers::default()
                },
            );

            // 1. Hold Right from Session enters Stage mode; Down (tap + repeat) scrolls active Canvas A.
            assert_eq!(kb.nav().mode(), NavMode::Session);
            assert!(plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Right), false));
            assert_eq!(kb.nav().mode(), NavMode::Stage);
            assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Down), false));
            assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Down), true));
            assert_eq!(CANVAS_A_SCROLL.load(Ordering::SeqCst), 480);
            assert_eq!(CANVAS_B_SCROLL.load(Ordering::SeqCst), 0);

            // 2. Switching keep-alive tabs routes Stage scrolling exclusively to Canvas B.
            active_tab.set("b");
            assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Up), false));
            assert_eq!(CANVAS_A_SCROLL.load(Ordering::SeqCst), 480);
            assert_eq!(CANVAS_B_SCROLL.load(Ordering::SeqCst), -240);

            // 3. Hold Left returns cleanly to Session mode.
            assert!(plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Left), false));
            assert_eq!(kb.nav().mode(), NavMode::Session);

            // 4. In Navigate · Stage (with only header row 0), pressing Down drops into Stage scroll
            //    mode and scrolls the active canvas; when no Stage surface is scrollable, Down still
            //    never leaks into Session FeedScrollDown.
            let header =
                nsh_base::button().nav_focus_scoped(NavZone::Stage, 0, 10, true, || true).child(text("CanvasReload"));
            kb.nav().set_mode(NavMode::Navigate);
            kb.nav().focus_zone(NavZone::Stage);
            assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Down), false));
            assert_eq!(kb.nav().mode(), NavMode::Stage);
            assert_eq!(CANVAS_B_SCROLL.load(Ordering::SeqCst), 0);
            assert_eq!(FEED_SCROLL.load(Ordering::SeqCst), 0);

            active_tab.set("none");
            assert!(!kb.has_stage_scroll());
            kb.nav().set_mode(NavMode::Navigate);
            kb.nav().focus_zone(NavZone::Stage);
            assert!(plugin.handle_trigger(RemoteTrigger::tap(RemoteButton::Down), false));
            assert_eq!(kb.nav().mode(), NavMode::Navigate);
            assert_eq!(FEED_SCROLL.load(Ordering::SeqCst), 0);

            view().child(header)
        })
    }

    let mut config = EngineConfig::new(Root::of::<StageScrollHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

/// Windows drops the Back button of Xiaomi's remotes, so Hold Left has to be it.
#[cfg(target_os = "windows")]
#[test]
fn hold_left_goes_back_on_a_remote_whose_back_button_is_lost() {
    static BACK_HITS: AtomicUsize = AtomicUsize::new(0);
    BACK_HITS.store(0, Ordering::SeqCst);

    #[component]
    fn HoldLeftHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        let plugin = TvRemotePlugin::new(kb);
        plugin.set_active(true, TvRemoteConfig::default());
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
        kb.register_action(ActionId::NavDismiss, || {
            BACK_HITS.fetch_add(1, Ordering::SeqCst);
            true
        });
        let remote = |vendor_id| RemoteInfo { name: "Remote".into(), vendor_id, product_id: 0x32B8, has_mic: false };

        // A remote whose Back button works keeps Hold Left to itself.
        plugin.simulate_connection(Some(remote(0x18D1)));
        assert!(!plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Left), false));
        assert_eq!(BACK_HITS.load(Ordering::SeqCst), 0);

        plugin.simulate_connection(None);
        plugin.simulate_connection(Some(remote(0x2717)));
        assert!(plugin.handle_trigger(RemoteTrigger::hold(RemoteButton::Left), false));
        assert_eq!(BACK_HITS.load(Ordering::SeqCst), 1);

        nsh_core::element::desktop::window().id("main").open(true).content(view)
    }

    let mut config = EngineConfig::new(Root::of::<HoldLeftHarness>());
    config.environment.os = Os::Windows;
    config.viewport = Size::new(Points(400.0), Points(300.0));
    let _app = Headless::start(config).unwrap();
}

#[test]
fn a_remote_without_back_and_volume_still_sends_a_tap_of_back_and_the_rest() {
    let sends = |trigger| sent_without_back_and_volume(trigger);
    assert!(sends(RemoteTrigger::tap(RemoteButton::Back)), "holding Left stands in for it");
    assert!(!sends(RemoteTrigger::hold(RemoteButton::Back)));
    assert!(!sends(RemoteTrigger::tap(RemoteButton::VolUp)));
    assert!(!sends(RemoteTrigger::tap(RemoteButton::VolDown)));
    assert!(sends(RemoteTrigger::hold(RemoteButton::Ok)));
    assert!(sends(RemoteTrigger::hold(RemoteButton::Left)));
}

#[test]
fn no_badge_names_a_button_the_remote_can_not_send() -> Result<(), String> {
    #[component]
    fn BadgeHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        kb.register_input_plugin(InputPluginSpec {
            plugin_id: TV_REMOTE_PLUGIN_ID,
            namespace: TV_REMOTE_NAMESPACE,
            icon: InputPluginIcon::Remote,
            recorder_prompt: "",
            display_trigger: |raw| RemoteTrigger::parse(raw).map(trigger_name),
            can_send: Rc::new(|raw| RemoteTrigger::parse(raw).is_none_or(sent_without_back_and_volume)),
            preset: Some(preset::TV_REMOTE_PRESET_SPEC),
            is_connected: Rc::new(|| true),
            suppress_keystroke: Rc::new(|_, _| false),
            on_preset_applied: Rc::new(|_| ()),
            on_binding_added: Rc::new(|_| ()),
        });
        kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
        let badge = move |action| kb.primary_badge(action).unwrap_or_else(|| "none".into());
        let says = move || {
            let (settle, send_to) = (badge(ActionId::SessionSettle), badge(ActionId::ComposerSendTo));
            SharedString::from(format!("settle: {settle}, send to: {send_to}"))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || text(says))
    }
    let mut app = Headless::start(EngineConfig::new(Root::of::<BadgeHarness>())).map_err(|e| e.to_string())?;
    app.wait_for("text:settle: none, send to: Hold OK")
}

/// Whether `shown` has a word of the Latin alphabet that is no name the remote's hardware goes by.
fn has_latin_words(shown: &str) -> bool {
    shown
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|word| word.len() > 2 && !matches!(word, "HID" | "BLE" | "RC003"))
}

#[test]
fn everything_said_of_the_remote_is_said_in_the_language_of_the_app() -> Result<(), String> {
    use crate::prefs::i18n::{AppLanguage, translations};
    use nsh_core::{keymap::When, platform::Idiom};

    const GUIDE: &str = "mod+f12";

    #[component]
    fn LanguageHarness() -> impl IntoElement {
        let kb = Keybindings::in_memory(KeybindingsConfig::default());
        provide_context(kb);
        let plugin = TvRemotePlugin::new(kb);
        plugin.set_active(true, TvRemoteConfig::default());
        plugin.set_test_control(RemoteControl::noop());
        let connects = move |connected: bool| {
            plugin.simulate_connection(connected.then(|| RemoteInfo {
                name: "RC003".into(),
                vendor_id: 0x2717,
                product_id: 0x32B8,
                has_mic: true,
            }));
        };
        connects(true);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let anywhere = KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() };
            on_key_with(GUIDE, anywhere, move |_| plugin.set_hud_open(!untracked(|| plugin.hud_open())));
            let does = |id: &str, act: Box<dyn Fn()>| crate::ui::pressable().test_id(id).size(px(8.0)).on_press(act);
            let mut acts = view().flex_row();
            for language in AppLanguage::ALL {
                acts = acts.child(does(language.key(), Box::new(move || set_locale(language.locale()))));
            }
            for (id, mode) in
                [("session", NavMode::Session), ("navigate", NavMode::Navigate), ("stage", NavMode::Stage)]
            {
                acts = acts.child(does(id, Box::new(move || kb.nav().set_mode(mode))));
            }
            acts = acts
                .child(does("leaves", Box::new(move || connects(false))))
                .child(does("returns", Box::new(move || connects(true))))
                .child(does("pauses", Box::new(move || plugin.set_paused(!untracked(|| plugin.paused())))));
            view()
                .flex_1()
                .relative()
                .child(acts)
                .child(ui::remote_mode_pill(plugin, || true, || true, || ()))
                .child(ui::remote_mode_hint_strip(plugin, || true))
                .child(ui::shortcuts_status_row(plugin, || ()))
                .child(ui::remote_connected_banner(plugin))
                .child(ui::remote_hud_overlay(plugin))
        })
    }

    let mut config = EngineConfig::new(Root::of::<LanguageHarness>().translations(translations()));
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    config.environment.reduce_motion = true;
    config.viewport = Size::new(Points(1100.0), Points(760.0));
    let mut app = Headless::start(config).map_err(|e| e.to_string())?;
    app.wait_for("id:en")?;
    let mut english: Vec<Vec<String>> = Vec::new();
    for language in AppLanguage::ALL.into_iter().filter(|language| language.key() != "system") {
        let key = language.key();
        app.press(&format!("id:{key}"))?;
        let mut said = Vec::new();
        for state in ["session", "navigate", "stage", "pauses", "pauses", "leaves", "returns"] {
            app.press(&format!("id:{state}"))?;
            app.settle();
            for guide in [false, true] {
                if guide {
                    app.press_key(GUIDE)?;
                    app.settle();
                    let hold_home = trigger_words(&app, "\u{2302} / 2\u{00d7} \u{2302} / ")?;
                    let row = app.screen().layout(&format!("text:{hold_home}"))?.ok_or("the guide names no button")?;
                    assert!(row.bounds.size.height.0 < 20.0, "{key}: {hold_home} takes more than a line");
                }
                said.push(app.screen().texts().into_iter().map(str::to_owned).collect::<Vec<_>>());
            }
            app.press_key(GUIDE)?;
            app.settle();
        }
        if english.is_empty() {
            assert_eq!(key, "en", "the others are compared to it");
            english = said;
            continue;
        }
        for (said, english) in said.iter().zip(&english) {
            assert_eq!(said.len(), english.len(), "{key} says {said:?} for {english:?}");
            for text in said {
                // French names a few things as English does.
                let the_same = english.contains(text) && !(key == "fr" && matches!(text.as_str(), "Session" | "Pause"));
                assert!(!the_same || !has_latin_words(text), "{key} says {text:?} as English does");
                assert!(matches!(key, "fr" | "es") || !has_latin_words(text), "{key} says {text:?}");
            }
        }
    }
    Ok(())
}

/// The one text on screen that begins with `with`.
fn trigger_words(app: &Headless, with: &str) -> Result<String, String> {
    let found = app.screen().texts().into_iter().find(|text| text.starts_with(with)).map(str::to_owned);
    found.ok_or_else(|| format!("nothing begins with {with:?}: {:?}", app.screen().texts()))
}
