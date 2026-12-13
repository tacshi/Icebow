//! Native HID TV remote & BLE ATVV microphone backend (macOS `IOHIDManager` + `CoreBluetooth`).
//!
//! Tracks tap vs long-press hold gestures, D-pad repeat, walkie-talkie mic press/release with
//! stuck-key watchdog recovery, and pocket-lock pause (Hold Power).

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::mpsc::UnboundedReceiver;

use super::binding::{RemoteButton, RemoteTrigger};

pub(crate) mod adpcm;
#[cfg(target_os = "macos")]
mod atvv_macos;
#[cfg(target_os = "macos")]
mod hid_macos;

/// Xiaomi Communications Co., Ltd. Bluetooth/USB Vendor ID.
pub(crate) const XIAOMI_VENDOR_ID: u16 = 0x2717;
/// Xiaomi Bluetooth Voice Remote 2 Pro / RC003 Product ID.
pub(crate) const XIAOMI_REMOTE_PID: u16 = 0x32B8;

const HOLD_THRESHOLD: Duration = Duration::from_millis(420);
const REPEAT_INITIAL: Duration = Duration::from_millis(360);
const REPEAT_INTERVAL: Duration = Duration::from_millis(110);
/// Safety timeout releasing a stuck `Mic` press if a BLE remote drops its key-up report.
const MIC_WATCHDOG: Duration = Duration::from_secs(30);

/// Metadata about the currently connected native HID TV remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteInfo {
    pub(crate) name: String,
    pub(crate) vendor_id: u16,
    pub(crate) product_id: u16,
    pub(crate) has_mic: bool,
}

/// High-level events emitted by the native HID remote listener into the UI loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RemoteEvent {
    Connected(RemoteInfo),
    Disconnected,
    Trigger { trigger: RemoteTrigger, repeat: bool },
    MicPressed,
    MicReleased,
    PausedChanged(bool),
    WakeApp,
}

/// Runtime control flags shared between the UI layer and the background HID/BLE remote threads.
pub(crate) struct RemoteControl {
    exclusive: AtomicBool,
    app_active: AtomicBool,
    wake_on_power: AtomicBool,
    paused: AtomicBool,
    #[cfg(target_os = "macos")]
    notify_reconfigure: Box<dyn Fn() + Send + Sync>,
    #[cfg(target_os = "macos")]
    atvv: Arc<atvv_macos::AtvvClient>,
}

impl RemoteControl {
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn noop() -> Arc<Self> {
        Arc::new(Self {
            exclusive: AtomicBool::new(true),
            app_active: AtomicBool::new(true),
            wake_on_power: AtomicBool::new(false),
            paused: AtomicBool::new(false),
        })
    }

    pub(crate) fn exclusive(&self) -> bool {
        self.exclusive.load(Ordering::Relaxed)
    }

    pub(crate) fn app_active(&self) -> bool {
        self.app_active.load(Ordering::Relaxed)
    }

    pub(crate) fn wake_on_power(&self) -> bool {
        self.wake_on_power.load(Ordering::Relaxed)
    }

    pub(crate) fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub(crate) fn should_seize(&self) -> bool {
        self.exclusive() && self.app_active() && !self.paused()
    }

    pub(crate) fn set_exclusive(&self, on: bool) {
        if self.exclusive.swap(on, Ordering::SeqCst) != on {
            self.reconfigure();
        }
    }

    pub(crate) fn set_app_active(&self, active: bool) {
        if self.app_active.swap(active, Ordering::SeqCst) != active {
            self.reconfigure();
        }
    }

