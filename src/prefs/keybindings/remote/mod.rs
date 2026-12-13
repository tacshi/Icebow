//! Native HID TV remote & BLE ATVV microphone backend (macOS `IOHIDManager` + `CoreBluetooth`).
//!
//! Tracks tap vs long-press hold gestures, D-pad repeat, walkie-talkie mic press/release with
//! stuck-key watchdog recovery, and pocket-lock pause (Hold Power).

#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use nsh_core::keymap::{Key, Keystroke};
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
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(260);
const REPEAT_INITIAL: Duration = Duration::from_millis(360);
const REPEAT_INTERVAL: Duration = Duration::from_millis(110);
/// Maximum press duration for a quick `Mic` tap to arm a hands-free double-tap.
const MIC_QUICK_TAP_MAX: Duration = Duration::from_millis(300);
/// Maximum gap after releasing a quick `Mic` tap for a second press to toggle hands-free dictation.
const MIC_DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(380);
/// Safety timeout releasing a stuck `Mic` press if a BLE remote drops its key-up report.
const MIC_WATCHDOG: Duration = Duration::from_secs(30);
/// Post-release grace window so trailing macOS `KeyUp` / `NX_SYSDEFINED` up events (and rapid taps)
/// arriving shortly after the raw HID release are also swallowed.
const SUPPRESS_RELEASE_GRACE: Duration = Duration::from_millis(180);
/// Maximum duration a held remote button suppresses its corresponding OS event (guards against a
/// dropped BLE key-up permanently suppressing a key).
const SUPPRESS_HOLD_WATCHDOG: Duration = Duration::from_secs(32);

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
    MicDoubleTapped,
    PausedChanged(bool),
    WakeApp,
}

