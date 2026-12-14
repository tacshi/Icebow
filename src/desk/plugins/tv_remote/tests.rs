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