    pub(crate) fn set_wake_on_power(&self, wake: bool) {
        if self.wake_on_power.swap(wake, Ordering::SeqCst) != wake {
            self.reconfigure();
        }
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::SeqCst) != paused {
            self.reconfigure();
        }
    }

    fn reconfigure(&self) {
        #[cfg(target_os = "macos")]
        (self.notify_reconfigure)();
    }

    /// Starts streaming decoded 16 kHz mono `f32` PCM from the connected BLE ATVV remote mic.
    /// Returns `None` if BLE mic streaming is unavailable on this platform or remote.
    pub(crate) fn start_ble_mic(&self) -> Option<UnboundedReceiver<Vec<f32>>> {
        #[cfg(target_os = "macos")]
        {
            self.atvv.start_stream()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// Stops any active BLE ATVV remote mic stream and sends `MIC_CLOSE` so the remote exits voice
    /// mode cleanly.
    pub(crate) fn stop_ble_mic(&self) {
        #[cfg(target_os = "macos")]
        {
            self.atvv.stop_stream();
        }
    }
}

/// Starts the native desktop HID TV remote listener when supported (macOS).
pub(crate) fn start(
    exclusive: bool,
    wake_on_power: bool,
) -> Option<(UnboundedReceiver<RemoteEvent>, Arc<RemoteControl>)> {
    #[cfg(target_os = "macos")]
    {
        hid_macos::start(exclusive, wake_on_power)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (exclusive, wake_on_power);
        None
    }
}

#[derive(Debug, Clone, Copy)]
struct HeldState {
    pressed_at: Instant,
    hold_fired: bool,
    next_repeat: Option<Instant>,
}

/// Stateful gesture recognizer for raw HID button press/release edges.
///
/// - `Up` / `Down`: fire tap immediately on press and auto-repeat while held.
/// - `VolUp` / `VolDown`: fire tap immediately on press (snappy channel flipping).
/// - `Mic`: emits `MicPressed` immediately and `MicReleased` on release (or after watchdog),
///   avoiding stuck-key hangs when a BLE remote misses its key-up report.
/// - `Ok`, `Back`, `Home`, `Menu`, `Tv`, `Left`, `Right`, `Power`: distinguish tap (< 420 ms on
///   release) from long-press hold (>= 420 ms); Hold `Power` toggles pocket-lock pause.
#[derive(Debug, Default)]
pub(crate) struct RemoteTracker {
    connected: Option<RemoteInfo>,
    held: HashMap<RemoteButton, HeldState>,
    paused: bool,
}

impl RemoteTracker {
    #[cfg(test)]
    pub(crate) fn is_paused(&self) -> bool {
        self.paused
    }

    pub(crate) fn set_paused(&mut self, paused: bool, out: &mut Vec<RemoteEvent>) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            self.release_mic_if_held(out);
            self.held.clear();
        }
        out.push(RemoteEvent::PausedChanged(paused));
    }

    pub(crate) fn on_connected(&mut self, info: RemoteInfo, out: &mut Vec<RemoteEvent>) {
        if self.connected.as_ref() != Some(&info) {
            self.connected = Some(info.clone());
            self.held.clear();
            out.push(RemoteEvent::Connected(info));
        }
    }

    pub(crate) fn on_disconnected(&mut self, out: &mut Vec<RemoteEvent>) {
        if self.connected.take().is_some() {
            self.release_mic_if_held(out);
            self.held.clear();
            out.push(RemoteEvent::Disconnected);
        }
    }

    pub(crate) fn on_button_change(
        &mut self,
        button: RemoteButton,
        pressed: bool,
        now: Instant,
        app_active: bool,
        wake_on_power: bool,
        out: &mut Vec<RemoteEvent>,
    ) {
        if !app_active {
            if pressed && button == RemoteButton::Power && wake_on_power && !self.paused {
                out.push(RemoteEvent::WakeApp);
            }
            if !pressed {
                if button == RemoteButton::Mic && self.held.remove(&RemoteButton::Mic).is_some() {
                    out.push(RemoteEvent::MicReleased);
                } else {
                    self.held.remove(&button);
                }
            }
            return;
        }

        // While paused (pocket lock), only Power is tracked so holding Power can resume.
        if self.paused && button != RemoteButton::Power {
            return;
        }

        if pressed {
            if self.held.contains_key(&button) {
                return;
            }
            match button {
                RemoteButton::Mic => {
                    self.held.insert(button, HeldState { pressed_at: now, hold_fired: false, next_repeat: None });
                    out.push(RemoteEvent::MicPressed);
                }
                RemoteButton::Up | RemoteButton::Down => {
                    self.held.insert(
                        button,
                        HeldState { pressed_at: now, hold_fired: false, next_repeat: Some(now + REPEAT_INITIAL) },
                    );
                    out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: false });
                }
                RemoteButton::VolUp | RemoteButton::VolDown => {
                    self.held.insert(button, HeldState { pressed_at: now, hold_fired: false, next_repeat: None });
                    out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: false });
                }
                _ => {
                    self.held.insert(button, HeldState { pressed_at: now, hold_fired: false, next_repeat: None });
                }
            }
        } else if let Some(state) = self.held.remove(&button) {
            match button {
                RemoteButton::Mic => {
                    out.push(RemoteEvent::MicReleased);
                }
                RemoteButton::Up | RemoteButton::Down | RemoteButton::VolUp | RemoteButton::VolDown => {}
                RemoteButton::Power => {
                    if !state.hold_fired && !self.paused {
                        out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: false });
                    }
                }
                _ => {
                    if !state.hold_fired {
                        out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: false });
                    }
                }
            }
        }
    }

    /// Periodic tick (every ~40 ms) driving long-press hold detection, D-pad repeat, and the mic
    /// stuck-key watchdog.
    pub(crate) fn tick(&mut self, now: Instant, app_active: bool, out: &mut Vec<RemoteEvent>) {
        if !app_active {
            self.release_mic_if_held(out);
            self.held.clear();
            return;
        }

        let mut toggle_pause = false;
        let mut mic_expired = false;

        for (&button, state) in &mut self.held {
            match button {
                RemoteButton::Mic => {
                    if now.duration_since(state.pressed_at) >= MIC_WATCHDOG {
                        mic_expired = true;
                    }
                }
                RemoteButton::Up | RemoteButton::Down => {
                    if let Some(next_at) = state.next_repeat
                        && now >= next_at
                    {
                        out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: true });
                        state.next_repeat = Some(now + REPEAT_INTERVAL);
                    }
                }
                RemoteButton::VolUp | RemoteButton::VolDown => {}
                RemoteButton::Power => {
                    if !state.hold_fired && now.duration_since(state.pressed_at) >= HOLD_THRESHOLD {
                        state.hold_fired = true;
                        toggle_pause = true;
                    }
                }
                _ => {
                    if !state.hold_fired && now.duration_since(state.pressed_at) >= HOLD_THRESHOLD {
                        state.hold_fired = true;
                        out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::hold(button), repeat: false });
                    }
                }
            }
        }

        if mic_expired && self.held.remove(&RemoteButton::Mic).is_some() {
            out.push(RemoteEvent::MicReleased);
        }

        if toggle_pause {
            self.paused = !self.paused;
            if self.paused {
                self.release_mic_if_held(out);
                // Keep Power in `held` with `hold_fired = true` until released so release doesn't tap.
                self.held.retain(|&b, _| b == RemoteButton::Power);
            }
            out.push(RemoteEvent::PausedChanged(self.paused));
        }
    }

    fn release_mic_if_held(&mut self, out: &mut Vec<RemoteEvent>) {
        if self.held.remove(&RemoteButton::Mic).is_some() {
            out.push(RemoteEvent::MicReleased);
        }
    }
}

