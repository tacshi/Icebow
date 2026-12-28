//! Native HID TV remote & BLE ATVV microphone backend (macOS `IOHIDManager` + `CoreBluetooth`,
//! Windows raw input + WinRT GATT).
//!
//! Tracks tap vs double-tap vs long-press hold gestures, D-pad repeat, walkie-talkie mic
//! press/release with stuck-key watchdog recovery, OS event suppression for unseized BLE remotes,
//! and pocket-lock pause (Hold Power).

#![cfg_attr(not(any(target_os = "macos", target_os = "windows")), allow(dead_code))]

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use web_time::Instant;

use tokio::sync::mpsc::UnboundedReceiver;

pub mod adpcm;
mod atvv;
#[cfg(target_os = "macos")]
mod atvv_macos;
#[cfg(target_os = "windows")]
mod atvv_windows;
#[cfg(target_os = "macos")]
mod hid_macos;
#[cfg(target_os = "windows")]
mod hid_windows;
mod trigger;

#[cfg(target_os = "macos")]
use atvv_macos::AtvvClient;
#[cfg(target_os = "windows")]
use atvv_windows::AtvvClient;

pub use trigger::{RemoteButton, RemoteGesture, RemoteTrigger};

/// Xiaomi Communications Co., Ltd. Bluetooth/USB Vendor ID.
pub const XIAOMI_VENDOR_ID: u16 = 0x2717;
/// Xiaomi Bluetooth Voice Remote 2 Pro / RC003 Product ID.
pub const XIAOMI_REMOTE_PID: u16 = 0x32B8;

const HOLD_THRESHOLD: Duration = Duration::from_millis(420);
const DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(260);
const REPEAT_INITIAL: Duration = Duration::from_millis(360);
const REPEAT_INTERVAL: Duration = Duration::from_millis(110);
const MIC_QUICK_TAP_MAX: Duration = Duration::from_millis(300);
const MIC_DOUBLE_TAP_WINDOW: Duration = Duration::from_millis(380);
const MIC_WATCHDOG: Duration = Duration::from_secs(30);
const SUPPRESS_RELEASE_GRACE: Duration = Duration::from_millis(180);
const SUPPRESS_HOLD_WATCHDOG: Duration = Duration::from_secs(32);

/// Metadata about the currently connected native HID TV remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInfo {
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub has_mic: bool,
}

impl RemoteInfo {
    /// Whether this remote's Back and Volume buttons never reach an app. Windows has no key for the
    /// codes Xiaomi's remotes send for them, and drops them.
    pub fn loses_back_and_volume(&self) -> bool {
        cfg!(target_os = "windows") && self.vendor_id == XIAOMI_VENDOR_ID
    }
}

/// High-level events emitted by the native HID remote listener into the UI loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteEvent {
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
pub struct RemoteControl {
    exclusive: AtomicBool,
    app_active: AtomicBool,
    wake_on_power: AtomicBool,
    paused: AtomicBool,
    stopped: AtomicBool,
    suppressor: Mutex<EventSuppressor>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    notify_reconfigure: Box<dyn Fn() + Send + Sync>,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    atvv: Arc<AtvvClient>,
}

impl RemoteControl {
    /// Creates an in-memory `RemoteControl` with no backing hardware thread (for tests or
    /// platforms without a listener).
    pub fn noop() -> Arc<Self> {
        Arc::new(Self {
            exclusive: AtomicBool::new(true),
            app_active: AtomicBool::new(true),
            wake_on_power: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            suppressor: Mutex::new(EventSuppressor::default()),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            notify_reconfigure: Box::new(|| {}),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            atvv: AtvvClient::new(),
        })
    }

    pub fn exclusive(&self) -> bool {
        self.exclusive.load(Ordering::Relaxed)
    }

    pub fn app_active(&self) -> bool {
        self.app_active.load(Ordering::Relaxed)
    }