/// Runtime control flags shared between the UI layer and the background HID/BLE remote threads.
pub(crate) struct RemoteControl {
    exclusive: AtomicBool,
    app_active: AtomicBool,
    wake_on_power: AtomicBool,
    paused: AtomicBool,
    suppressor: Mutex<EventSuppressor>,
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
            suppressor: Mutex::new(EventSuppressor::default()),
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test() -> Arc<Self> {
        Arc::new(Self {
            exclusive: AtomicBool::new(true),
            app_active: AtomicBool::new(true),
            wake_on_power: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            suppressor: Mutex::new(EventSuppressor::default()),
            #[cfg(target_os = "macos")]
            notify_reconfigure: Box::new(|| {}),
            #[cfg(target_os = "macos")]
            atvv: atvv_macos::AtvvClient::new(),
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
            if !self.should_seize() {
                self.clear_suppressor();
            }
            self.reconfigure();
        }
    }

    pub(crate) fn set_app_active(&self, active: bool) {
        if self.app_active.swap(active, Ordering::SeqCst) != active {
            if !self.should_seize() {
                self.clear_suppressor();
            }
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
            if !self.should_seize() {
                self.clear_suppressor();
            }
            self.reconfigure();
        }
    }

    pub(crate) fn record_hid_input(&self, usage_page: u32, usage: u32, pressed: bool, now: Instant) {
        if let Ok(mut sup) = self.suppressor.lock() {
            sup.on_hid_input(usage_page, usage, pressed, now);
        }
    }

    pub(crate) fn should_suppress_event(&self, event: SuppressedEvent, now: Instant) -> bool {
        self.should_seize() && self.suppressor.lock().map(|sup| sup.should_suppress(event, now)).unwrap_or(false)
    }

    /// Returns whether a keyboard keystroke arriving in the app UI matches a button currently
    /// held (or just released) on the native HID remote, preventing unseized BLE remotes from
    /// firing immediate keyDown tap shortcuts (like `Enter` -> `Allow`) before a long-press hold
    /// (`Hold OK` -> `Allow, always`) can register.
    pub(crate) fn should_suppress_keystroke(&self, stroke: Keystroke, now: Instant) -> bool {
        if !self.should_seize() {
            return false;
        }
        let candidates = keystroke_to_suppressed_events(stroke);
        if candidates.is_empty() {
            return false;
        }
        self.suppressor.lock().map(|sup| candidates.iter().any(|&ev| sup.should_suppress(ev, now))).unwrap_or(false)
    }

    pub(crate) fn prune_suppressor(&self, now: Instant) {
        if let Ok(mut sup) = self.suppressor.lock() {
            sup.prune(now);
        }
    }

    pub(crate) fn clear_suppressor(&self) {
        if let Ok(mut sup) = self.suppressor.lock() {
            sup.clear();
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

/// Whether a button waits for a brief double-tap window on tap release so double-tap gestures
/// can fire without delaying high-frequency navigation (`Up`/`Down`/`VolUp`/`VolDown`) or
/// safety-critical card decisions (`Ok`/`Back`).
fn supports_double_tap(button: RemoteButton) -> bool {
    matches!(button, RemoteButton::Menu | RemoteButton::Home | RemoteButton::Tv | RemoteButton::Right)
}

/// Stateful gesture recognizer for raw HID button press/release edges.
///
/// - `Up` / `Down`: fire tap immediately on press and auto-repeat while held.
/// - `VolUp` / `VolDown`: fire tap immediately on press (snappy channel flipping).
/// - `Mic`: emits `MicPressed` immediately and `MicReleased` on release (or after watchdog),
///   avoiding stuck-key hangs when a BLE remote misses its key-up report; two quick taps within
///   380 ms emit `MicDoubleTapped` for hands-free dictation.
/// - `Menu`, `Home`, `Tv`, `Right`: distinguish tap (< 420 ms, confirmed after 260 ms), double-tap
///   (second press within 260 ms), and long-press hold (>= 420 ms).
/// - `Ok`, `Back`, `Left`, `Power`: distinguish tap (< 420 ms on release) from long-press hold
///   (>= 420 ms); Hold `Power` toggles pocket-lock pause.
#[derive(Debug, Default)]
pub(crate) struct RemoteTracker {
    connected: Option<RemoteInfo>,
    held: HashMap<RemoteButton, HeldState>,
    pending_tap: Option<(RemoteButton, Instant)>,
    last_mic_tap_at: Option<Instant>,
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
            self.pending_tap = None;
            self.last_mic_tap_at = None;
        }
        out.push(RemoteEvent::PausedChanged(paused));
    }

    pub(crate) fn on_connected(&mut self, info: RemoteInfo, out: &mut Vec<RemoteEvent>) {
        if self.connected.as_ref() != Some(&info) {
            self.connected = Some(info.clone());
            self.held.clear();
            self.pending_tap = None;
            self.last_mic_tap_at = None;
            out.push(RemoteEvent::Connected(info));
        }
    }

    pub(crate) fn on_disconnected(&mut self, out: &mut Vec<RemoteEvent>) {
        if self.connected.take().is_some() {
            self.release_mic_if_held(out);
            self.held.clear();
            self.pending_tap = None;
            self.last_mic_tap_at = None;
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
                if button == RemoteButton::Mic {
                    self.release_mic_if_held(out);
                } else {
                    self.held.remove(&button);
                }
            }
            self.pending_tap = None;
            self.last_mic_tap_at = None;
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
            if let Some((pending_btn, deadline)) = self.pending_tap.take() {
                if pending_btn == button && now <= deadline {
                    self.last_mic_tap_at = None;
                    self.held.insert(button, HeldState { pressed_at: now, hold_fired: true, next_repeat: None });
                    out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::double_tap(button), repeat: false });
                    return;
                }
                out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(pending_btn), repeat: false });
            }
            if button != RemoteButton::Mic {
                self.last_mic_tap_at = None;
            }
            match button {
                RemoteButton::Mic => {
                    if self.last_mic_tap_at.take().is_some_and(|t| now.duration_since(t) <= MIC_DOUBLE_TAP_WINDOW) {
                        self.held.insert(button, HeldState { pressed_at: now, hold_fired: true, next_repeat: None });
                        out.push(RemoteEvent::MicDoubleTapped);
                    } else {
                        self.held.insert(button, HeldState { pressed_at: now, hold_fired: false, next_repeat: None });
                        out.push(RemoteEvent::MicPressed);
                    }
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
                    if !state.hold_fired {
                        if now.duration_since(state.pressed_at) <= MIC_QUICK_TAP_MAX {
                            self.last_mic_tap_at = Some(now);
                        } else {
                            self.last_mic_tap_at = None;
                        }
                        out.push(RemoteEvent::MicReleased);
                    }
                }
                RemoteButton::Up | RemoteButton::Down | RemoteButton::VolUp | RemoteButton::VolDown => {}
                RemoteButton::Power => {
                    if !state.hold_fired && !self.paused {
                        out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: false });
                    }
                }
                _ => {
                    if !state.hold_fired {
                        if supports_double_tap(button) {
                            self.pending_tap = Some((button, now + DOUBLE_TAP_WINDOW));
                        } else {
                            out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(button), repeat: false });
                        }
                    }
                }
            }
        }
    }

    /// Periodic tick (every ~40 ms) driving double-tap confirmation, long-press hold detection,
    /// D-pad repeat, and the mic stuck-key watchdog.
    pub(crate) fn tick(&mut self, now: Instant, app_active: bool, out: &mut Vec<RemoteEvent>) {
        if !app_active {
            self.release_mic_if_held(out);
            self.held.clear();
            self.pending_tap = None;
            self.last_mic_tap_at = None;
            return;
        }

        if let Some((btn, deadline)) = self.pending_tap
            && now >= deadline
        {
            self.pending_tap = None;
            out.push(RemoteEvent::Trigger { trigger: RemoteTrigger::tap(btn), repeat: false });
        }

        if self.last_mic_tap_at.is_some_and(|t| now.duration_since(t) > MIC_DOUBLE_TAP_WINDOW) {
            self.last_mic_tap_at = None;
        }

        let mut toggle_pause = false;
        let mut mic_expired = false;

        for (&button, state) in &mut self.held {
            match button {
                RemoteButton::Mic => {
                    if !state.hold_fired && now.duration_since(state.pressed_at) >= MIC_WATCHDOG {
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

        if mic_expired {
            self.release_mic_if_held(out);
        }

        if toggle_pause {
            self.paused = !self.paused;
            if self.paused {
                self.release_mic_if_held(out);
                self.pending_tap = None;
                self.last_mic_tap_at = None;
                // Keep Power in `held` with `hold_fired = true` until released so release doesn't tap.
                self.held.retain(|&b, _| b == RemoteButton::Power);
            }
            out.push(RemoteEvent::PausedChanged(self.paused));
        }
    }

    fn release_mic_if_held(&mut self, out: &mut Vec<RemoteEvent>) {
        if let Some(state) = self.held.remove(&RemoteButton::Mic)
            && !state.hold_fired
        {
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
        (0x07, 0x35 | 0x3A | 0x45 | 0xF2) => Some(RemoteButton::Tv), // Grave (`) (Xiaomi TV) / F1 / F12 / TV key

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

/// Resolves a friendly display name when a BLE HID remote leaves its `Product` string empty
/// (Xiaomi RC003 reports `Product = ""` and `ModelNumber = "RC003"` on macOS).
pub(crate) fn resolve_remote_name(
    vendor_id: u16,
    product_id: u16,
    product: Option<String>,
    model_number: Option<String>,
) -> String {
    if let Some(name) = product.filter(|s| !s.is_empty()) {
        return name;
    }
    if vendor_id == XIAOMI_VENDOR_ID {
        if let Some(model) = model_number.as_deref().filter(|s| !s.is_empty()) {
            return format!("Xiaomi Remote ({model})");
        }
        if product_id == XIAOMI_REMOTE_PID {
            return "Xiaomi Remote".to_owned();
        }
    }
    model_number.filter(|s| !s.is_empty()).unwrap_or_else(|| "TV Remote".to_owned())
}

/// An OS-level event produced by macOS's `AppleUserHIDEventDriver` from an unseized BLE HID TV
/// remote that Alton intercepts via `CGEventTap` while actively capturing the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SuppressedEvent {
    /// macOS virtual key code (`kCGKeyboardEventKeycode`), e.g. `0x60` (`F5`) or `0x24` (`Return`).
    KeyCode(u16),
    /// `NX_SYSDEFINED` `NX_SUBTYPE_AUX_CONTROL_BUTTONS` (subtype `8`) key type
    /// (`0` = SoundUp, `1` = SoundDown, `6` = Power, `7` = Mute, `16` = Play, `17` = Next,
    /// `18` = Previous, `25` = Menu).
    AuxKey(u32),
    /// `NX_SYSDEFINED` `NX_SUBTYPE_POWER_KEY` (`1`) or `NX_SUBTYPE_SLEEP_EVENT` (`11`).
    PowerSleep,
}

/// Maps a raw USB HID `(usage_page, usage)` report from a TV remote to the macOS `CGEvent`
/// keycode(s) / `NX_SYSDEFINED` system key(s) that macOS would emit if the device cannot be
/// kernel-seized (such as privileged BLE `IOHIDUserDevice` remotes).
pub(crate) fn hid_usage_to_suppressed_events(usage_page: u32, usage: u32) -> &'static [SuppressedEvent] {
    use SuppressedEvent::{AuxKey, KeyCode, PowerSleep};
    match (usage_page, usage) {
        // HID Keyboard/Keypad Page (0x07)
        (0x07, 0x28) => &[KeyCode(0x24)],                // Return (OK)
        (0x07, 0x29) => &[KeyCode(0x35)],                // Escape (Back)
        (0x07, 0x2A) => &[KeyCode(0x33)],                // Backspace / Delete (Back)
        (0x07, 0x35) => &[KeyCode(0x32)],                // Grave Accent / Tilde (`) (Xiaomi TV)
        (0x07, 0x3A) => &[KeyCode(0x7A)],                // F1
        (0x07, 0x3B) => &[KeyCode(0x78)],                // F2
        (0x07, 0x3C) => &[KeyCode(0x63)],                // F3
        (0x07, 0x3D) => &[KeyCode(0x76)],                // F4
        (0x07, 0x3E) => &[KeyCode(0x60)],                // F5 (Xiaomi Mic)
        (0x07, 0x45) => &[KeyCode(0x6F)],                // F12
        (0x07, 0x4A) => &[KeyCode(0x73)],                // Home
        (0x07, 0x4F) => &[KeyCode(0x7C)],                // RightArrow
        (0x07, 0x50) => &[KeyCode(0x7B)],                // LeftArrow
        (0x07, 0x51) => &[KeyCode(0x7D)],                // DownArrow
        (0x07, 0x52) => &[KeyCode(0x7E)],                // UpArrow
        (0x07, 0x58) => &[KeyCode(0x4C)],                // Keypad Enter (OK)
        (0x07, 0x65) => &[KeyCode(0x6E)],                // Application / Menu
        (0x07, 0x66) => &[AuxKey(6), PowerSleep],        // Keyboard Power
        (0x07, 0x77) => &[KeyCode(0x24), KeyCode(0x4C)], // Select (OK)
        (0x07, 0x7F) => &[AuxKey(7), KeyCode(0x4A)],     // Keyboard Mute
        (0x07, 0x80) => &[AuxKey(0), KeyCode(0x48)],     // Keyboard Volume Up
        (0x07, 0x81) => &[AuxKey(1), KeyCode(0x49)],     // Keyboard Volume Down
        (0x07, 0xF1) => &[KeyCode(0x35), KeyCode(0x33)], // Android Back

        // HID Consumer Control Page (0x0C)
        (0x0C, 0x0030 | 0x0032) => &[AuxKey(6), PowerSleep], // Power / Sleep
        (0x0C, 0x0040) => &[AuxKey(25)],                     // Menu
        (0x0C, 0x0041) => &[KeyCode(0x24)],                  // Menu Pick
        (0x0C, 0x0042) => &[KeyCode(0x7E)],                  // Menu Up
        (0x0C, 0x0043) => &[KeyCode(0x7D)],                  // Menu Down
        (0x0C, 0x0044) => &[KeyCode(0x7B)],                  // Menu Left
        (0x0C, 0x0045) => &[KeyCode(0x7C)],                  // Menu Right
        (0x0C, 0x0046 | 0x0224) => &[KeyCode(0x35), KeyCode(0x33)], // Menu Escape / AC Back
        (0x0C, 0x00B5) => &[AuxKey(17)],                     // Scan Next Track
        (0x0C, 0x00B6) => &[AuxKey(18)],                     // Scan Previous Track
        (0x0C, 0x00CD) => &[AuxKey(16)],                     // Play/Pause
        (0x0C, 0x00E2) => &[AuxKey(7), KeyCode(0x4A)],       // Mute
        (0x0C, 0x00E9) => &[AuxKey(0), KeyCode(0x48)],       // Volume Increment
        (0x0C, 0x00EA) => &[AuxKey(1), KeyCode(0x49)],       // Volume Decrement
        (0x0C, 0x0223) => &[KeyCode(0x73)],                  // AC Home

        // HID Generic Desktop Page (0x01)
        (0x01, 0x0081..=0x0083) => &[AuxKey(6), PowerSleep], // System Power / Sleep / Wake
        (0x01, 0x0090) => &[KeyCode(0x7E)],
        (0x01, 0x0091) => &[KeyCode(0x7D)],
        (0x01, 0x0092) => &[KeyCode(0x7C)],
        (0x01, 0x0093) => &[KeyCode(0x7B)],

        _ => &[],
    }
}

/// Maps an unmodified NSH [`Keystroke`] back to the [`SuppressedEvent`] keycode(s) emitted by a
/// TV remote's HID keyboard interface so app-level key dispatch ignores leaked remote keystrokes
/// even when macOS Accessibility (`CGEventTap`) is unavailable.
pub(crate) fn keystroke_to_suppressed_events(stroke: Keystroke) -> &'static [SuppressedEvent] {
    let m = stroke.modifiers;
    if m.cmd || m.ctrl || m.alt || m.shift || m.alt_graph {
        return &[];
    }
    use SuppressedEvent::KeyCode;
    match stroke.key {
        Key::Enter => &[KeyCode(0x24), KeyCode(0x4C)],
        Key::Escape => &[KeyCode(0x35)],
        Key::Backspace => &[KeyCode(0x33)],
        Key::Char('`') => &[KeyCode(0x32)],
        Key::Home => &[KeyCode(0x73)],
        Key::Up => &[KeyCode(0x7E)],
        Key::Down => &[KeyCode(0x7D)],
        Key::Left => &[KeyCode(0x7B)],
        Key::Right => &[KeyCode(0x7C)],
        Key::F(1) => &[KeyCode(0x7A)],
        Key::F(2) => &[KeyCode(0x78)],
        Key::F(3) => &[KeyCode(0x63)],
        Key::F(4) => &[KeyCode(0x76)],
        Key::F(5) => &[KeyCode(0x60)],
        Key::F(12) => &[KeyCode(0x6F)],
        _ => &[],
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct SuppressEntry {
    held_since: Option<Instant>,
    grace_until: Option<Instant>,
}

/// Correlates raw HID press/release edges from the TV remote with downstream OS events so a
/// `CGEventTap` swallows ONLY events that came from the remote while leaving the user's real
/// keyboard and media keys untouched.
#[derive(Debug, Default)]
pub(crate) struct EventSuppressor {
    active: HashMap<SuppressedEvent, SuppressEntry>,
}

impl EventSuppressor {
    pub(crate) fn on_hid_input(&mut self, usage_page: u32, usage: u32, pressed: bool, now: Instant) {
        let targets = hid_usage_to_suppressed_events(usage_page, usage);
        if targets.is_empty() {
            return;
        }
        for &target in targets {
            let entry = self.active.entry(target).or_default();
            if pressed {
                entry.held_since = Some(now);
                entry.grace_until = Some(now + SUPPRESS_RELEASE_GRACE);
            } else {
                entry.held_since = None;
                entry.grace_until = Some(now + SUPPRESS_RELEASE_GRACE);
            }
        }
    }

    pub(crate) fn should_suppress(&self, event: SuppressedEvent, now: Instant) -> bool {
        let Some(entry) = self.active.get(&event) else {
            return false;
        };
        if let Some(since) = entry.held_since
            && now.duration_since(since) <= SUPPRESS_HOLD_WATCHDOG
        {
            return true;
        }
        entry.grace_until.is_some_and(|until| now <= until)
    }

    pub(crate) fn prune(&mut self, now: Instant) {
        self.active.retain(|_, entry| {
            let held_alive = entry.held_since.is_some_and(|since| now.duration_since(since) <= SUPPRESS_HOLD_WATCHDOG);
            let grace_alive = entry.grace_until.is_some_and(|until| now <= until);
            held_alive || grace_alive
        });
    }

    pub(crate) fn clear(&mut self) {
        self.active.clear();
    }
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
    fn distinguishes_single_tap_double_tap_and_hold_on_double_tap_buttons() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        // Single tap on Menu waits briefly (260 ms) for a possible second tap, then emits Tap.
        tracker.on_button_change(RemoteButton::Menu, true, t0, true, false, &mut events);
        tracker.on_button_change(RemoteButton::Menu, false, t0 + Duration::from_millis(80), true, false, &mut events);
        assert!(events.is_empty(), "single tap waits for double-tap window");
        tracker.tick(t0 + Duration::from_millis(200), true, &mut events);
        assert!(events.is_empty());
        tracker.tick(t0 + Duration::from_millis(350), true, &mut events);
        assert_eq!(
            events,
            vec![RemoteEvent::Trigger { trigger: RemoteTrigger::tap(RemoteButton::Menu), repeat: false }]
        );
        events.clear();

        // Double tap on Menu fires DoubleTap immediately on the second press and suppresses release/hold.
        let t1 = t0 + Duration::from_millis(500);
        tracker.on_button_change(RemoteButton::Menu, true, t1, true, false, &mut events);
        tracker.on_button_change(RemoteButton::Menu, false, t1 + Duration::from_millis(60), true, false, &mut events);
        tracker.on_button_change(RemoteButton::Menu, true, t1 + Duration::from_millis(180), true, false, &mut events);
        assert_eq!(
            events,
            vec![RemoteEvent::Trigger { trigger: RemoteTrigger::double_tap(RemoteButton::Menu), repeat: false }]
        );
        events.clear();
        tracker.tick(t1 + Duration::from_millis(700), true, &mut events);
        tracker.on_button_change(RemoteButton::Menu, false, t1 + Duration::from_millis(720), true, false, &mut events);
        assert!(events.is_empty(), "releasing or holding after double-tap must not emit tap or hold");

        // Pressing a different button while a tap is pending flushes the pending tap immediately.
        let t2 = t1 + Duration::from_millis(900);
        tracker.on_button_change(RemoteButton::Right, true, t2, true, false, &mut events);
        tracker.on_button_change(RemoteButton::Right, false, t2 + Duration::from_millis(50), true, false, &mut events);
        tracker.on_button_change(RemoteButton::Ok, true, t2 + Duration::from_millis(100), true, false, &mut events);
        assert_eq!(
            events,
            vec![RemoteEvent::Trigger { trigger: RemoteTrigger::tap(RemoteButton::Right), repeat: false }]
        );
        events.clear();
        tracker.on_button_change(RemoteButton::Ok, false, t2 + Duration::from_millis(160), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::Trigger { trigger: RemoteTrigger::tap(RemoteButton::Ok), repeat: false }]);
    }

    #[test]
    fn mic_double_tap_triggers_hands_free_without_emitting_release_or_watchdog() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

        // First quick tap (< 300 ms).
        tracker.on_button_change(RemoteButton::Mic, true, t0, true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicPressed]);
        events.clear();
        tracker.on_button_change(RemoteButton::Mic, false, t0 + Duration::from_millis(90), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicReleased]);
        events.clear();

        // Second quick press within 380 ms triggers hands-free MicDoubleTapped; releasing it does not emit MicReleased.
        tracker.on_button_change(RemoteButton::Mic, true, t0 + Duration::from_millis(220), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicDoubleTapped]);
        events.clear();
        tracker.on_button_change(RemoteButton::Mic, false, t0 + Duration::from_millis(300), true, false, &mut events);
        assert!(events.is_empty());

        // Long hold (> 300 ms) does not arm a double-tap for a follow-up press.
        let t1 = t0 + Duration::from_secs(2);
        tracker.on_button_change(RemoteButton::Mic, true, t1, true, false, &mut events);
        tracker.on_button_change(RemoteButton::Mic, false, t1 + Duration::from_millis(500), true, false, &mut events);
        events.clear();
        tracker.on_button_change(RemoteButton::Mic, true, t1 + Duration::from_millis(620), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicPressed]);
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
        assert_eq!(map_hid_usage(0x07, 0x35), Some(RemoteButton::Tv));
        assert_eq!(hid_usage_to_suppressed_events(0x07, 0x35), &[SuppressedEvent::KeyCode(0x32)]);

        assert!(is_supported_remote_device(XIAOMI_VENDOR_ID, XIAOMI_REMOTE_PID, "小米蓝牙语音遥控器", false));
        assert!(remote_has_ble_mic(XIAOMI_VENDOR_ID, XIAOMI_REMOTE_PID, "小米蓝牙语音遥控器"));
        assert!(!is_supported_remote_device(0x05AC, 0x0342, "Apple Internal Keyboard", true));
        assert_eq!(
            resolve_remote_name(XIAOMI_VENDOR_ID, XIAOMI_REMOTE_PID, None, Some("RC003".to_owned())),
            "Xiaomi Remote (RC003)"
        );
    }

    #[test]
    fn suppressor_blocks_remote_volume_mic_and_power_without_affecting_keyboard() {
        let mut sup = EventSuppressor::default();
        let t0 = Instant::now();

        // Unrelated keyboard events are never suppressed.
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(0), t0));
        assert!(!sup.should_suppress(SuppressedEvent::KeyCode(0x60), t0));

        // Pressing VolUp on Xiaomi remote (0x07:0x80) suppresses NX_KEYTYPE_SOUND_UP (0) while held
        // and during the brief release grace window, but NOT VolDown (1).
        sup.on_hid_input(0x07, 0x80, true, t0);
        assert!(sup.should_suppress(SuppressedEvent::AuxKey(0), t0 + Duration::from_millis(10)));
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(1), t0 + Duration::from_millis(10)));

        let t_rel = t0 + Duration::from_millis(60);
        sup.on_hid_input(0x07, 0x80, false, t_rel);
        assert!(sup.should_suppress(SuppressedEvent::AuxKey(0), t_rel + Duration::from_millis(50)));
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(0), t_rel + Duration::from_millis(250)));

        // Holding Mic (F5 = 0x07:0x3E) suppresses kVK_F5 (0x60) for the full hold, capped by watchdog.
        sup.on_hid_input(0x07, 0x3E, true, t0);
        assert!(sup.should_suppress(SuppressedEvent::KeyCode(0x60), t0 + Duration::from_secs(15)));
        assert!(!sup.should_suppress(SuppressedEvent::KeyCode(0x60), t0 + Duration::from_secs(33)));

        // Power suppresses both AuxKey(6) and PowerSleep; clear() releases immediately.
        sup.on_hid_input(0x07, 0x66, true, t0);
        assert!(sup.should_suppress(SuppressedEvent::AuxKey(6), t0 + Duration::from_millis(5)));
        assert!(sup.should_suppress(SuppressedEvent::PowerSleep, t0 + Duration::from_millis(5)));
        sup.clear();
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(6), t0 + Duration::from_millis(5)));
        assert!(!sup.should_suppress(SuppressedEvent::PowerSleep, t0 + Duration::from_millis(5)));
    }
}