/// Maps raw USB HID `(usage_page, usage)` pairs from Xiaomi (`0x2717:0x32B8`) and standard Android
/// TV / Bluetooth HID remotes into a [`RemoteButton`].
pub(crate) fn map_hid_usage(usage_page: u32, usage: u32) -> Option<RemoteButton> {
    match (usage_page, usage) {
        // HID Keyboard/Keypad Page (0x07)
        (0x07, 0x28 | 0x58 | 0x77) => Some(RemoteButton::Ok), // Return / Keypad Enter / Select
        (0x07, 0x29 | 0x2A | 0xF1) => Some(RemoteButton::Back), // Escape / Backspace / Android Back
        (0x07, 0x3E) => Some(RemoteButton::Mic),              // F5 (Xiaomi 0x2717:0x32B8 Voice button)
        (0x07, 0x4A) => Some(RemoteButton::Home),             // Home
        (0x07, 0x4F) => Some(RemoteButton::Right),            // RightArrow
        (0x07, 0x50) => Some(RemoteButton::Left),             // LeftArrow
        (0x07, 0x51) => Some(RemoteButton::Down),             // DownArrow
        (0x07, 0x52) => Some(RemoteButton::Up),               // UpArrow
        (0x07, 0x65 | 0x76) => Some(RemoteButton::Menu),      // Application / Menu
        (0x07, 0x66) => Some(RemoteButton::Power),            // Keyboard Power
        (0x07, 0x80) => Some(RemoteButton::VolUp),            // Keyboard Volume Up
        (0x07, 0x81) => Some(RemoteButton::VolDown),          // Keyboard Volume Down
        (0x07, 0x3A | 0x45 | 0xF2) => Some(RemoteButton::Tv), // F1 / F12 / TV key

        // HID Consumer Control Page (0x0C)
        (0x0C, 0x0030 | 0x0032) => Some(RemoteButton::Power), // Power / Sleep
        (0x0C, 0x0040) => Some(RemoteButton::Menu),           // Menu
        (0x0C, 0x0041) => Some(RemoteButton::Ok),             // Menu Pick
        (0x0C, 0x0042) => Some(RemoteButton::Up),             // Menu Up
        (0x0C, 0x0043) => Some(RemoteButton::Down),           // Menu Down
        (0x0C, 0x0044) => Some(RemoteButton::Left),           // Menu Left
        (0x0C, 0x0045) => Some(RemoteButton::Right),          // Menu Right
        (0x0C, 0x0046 | 0x0224) => Some(RemoteButton::Back),  // Menu Escape / AC Back
        (0x0C, 0x00CF | 0x0221) => Some(RemoteButton::Mic),   // Voice Command / AC Search
        (0x0C, 0x0223) => Some(RemoteButton::Home),           // AC Home
        (0x0C, 0x00E9 | 0x009C) => Some(RemoteButton::VolUp), // Volume Up / Channel Up
        (0x0C, 0x00EA | 0x009D) => Some(RemoteButton::VolDown), // Volume Down / Channel Down
        (0x0C, 0x0089 | 0x008D | 0x0094 | 0x0189) => Some(RemoteButton::Tv), // Media Select TV / Guide

        // HID Generic Desktop Page (0x01)
        (0x01, 0x0081..=0x0083) => Some(RemoteButton::Power), // System Power / Sleep / Wake
        (0x01, 0x0090) => Some(RemoteButton::Up),
        (0x01, 0x0091) => Some(RemoteButton::Down),
        (0x01, 0x0092) => Some(RemoteButton::Right),
        (0x01, 0x0093) => Some(RemoteButton::Left),

        _ => None,
    }
}