    pub fn wake_on_power(&self) -> bool {
        self.wake_on_power.load(Ordering::Relaxed)
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub fn should_seize(&self) -> bool {
        !self.is_stopped() && self.exclusive() && self.app_active() && !self.paused()
    }

    /// Signals the background HID/BLE listener to release all devices, disable any event tap,
    /// stop BLE audio, and exit cleanly.
    pub fn stop(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.stop_ble_mic();
            self.clear_suppressor();
            self.reconfigure();
        }
    }

    pub fn set_exclusive(&self, on: bool) {
        if self.exclusive.swap(on, Ordering::SeqCst) != on {
            if !self.should_seize() {
                self.clear_suppressor();
            }
            self.reconfigure();
        }
    }

    pub fn set_app_active(&self, active: bool) {
        if self.app_active.swap(active, Ordering::SeqCst) != active {
            if !self.should_seize() {
                self.clear_suppressor();
            }
            self.reconfigure();
        }
    }

    pub fn set_wake_on_power(&self, wake: bool) {
        if self.wake_on_power.swap(wake, Ordering::SeqCst) != wake {
            self.reconfigure();
        }
    }

    pub fn set_paused(&self, paused: bool) {
        if self.paused.swap(paused, Ordering::SeqCst) != paused {
            if !self.should_seize() {
                self.clear_suppressor();
            }
            self.reconfigure();
        }
    }

    pub fn record_hid_input(&self, usage_page: u32, usage: u32, pressed: bool, now: Instant) {
        if let Ok(mut sup) = self.suppressor.lock() {
            sup.on_hid_input(usage_page, usage, pressed, now);
        }
    }

    pub fn should_suppress_event(&self, event: SuppressedEvent, now: Instant) -> bool {
        self.should_seize() && self.suppressor.lock().map(|sup| sup.should_suppress(event, now)).unwrap_or(false)
    }

    /// Returns whether any candidate OS event matches a button currently held (or just released)
    /// on the native HID remote.
    pub fn should_suppress_any(&self, candidates: &[SuppressedEvent], now: Instant) -> bool {
        if candidates.is_empty() || !self.should_seize() {
            return false;
        }
        self.suppressor.lock().map(|sup| candidates.iter().any(|&ev| sup.should_suppress(ev, now))).unwrap_or(false)
    }

    pub fn prune_suppressor(&self, now: Instant) {
        if let Ok(mut sup) = self.suppressor.lock() {
            sup.prune(now);
        }
    }

    pub fn clear_suppressor(&self) {
        if let Ok(mut sup) = self.suppressor.lock() {
            sup.clear();
        }
    }

    fn reconfigure(&self) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        (self.notify_reconfigure)();
    }

    /// Starts streaming decoded 16 kHz mono `f32` PCM from the connected BLE ATVV remote mic.
    /// Returns `None` if BLE mic streaming is unavailable on this platform or remote.
    pub fn start_ble_mic(&self) -> Option<UnboundedReceiver<Vec<f32>>> {
        if self.is_stopped() {
            return None;
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            self.atvv.start_stream()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }

    /// Stops any active BLE ATVV remote mic stream and sends `MIC_CLOSE` so the remote exits voice
    /// mode cleanly.
    pub fn stop_ble_mic(&self) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            self.atvv.stop_stream();
        }
    }
}