/// Returns whether a HID device looks like a supported TV remote (Xiaomi `0x2717` voice remotes
/// and named Bluetooth/USB TV remotes, never matching Apple built-in keyboards/mice).
pub(crate) fn is_supported_remote_device(vendor_id: u16, product_id: u16, name: &str, built_in: bool) -> bool {
    if built_in {
        return false;
    }
    if vendor_id == XIAOMI_VENDOR_ID {
        let _ = product_id;
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("tv remote")
        || lower.contains("siri remote")
        || lower.contains("mi rc")
        || lower.contains("xiaomi") && (lower.contains("remote") || name.contains("遥控"))
        || name.contains("遥控器")
}

/// Returns whether the matched remote exposes a BLE ATVV voice microphone.
pub(crate) fn remote_has_ble_mic(vendor_id: u16, product_id: u16, name: &str) -> bool {
    (vendor_id == XIAOMI_VENDOR_ID && product_id == XIAOMI_REMOTE_PID)
        || (vendor_id == XIAOMI_VENDOR_ID && (name.contains("语音") || name.to_ascii_lowercase().contains("voice")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_tap_and_hold_and_pocket_lock() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        // Short press on OK (< 420 ms) fires Tap on release.
        tracker.on_button_change(RemoteButton::Ok, true, t0, true, false, &mut events);
        assert!(events.is_empty());
        tracker.tick(t0 + Duration::from_millis(200), true, &mut events);
        assert!(events.is_empty());
        tracker.on_button_change(RemoteButton::Ok, false, t0 + Duration::from_millis(250), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::Trigger { trigger: RemoteTrigger::tap(RemoteButton::Ok), repeat: false }]);
        events.clear();

        // Long press on OK (>= 420 ms) fires Hold once and suppresses Tap on release.
        let t1 = t0 + Duration::from_millis(300);
        tracker.on_button_change(RemoteButton::Ok, true, t1, true, false, &mut events);
        tracker.tick(t1 + Duration::from_millis(450), true, &mut events);
        assert_eq!(
            events,
            vec![RemoteEvent::Trigger { trigger: RemoteTrigger::hold(RemoteButton::Ok), repeat: false }]
        );
        events.clear();
        tracker.on_button_change(RemoteButton::Ok, false, t1 + Duration::from_millis(500), true, false, &mut events);
        assert!(events.is_empty(), "releasing after hold must not emit tap");

        // Hold Power toggles pocket-lock pause; while paused, OK is ignored.
        let t2 = t1 + Duration::from_millis(600);
        tracker.on_button_change(RemoteButton::Power, true, t2, true, false, &mut events);
        tracker.tick(t2 + Duration::from_millis(450), true, &mut events);
        assert_eq!(events, vec![RemoteEvent::PausedChanged(true)]);
        assert!(tracker.is_paused());
        events.clear();

        tracker.on_button_change(RemoteButton::Power, false, t2 + Duration::from_millis(500), true, false, &mut events);
        assert!(events.is_empty());

        tracker.on_button_change(RemoteButton::Ok, true, t2 + Duration::from_millis(550), true, false, &mut events);
        tracker.on_button_change(RemoteButton::Ok, false, t2 + Duration::from_millis(600), true, false, &mut events);
        assert!(events.is_empty(), "paused remote ignores non-power presses");

        // Hold Power again resumes.
        let t3 = t2 + Duration::from_millis(700);
        tracker.on_button_change(RemoteButton::Power, true, t3, true, false, &mut events);
        tracker.tick(t3 + Duration::from_millis(450), true, &mut events);
        assert_eq!(events, vec![RemoteEvent::PausedChanged(false)]);
        assert!(!tracker.is_paused());
    }

    #[test]
    fn mic_press_release_and_stuck_watchdog_work() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        tracker.on_button_change(RemoteButton::Mic, true, t0, true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicPressed]);
        events.clear();

        // Watchdog releases stuck BLE mic if key-up never arrives.
        tracker.tick(t0 + Duration::from_secs(31), true, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicReleased]);
        events.clear();

        // Late release after watchdog is a clean no-op.
        tracker.on_button_change(RemoteButton::Mic, false, t0 + Duration::from_secs(32), true, false, &mut events);
        assert!(events.is_empty());
    }

    #[test]
    fn background_power_wakes_only_when_enabled() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        tracker.on_button_change(RemoteButton::Power, true, t0, false, false, &mut events);
        assert!(events.is_empty());

        tracker.on_button_change(RemoteButton::Power, true, t0, false, true, &mut events);
        assert_eq!(events, vec![RemoteEvent::WakeApp]);
    }

    #[test]
    fn maps_xiaomi_hid_usages_and_identifies_device() {
        assert_eq!(map_hid_usage(0x07, 0x3E), Some(RemoteButton::Mic));
        assert_eq!(map_hid_usage(0x0C, 0x0223), Some(RemoteButton::Home));
        assert_eq!(map_hid_usage(0x0C, 0x0224), Some(RemoteButton::Back));
        assert_eq!(map_hid_usage(0x0C, 0x0041), Some(RemoteButton::Ok));
        assert_eq!(map_hid_usage(0x0C, 0x00E9), Some(RemoteButton::VolUp));
        assert_eq!(map_hid_usage(0x0C, 0x00EA), Some(RemoteButton::VolDown));
        assert_eq!(map_hid_usage(0x0C, 0x008D), Some(RemoteButton::Tv));

        assert!(is_supported_remote_device(XIAOMI_VENDOR_ID, XIAOMI_REMOTE_PID, "小米蓝牙语音遥控器", false));
        assert!(remote_has_ble_mic(XIAOMI_VENDOR_ID, XIAOMI_REMOTE_PID, "小米蓝牙语音遥控器"));
        assert!(!is_supported_remote_device(0x05AC, 0x0342, "Apple Internal Keyboard", true));
    }
}