/// Starts the native desktop HID TV remote listener when supported (macOS and Windows).
///
/// On Windows, call it from the thread that runs the app's message loop: that is the queue the
/// remote's own keystrokes are kept out of.
pub fn start(exclusive: bool, wake_on_power: bool) -> Option<(UnboundedReceiver<RemoteEvent>, Arc<RemoteControl>)> {
    #[cfg(target_os = "macos")]
    {
        hid_macos::start(exclusive, wake_on_power)
    }
    #[cfg(target_os = "windows")]
    {
        hid_windows::start(exclusive, wake_on_power)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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

fn supports_double_tap(button: RemoteButton) -> bool {
    matches!(button, RemoteButton::Menu | RemoteButton::Home | RemoteButton::Tv | RemoteButton::Right)
}

/// Stateful gesture recognizer for raw HID button press/release edges.
#[derive(Debug, Default)]
pub struct RemoteTracker {
    connected: Option<RemoteInfo>,
    held: HashMap<RemoteButton, HeldState>,
    pending_tap: Option<(RemoteButton, Instant)>,
    last_mic_tap_at: Option<Instant>,
    paused: bool,
}

impl RemoteTracker {
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn set_paused(&mut self, paused: bool, out: &mut Vec<RemoteEvent>) {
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

    pub fn on_connected(&mut self, info: RemoteInfo, out: &mut Vec<RemoteEvent>) {
        if self.connected.as_ref() != Some(&info) {
            self.connected = Some(info.clone());
            self.held.clear();
            self.pending_tap = None;
            self.last_mic_tap_at = None;
            out.push(RemoteEvent::Connected(info));
        }
    }

    pub fn on_disconnected(&mut self, out: &mut Vec<RemoteEvent>) {
        if self.connected.take().is_some() {
            self.release_mic_if_held(out);
            self.held.clear();
            self.pending_tap = None;
            self.last_mic_tap_at = None;
            out.push(RemoteEvent::Disconnected);
        }
    }

    pub fn on_button_change(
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
    pub fn tick(&mut self, now: Instant, app_active: bool, out: &mut Vec<RemoteEvent>) {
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
                self.held.retain(|&b, _| b == RemoteButton::Power);
            }
            out.push(RemoteEvent::PausedChanged(self.paused));
        }
    }

    /// Returns the earliest instant at which [`Self::tick`] can produce an event, or `None` when
    /// no gesture, repeat, pending tap, or mic watchdog is active (allowing the HID run loop to
    /// sleep with zero timer wakeups while idle).
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut consider = |t: Instant| {
            earliest = Some(match earliest {
                Some(cur) => cur.min(t),
                None => t,
            });
        };
        if let Some((_, deadline)) = self.pending_tap {
            consider(deadline);
        }
        if let Some(last_mic) = self.last_mic_tap_at {
            consider(last_mic + MIC_DOUBLE_TAP_WINDOW);
        }
        for (&button, state) in &self.held {
            match button {
                RemoteButton::Mic => {
                    if !state.hold_fired {
                        consider(state.pressed_at + MIC_WATCHDOG);
                    }
                }
                RemoteButton::Up | RemoteButton::Down => {
                    if let Some(next_at) = state.next_repeat {
                        consider(next_at);
                    }
                }
                RemoteButton::VolUp | RemoteButton::VolDown => {}
                _ => {
                    if !state.hold_fired {
                        consider(state.pressed_at + HOLD_THRESHOLD);
                    }
                }
            }
        }
        earliest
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
pub fn map_hid_usage(usage_page: u32, usage: u32) -> Option<RemoteButton> {
    match (usage_page, usage) {
        // HID Keyboard/Keypad Page (0x07)
        (0x07, 0x28 | 0x58 | 0x77) => Some(RemoteButton::Ok),
        (0x07, 0x29 | 0x2A | 0xF1) => Some(RemoteButton::Back),
        (0x07, 0x3E) => Some(RemoteButton::Mic),
        (0x07, 0x4A) => Some(RemoteButton::Home),
        (0x07, 0x4F) => Some(RemoteButton::Right),
        (0x07, 0x50) => Some(RemoteButton::Left),
        (0x07, 0x51) => Some(RemoteButton::Down),
        (0x07, 0x52) => Some(RemoteButton::Up),
        (0x07, 0x65 | 0x76) => Some(RemoteButton::Menu),
        (0x07, 0x66) => Some(RemoteButton::Power),
        (0x07, 0x80) => Some(RemoteButton::VolUp),
        (0x07, 0x81) => Some(RemoteButton::VolDown),
        (0x07, 0x35 | 0x3A | 0x45 | 0xF2) => Some(RemoteButton::Tv),

        // HID Consumer Control Page (0x0C)
        (0x0C, 0x0030 | 0x0032) => Some(RemoteButton::Power),
        (0x0C, 0x0040) => Some(RemoteButton::Menu),
        (0x0C, 0x0041) => Some(RemoteButton::Ok),
        (0x0C, 0x0042) => Some(RemoteButton::Up),
        (0x0C, 0x0043) => Some(RemoteButton::Down),
        (0x0C, 0x0044) => Some(RemoteButton::Left),
        (0x0C, 0x0045) => Some(RemoteButton::Right),
        (0x0C, 0x0046 | 0x0224) => Some(RemoteButton::Back),
        (0x0C, 0x00CF | 0x0221) => Some(RemoteButton::Mic),
        (0x0C, 0x0223) => Some(RemoteButton::Home),
        (0x0C, 0x00E9 | 0x009C) => Some(RemoteButton::VolUp),
        (0x0C, 0x00EA | 0x009D) => Some(RemoteButton::VolDown),
        (0x0C, 0x0089 | 0x008D | 0x0094 | 0x0189) => Some(RemoteButton::Tv),

        // HID Generic Desktop Page (0x01)
        (0x01, 0x0081..=0x0083) => Some(RemoteButton::Power),
        (0x01, 0x0090) => Some(RemoteButton::Up),
        (0x01, 0x0091) => Some(RemoteButton::Down),
        (0x01, 0x0092) => Some(RemoteButton::Right),
        (0x01, 0x0093) => Some(RemoteButton::Left),

        _ => None,
    }
}

/// Returns whether a HID device looks like a supported TV remote (Xiaomi `0x2717` voice remotes
/// and named Bluetooth/USB TV remotes, never matching Apple built-in keyboards/mice).
pub fn is_supported_remote_device(vendor_id: u16, product_id: u16, name: &str, built_in: bool) -> bool {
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
pub fn remote_has_ble_mic(vendor_id: u16, product_id: u16, name: &str) -> bool {
    (vendor_id == XIAOMI_VENDOR_ID && product_id == XIAOMI_REMOTE_PID)
        || (vendor_id == XIAOMI_VENDOR_ID && (name.contains("语音") || name.to_ascii_lowercase().contains("voice")))
}

/// Resolves a friendly display name when a BLE HID remote leaves its `Product` string empty
/// (Xiaomi RC003 reports `Product = ""` and `ModelNumber = "RC003"` on macOS).
pub fn resolve_remote_name(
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
/// remote that Icebow intercepts via `CGEventTap` while actively capturing the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SuppressedEvent {
    KeyCode(u16),
    AuxKey(u32),
    PowerSleep,
}

/// Maps a raw USB HID `(usage_page, usage)` report from a TV remote to the macOS `CGEvent`
/// keycode(s) / `NX_SYSDEFINED` system key(s) that macOS would emit if the device cannot be
/// kernel-seized.
pub fn hid_usage_to_suppressed_events(usage_page: u32, usage: u32) -> &'static [SuppressedEvent] {
    use SuppressedEvent::{AuxKey, KeyCode, PowerSleep};
    match (usage_page, usage) {
        (0x07, 0x28) => &[KeyCode(0x24)],
        (0x07, 0x29) => &[KeyCode(0x35)],
        (0x07, 0x2A) => &[KeyCode(0x33)],
        (0x07, 0x35) => &[KeyCode(0x32)],
        (0x07, 0x3A) => &[KeyCode(0x7A)],
        (0x07, 0x3B) => &[KeyCode(0x78)],
        (0x07, 0x3C) => &[KeyCode(0x63)],
        (0x07, 0x3D) => &[KeyCode(0x76)],
        (0x07, 0x3E) => &[KeyCode(0x60)],
        (0x07, 0x45) => &[KeyCode(0x6F)],
        (0x07, 0x4A) => &[KeyCode(0x73)],
        (0x07, 0x4F) => &[KeyCode(0x7C)],
        (0x07, 0x50) => &[KeyCode(0x7B)],
        (0x07, 0x51) => &[KeyCode(0x7D)],
        (0x07, 0x52) => &[KeyCode(0x7E)],
        (0x07, 0x58) => &[KeyCode(0x4C)],
        (0x07, 0x65) => &[KeyCode(0x6E)],
        (0x07, 0x66) => &[AuxKey(6), PowerSleep],
        (0x07, 0x77) => &[KeyCode(0x24), KeyCode(0x4C)],
        (0x07, 0x7F) => &[AuxKey(7), KeyCode(0x4A)],
        (0x07, 0x80) => &[AuxKey(0), KeyCode(0x48)],
        (0x07, 0x81) => &[AuxKey(1), KeyCode(0x49)],
        (0x07, 0xF1) => &[KeyCode(0x35), KeyCode(0x33)],

        (0x0C, 0x0030 | 0x0032) => &[AuxKey(6), PowerSleep],
        (0x0C, 0x0040) => &[AuxKey(25)],
        (0x0C, 0x0041) => &[KeyCode(0x24)],
        (0x0C, 0x0042) => &[KeyCode(0x7E)],
        (0x0C, 0x0043) => &[KeyCode(0x7D)],
        (0x0C, 0x0044) => &[KeyCode(0x7B)],
        (0x0C, 0x0045) => &[KeyCode(0x7C)],
        (0x0C, 0x0046 | 0x0224) => &[KeyCode(0x35), KeyCode(0x33)],
        (0x0C, 0x00B5) => &[AuxKey(17)],
        (0x0C, 0x00B6) => &[AuxKey(18)],
        (0x0C, 0x00CD) => &[AuxKey(16)],
        (0x0C, 0x00E2) => &[AuxKey(7), KeyCode(0x4A)],
        (0x0C, 0x00E9) => &[AuxKey(0), KeyCode(0x48)],
        (0x0C, 0x00EA) => &[AuxKey(1), KeyCode(0x49)],
        (0x0C, 0x0223) => &[KeyCode(0x73)],

        (0x01, 0x0081..=0x0083) => &[AuxKey(6), PowerSleep],
        (0x01, 0x0090) => &[KeyCode(0x7E)],
        (0x01, 0x0091) => &[KeyCode(0x7D)],
        (0x01, 0x0092) => &[KeyCode(0x7C)],
        (0x01, 0x0093) => &[KeyCode(0x7B)],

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
pub struct EventSuppressor {
    active: HashMap<SuppressedEvent, SuppressEntry>,
}

impl EventSuppressor {
    pub fn on_hid_input(&mut self, usage_page: u32, usage: u32, pressed: bool, now: Instant) {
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

    pub fn should_suppress(&self, event: SuppressedEvent, now: Instant) -> bool {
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

    pub fn prune(&mut self, now: Instant) {
        self.active.retain(|_, entry| {
            let held_alive = entry.held_since.is_some_and(|since| now.duration_since(since) <= SUPPRESS_HOLD_WATCHDOG);
            let grace_alive = entry.grace_until.is_some_and(|until| now <= until);
            held_alive || grace_alive
        });
    }

    pub fn clear(&mut self) {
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

        tracker.on_button_change(RemoteButton::Ok, true, t0, true, false, &mut events);
        assert!(events.is_empty());
        tracker.tick(t0 + Duration::from_millis(200), true, &mut events);
        assert!(events.is_empty());
        tracker.on_button_change(RemoteButton::Ok, false, t0 + Duration::from_millis(250), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::Trigger { trigger: RemoteTrigger::tap(RemoteButton::Ok), repeat: false }]);
        events.clear();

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

        tracker.tick(t0 + Duration::from_secs(31), true, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicReleased]);
        events.clear();

        tracker.on_button_change(RemoteButton::Mic, false, t0 + Duration::from_secs(32), true, false, &mut events);
        assert!(events.is_empty());
    }

    #[test]
    fn distinguishes_single_tap_double_tap_and_hold_on_double_tap_buttons() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();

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

        tracker.on_button_change(RemoteButton::Mic, true, t0, true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicPressed]);
        events.clear();
        tracker.on_button_change(RemoteButton::Mic, false, t0 + Duration::from_millis(90), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicReleased]);
        events.clear();

        tracker.on_button_change(RemoteButton::Mic, true, t0 + Duration::from_millis(220), true, false, &mut events);
        assert_eq!(events, vec![RemoteEvent::MicDoubleTapped]);
        events.clear();
        tracker.on_button_change(RemoteButton::Mic, false, t0 + Duration::from_millis(300), true, false, &mut events);
        assert!(events.is_empty());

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

        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(0), t0));
        assert!(!sup.should_suppress(SuppressedEvent::KeyCode(0x60), t0));

        sup.on_hid_input(0x07, 0x80, true, t0);
        assert!(sup.should_suppress(SuppressedEvent::AuxKey(0), t0 + Duration::from_millis(10)));
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(1), t0 + Duration::from_millis(10)));

        let t_rel = t0 + Duration::from_millis(60);
        sup.on_hid_input(0x07, 0x80, false, t_rel);
        assert!(sup.should_suppress(SuppressedEvent::AuxKey(0), t_rel + Duration::from_millis(50)));
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(0), t_rel + Duration::from_millis(250)));

        sup.on_hid_input(0x07, 0x3E, true, t0);
        assert!(sup.should_suppress(SuppressedEvent::KeyCode(0x60), t0 + Duration::from_secs(15)));
        assert!(!sup.should_suppress(SuppressedEvent::KeyCode(0x60), t0 + Duration::from_secs(33)));

        sup.on_hid_input(0x07, 0x66, true, t0);
        assert!(sup.should_suppress(SuppressedEvent::AuxKey(6), t0 + Duration::from_millis(5)));
        assert!(sup.should_suppress(SuppressedEvent::PowerSleep, t0 + Duration::from_millis(5)));
        sup.clear();
        assert!(!sup.should_suppress(SuppressedEvent::AuxKey(6), t0 + Duration::from_millis(5)));
        assert!(!sup.should_suppress(SuppressedEvent::PowerSleep, t0 + Duration::from_millis(5)));
    }

    #[test]
    fn stop_disables_seizing_and_clears_suppressor() {
        let ctrl = RemoteControl::noop();
        let now = Instant::now();
        ctrl.record_hid_input(0x07, 0x28, true, now);
        assert!(ctrl.should_suppress_any(&[SuppressedEvent::KeyCode(0x24)], now));
        ctrl.stop();
        assert!(ctrl.is_stopped());
        assert!(!ctrl.should_seize());
        assert!(!ctrl.should_suppress_any(&[SuppressedEvent::KeyCode(0x24)], now));
    }

    #[test]
    fn tracker_next_deadline_is_none_while_idle_and_arms_only_for_active_gestures() {
        let mut tracker = RemoteTracker::default();
        let mut events = Vec::new();
        let t0 = Instant::now();
        assert_eq!(tracker.next_deadline(), None);

        tracker.on_button_change(RemoteButton::Ok, true, t0, true, false, &mut events);
        assert_eq!(tracker.next_deadline(), Some(t0 + HOLD_THRESHOLD));

        let t1 = t0 + Duration::from_millis(80);
        tracker.on_button_change(RemoteButton::Ok, false, t1, true, false, &mut events);
        assert_eq!(tracker.next_deadline(), None);

        tracker.on_button_change(RemoteButton::Home, true, t1, true, false, &mut events);
        assert_eq!(tracker.next_deadline(), Some(t1 + HOLD_THRESHOLD));
        let t2 = t1 + Duration::from_millis(80);
        tracker.on_button_change(RemoteButton::Home, false, t2, true, false, &mut events);
        assert_eq!(tracker.next_deadline(), Some(t2 + DOUBLE_TAP_WINDOW));

        tracker.tick(t2 + DOUBLE_TAP_WINDOW, true, &mut events);
        assert_eq!(tracker.next_deadline(), None);
    }
}
