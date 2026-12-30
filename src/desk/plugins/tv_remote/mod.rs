//! Desktop client runtime for the first-party `tv-remote` built-in plugin.
//!
//! Remains completely dormant (zero HID/BLE threads, zero event taps, zero UI overlays, no TV
//! Remote preset in Settings) until the user installs and enables `tv-remote` in Settings ->
//! Plugins. When enabled, bridges `icebow-tv-remote` hardware events into Icebow's generalized
//! `SpatialNav`, `Keybindings` plugin input seam, and `ExternalMicProvider` voice bridge.

mod preset;
#[cfg(test)]
mod tests;
pub(crate) mod ui;

use std::{collections::BTreeMap, rc::Rc, sync::Arc};

pub(crate) use icebow_tv_remote::{RemoteButton, RemoteControl, RemoteEvent, RemoteInfo, RemoteTrigger};
use icebow_tv_remote::{RemoteGesture, SuppressedEvent};
use nsh_core::{
    keymap::{Key, Keystroke},
    platform::{Lifecycle, Os},
    prelude::*,
};
use serde_json::Value;

use crate::{
    i18n::{tr, tr_args_string},
    keybindings::{
        ActionId, Binding, ExternalMicProvider, InputPluginIcon, InputPluginSpec, Keybindings, LastInput, NavAction,
        NavDirection, NavMode, Preset, hardware_input_enabled,
    },
};

pub(crate) const TV_REMOTE_PLUGIN_ID: &str = "tv-remote";
pub(crate) const TV_REMOTE_NAMESPACE: &str = "remote";
pub(crate) const TV_REMOTE_PRESET_KEY: &str = "tv_remote";

/// What the buttons that work a list are called on a remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteButtons {
    pub(crate) ok: String,
    pub(crate) left: String,
    pub(crate) right: String,
    pub(crate) back: String,
    pub(crate) talk: String,
}

/// What happens when the user releases the TV remote's voice/microphone button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RemoteVoiceRelease {
    #[default]
    Confirm,
    AutoSend,
}

impl RemoteVoiceRelease {
    fn from_key(key: &str) -> Self {
        match key.trim() {
            "auto_send" => Self::AutoSend,
            _ => Self::Confirm,
        }
    }
}

/// How Icebow behaves with a native HID TV remote while minimized or in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RemoteBackgroundMode {
    #[default]
    Pause,
    WakeOnPower,
}

impl RemoteBackgroundMode {
    fn from_key(key: &str) -> Self {
        match key.trim() {
            "wake_on_power" => Self::WakeOnPower,
            _ => Self::Pause,
        }
    }
}

/// Live configuration resolved from `PluginSummary.config_values` for `tv-remote`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TvRemoteConfig {
    pub(crate) exclusive_capture: bool,
    pub(crate) voice_release: RemoteVoiceRelease,
    pub(crate) background_mode: RemoteBackgroundMode,
}

impl Default for TvRemoteConfig {
    fn default() -> Self {
        Self {
            exclusive_capture: true,
            voice_release: RemoteVoiceRelease::Confirm,
            background_mode: RemoteBackgroundMode::Pause,
        }
    }
}

impl TvRemoteConfig {
    pub(crate) fn from_plugin_values(values: &BTreeMap<String, Value>) -> Self {
        let exclusive_capture = values.get("exclusive_capture").and_then(Value::as_bool).unwrap_or(true);
        let voice_release =
            values.get("voice_release").and_then(Value::as_str).map(RemoteVoiceRelease::from_key).unwrap_or_default();
        let background_mode = values
            .get("background_mode")
            .and_then(Value::as_str)
            .map(RemoteBackgroundMode::from_key)
            .unwrap_or_default();
        Self { exclusive_capture, voice_release, background_mode }
    }
}

/// Reactive, `Copy` handle for the `tv-remote` desktop plugin.
#[derive(Clone, Copy)]
pub(crate) struct TvRemotePlugin {
    kb: Keybindings,
    owner: Owner,
    enabled: Signal<bool>,
    config: Signal<TvRemoteConfig>,
    connected: Signal<Option<RemoteInfo>>,
    prompt: Signal<Option<RemoteInfo>>,
    paused: Signal<bool>,
    hud_open: Signal<bool>,
    control: Stored<Option<Arc<RemoteControl>>>,
    generation: Stored<u64>,
}

impl TvRemotePlugin {
    pub(crate) fn new(kb: Keybindings) -> Self {
        let plugin = Self {
            kb,
            owner: Owner::current(),
            enabled: signal(false),
            config: signal(TvRemoteConfig::default()),
            connected: signal(None),
            prompt: signal(None),
            paused: signal(false),
            hud_open: signal(false),
            control: stored(None),
            generation: stored(0),
        };
        if is_desktop() {
            effect(move || {
                let active = lifecycle() == Lifecycle::Active;
                if untracked(|| plugin.enabled.get()) {
                    plugin.sync_lifecycle(active);
                }
            });
        }
        cleanup(move || {
            let _ = plugin.generation.try_with(|g| *g = g.wrapping_add(1));
            let _ = plugin.control.try_with(|slot| {
                if let Some(control) = slot.take() {
                    control.stop();
                }
            });
        });
        plugin
    }

    pub(crate) fn keybindings(self) -> Keybindings {
        self.kb
    }

    pub(crate) fn is_enabled(self) -> bool {
        self.enabled.get()
    }

    pub(crate) fn connected(self) -> Option<RemoteInfo> {
        self.connected.get()
    }

    /// Whether the connected remote's Back and Volume buttons never get here.
    pub(crate) fn loses_back_and_volume(self) -> bool {
        self.connected.with(|remote| remote.as_ref().is_some_and(RemoteInfo::loses_back_and_volume))
    }

    pub(crate) fn buttons(self) -> RemoteButtons {
        let back = if self.loses_back_and_volume() {
            RemoteTrigger::hold(RemoteButton::Left)
        } else {
            RemoteTrigger::tap(RemoteButton::Back)
        };
        RemoteButtons {
            ok: trigger_name(RemoteTrigger::tap(RemoteButton::Ok)),
            left: trigger_name(RemoteTrigger::tap(RemoteButton::Left)),
            right: trigger_name(RemoteTrigger::tap(RemoteButton::Right)),
            back: trigger_name(back),
            talk: trigger_name(RemoteTrigger::hold(RemoteButton::Mic)),
        }
    }

    /// The button that settles a session now, as its hints name it, while the remote is what the
    /// person uses. None on a remote whose button for it can't be heard.
    pub(crate) fn settles_with(self) -> Option<SharedString> {
        let in_use = self.enabled.get()
            && !self.paused.get()
            && self.kb.last_input() == LastInput::Plugin(TV_REMOTE_NAMESPACE)
            && self.kb.can_settle_now();
        if !in_use {
            return None;
        }
        self.button_for(ActionId::SessionSettle).map(SharedString::from)
    }

    /// The remote's button bound to `action`, by name. None without one that can be heard.
    pub(crate) fn button_for(self, action: ActionId) -> Option<String> {
        self.kb.bindings_for(action).iter().find_map(|binding| {
            let Binding::Plugin(raw) = binding else { return None };
            RemoteTrigger::parse(raw).filter(|_| self.can_send(raw)).map(trigger_name)
        })
    }

    /// Whether the connected remote can send `raw`.
    fn can_send(self, raw: &str) -> bool {
        !self.loses_back_and_volume() || RemoteTrigger::parse(raw).is_none_or(sent_without_back_and_volume)
    }

    pub(crate) fn prompt(self) -> Option<RemoteInfo> {
        self.prompt.get()
    }

    pub(crate) fn dismiss_prompt(self) {
        self.prompt.set(None);
    }

    pub(crate) fn accept_prompt(self) {
        self.kb.set_preset(Preset::plugin(TV_REMOTE_PRESET_KEY));
    }

    pub(crate) fn paused(self) -> bool {
        self.paused.get()
    }

    pub(crate) fn set_paused(self, paused: bool) {
        self.paused.set(paused);
        let _ = self.control.try_with(|slot| {
            if let Some(control) = slot {
                control.set_paused(paused);
            }
        });
    }

    pub(crate) fn hud_open(self) -> bool {
        self.enabled.get() && self.hud_open.get()
    }

    pub(crate) fn set_hud_open(self, open: bool) {
        self.hud_open.set(open && self.enabled.get_untracked());
    }

    pub(crate) fn toggle_hud(self) {
        if !self.enabled.get_untracked() {
            return;
        }
        let next = !self.hud_open.get_untracked();
        self.hud_open.set(next);
    }

    /// Whether the connected-remote status row should appear in Settings -> Shortcuts.
    pub(crate) fn show_status(self) -> bool {
        if !self.enabled.get() {
            return false;
        }
        self.kb.preset() == Preset::plugin(TV_REMOTE_PRESET_KEY)
            || self.connected.with(Option::is_some)
            || self.kb.has_any_plugin_bindings(TV_REMOTE_NAMESPACE)
    }

    /// Whether the on-screen visual TV remote mode pill should be shown.
    pub(crate) fn show_mode_indicator(self) -> bool {
        if !is_desktop() || !self.enabled.get() {
            return false;
        }
        self.kb.nav().mode() != NavMode::Session
            || self.paused()
            || self.connected.with(Option::is_some)
            || self.kb.preset() == Preset::plugin(TV_REMOTE_PRESET_KEY)
            || self.kb.last_input() == LastInput::Plugin(TV_REMOTE_NAMESPACE)
    }

    /// Synchronizes enabled state and config from the host's `tv-remote` `PluginSummary`.
    pub(crate) fn set_active(self, enabled: bool, cfg: TvRemoteConfig) {
        let was_enabled = self.enabled.get_untracked();
        let prev_cfg = self.config.get_untracked();
        if prev_cfg != cfg {
            self.config.set(cfg);
        }
        match (was_enabled, enabled) {
            (false, true) => self.activate(cfg),
            (true, false) => self.deactivate(),
            (true, true) if prev_cfg != cfg => {
                let _ = self.control.try_with(|slot| {
                    if let Some(control) = slot {
                        control.set_exclusive(cfg.exclusive_capture);
                        control.set_wake_on_power(cfg.background_mode == RemoteBackgroundMode::WakeOnPower);
                    }
                });
            }
            _ => {}
        }
    }

    fn activate(self, cfg: TvRemoteConfig) {
        self.enabled.set(true);
        self.register_with_keybindings();
        if is_desktop() && hardware_input_enabled() {
            self.spawn_hardware_loop(cfg);
        }
    }

    fn deactivate(self) {
        self.enabled.set(false);
        let _ = self.generation.try_with(|g| *g = g.wrapping_add(1));
        let _ = self.control.try_with(|slot| {
            if let Some(control) = slot.take() {
                control.stop();
            }
        });
        self.kb.release_external_mic();
        let _ = self.connected.try_set(None);
        let _ = self.prompt.try_set(None);
        let _ = self.paused.try_set(false);
        let _ = self.hud_open.try_set(false);
        self.kb.nav().set_mode(NavMode::Session);
        self.kb.unregister_input_plugin(TV_REMOTE_PLUGIN_ID);
    }

    fn register_with_keybindings(self) {
        self.kb.register_input_plugin(InputPluginSpec {
            plugin_id: TV_REMOTE_PLUGIN_ID,
            namespace: TV_REMOTE_NAMESPACE,
            icon: InputPluginIcon::Remote,
            recorder_prompt: "Press or hold any remote button or key\u{2026}",
            display_trigger: |raw| RemoteTrigger::parse(raw).map(trigger_name),
            can_send: Rc::new(move |raw| self.can_send(raw)),
            preset: Some(preset::TV_REMOTE_PRESET_SPEC),
            is_connected: Rc::new(move || self.connected.with(Option::is_some)),
            suppress_keystroke: Rc::new(move |stroke, now| self.should_suppress_keystroke(stroke, now)),
            on_preset_applied: Rc::new(move |preset| {
                if *preset == Preset::plugin(TV_REMOTE_PRESET_KEY) {
                    let _ = self.prompt.try_set(None);
                }
            }),
            on_binding_added: Rc::new(move |binding: &Binding| {
                if binding.is_plugin_namespace(TV_REMOTE_NAMESPACE) {
                    let _ = self.prompt.try_set(None);
                }
            }),
        });
        self.kb.set_external_mic_provider(
            TV_REMOTE_PLUGIN_ID,
            Some(ExternalMicProvider {
                label: "Remote mic",
                start_pcm: Rc::new(move || {
                    self.control.try_with(|slot| slot.as_ref().and_then(|control| control.start_ble_mic())).flatten()
                }),
                stop_pcm: Rc::new(move || {
                    let _ = self.control.try_with(|slot| {
                        if let Some(control) = slot {
                            control.stop_ble_mic();
                        }
                    });
                }),
                auto_send_on_release: Rc::new(move || {
                    self.config.with_untracked(|cfg| cfg.voice_release == RemoteVoiceRelease::AutoSend)
                }),
            }),
        );
    }

    fn spawn_hardware_loop(self, cfg: TvRemoteConfig) {
        let wake = cfg.background_mode == RemoteBackgroundMode::WakeOnPower;
        let Some((rx, control)) = icebow_tv_remote::start(cfg.exclusive_capture, wake) else {
            return;
        };
        control.set_app_active(untracked(|| lifecycle() == Lifecycle::Active));
        self.attach_event_loop(rx, control);
    }

    fn attach_event_loop(self, mut rx: tokio::sync::mpsc::UnboundedReceiver<RemoteEvent>, control: Arc<RemoteControl>) {
        let epoch = self.generation.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        if let Some(prev) = self.control.with(|slot| slot.replace(control)) {
            prev.stop();
        }
        // Spawn on `self.owner` (Desk's root owner), NOT the caller's transient `effect` owner:
        // `DesktopPlugins::watch` runs inside a reactive `effect` on `host.settings()`, so a task
        // attached to that effect's owner would be aborted the very next time `HostSettings`
        // updates (e.g. opening Settings → Plugins), silently killing the HID remote loop.
        self.owner.run(|| {
            drop(spawn(async move {
                while let Some(event) = rx.recv().await {
                    if self.generation.try_with(|g| *g != epoch).unwrap_or(true) {
                        break;
                    }
                    match event {
                        RemoteEvent::Connected(info) => self.handle_connection(Some(info)),
                        RemoteEvent::Disconnected => self.handle_connection(None),
                        RemoteEvent::Trigger { trigger, repeat } => {
                            self.handle_trigger(trigger, repeat);
                        }
                        RemoteEvent::MicPressed => {
                            self.handle_mic(true);
                        }
                        RemoteEvent::MicReleased => {
                            self.handle_mic(false);
                        }
                        RemoteEvent::MicDoubleTapped => {
                            self.handle_mic_double_tap();
                        }
                        RemoteEvent::PausedChanged(paused) => {
                            let _ = self.paused.try_set(paused);
                        }
                        RemoteEvent::WakeApp => {
                            self.kb.wake_app();
                        }
                    }
                }
            }));
        });
    }

    fn sync_lifecycle(self, active: bool) {
        let _ = self.control.try_with(|slot| {
            if let Some(control) = slot {
                control.set_app_active(active);
            }
        });
        if !active {
            self.kb.release_external_mic();
        }
    }

    fn should_suppress_keystroke(self, stroke: Keystroke, now: web_time::Instant) -> bool {
        let candidates = keystroke_to_suppressed_events(stroke);
        if candidates.is_empty() {
            return false;
        }
        self.control
            .try_with(|slot| {
                slot.as_ref().is_some_and(|control| {
                    if control.should_suppress_any(candidates, now) {
                        return true;
                    }
                    // When a native HID TV remote is connected and actively capturing, suppress
                    // unmodified `Key::Home` and `Key::F(1)` even if macOS delivers the leaked
                    // `NSEvent` before `IOHIDDevice`'s input callback records it; otherwise
                    // `k("home")` / `k("f1")` fire `NavGlance` immediately and hijack
                    // `Hold Home` / `2× Home` / `Tap TV`. On Windows the listener tells the two
                    // keyboards apart, and the user's own Home and F1 go on working.
                    try_os() != Some(Os::Windows)
                        && matches!(stroke.key, Key::Home | Key::F(1))
                        && stroke.modifiers == nsh_core::keymap::Modifiers::default()
                        && control.should_seize()
                        && self.connected.with_untracked(Option::is_some)
                })
            })
            .unwrap_or(false)
    }

    fn handle_connection(self, info: Option<RemoteInfo>) {
        if !self.enabled.get_untracked() {
            return;
        }
        match info {
            Some(remote) => {
                let _ = self.connected.try_set(Some(remote.clone()));
                let needs_prompt = untracked(|| {
                    self.kb.preset() != Preset::plugin(TV_REMOTE_PRESET_KEY)
                        && !self.kb.has_any_plugin_bindings(TV_REMOTE_NAMESPACE)
                });
                if needs_prompt {
                    let _ = self.prompt.try_set(Some(remote));
                }
            }
            None => {
                let _ = self.connected.try_set(None);
                let _ = self.prompt.try_set(None);
                let _ = self.paused.try_set(false);
                self.kb.nav().set_mode(NavMode::Session);
            }
        }
    }

    pub(crate) fn handle_trigger(self, trigger: RemoteTrigger, repeat: bool) -> bool {
        if !self.enabled.get_untracked() {
            return false;
        }
        let handled = self.kb.dispatch_plugin_trigger(
            TV_REMOTE_NAMESPACE,
            trigger.canonical(),
            remote_trigger_to_nav_action(trigger),
            repeat,
        );
        // Where Back can't be heard, Hold Left is Back whenever it has nothing else to do.
        handled
            || (trigger == RemoteTrigger::hold(RemoteButton::Left)
                && untracked(|| self.loses_back_and_volume())
                && self.handle_trigger(RemoteTrigger::tap(RemoteButton::Back), repeat))
    }

    pub(crate) fn handle_mic(self, pressed: bool) -> bool {
        if !self.enabled.get_untracked() {
            return false;
        }
        self.kb.handle_external_mic(TV_REMOTE_NAMESPACE, RemoteTrigger::tap(RemoteButton::Mic).canonical(), pressed)
    }

    pub(crate) fn handle_mic_double_tap(self) -> bool {
        if !self.enabled.get_untracked() {
            return false;
        }
        self.kb.handle_external_mic_double_tap(
            TV_REMOTE_NAMESPACE,
            RemoteTrigger::double_tap(RemoteButton::Mic).canonical(),
        )
    }

    #[cfg(test)]
    pub(crate) fn simulate_connection(self, info: Option<RemoteInfo>) {
        self.handle_connection(info);
    }

    #[cfg(test)]
    pub(crate) fn set_test_control(self, control: Arc<RemoteControl>) {
        self.control.replace(Some(control));
    }

    #[cfg(test)]
    pub(crate) fn attach_test_event_loop(
        self,
        rx: tokio::sync::mpsc::UnboundedReceiver<RemoteEvent>,
        control: Arc<RemoteControl>,
    ) {
        self.attach_event_loop(rx, control);
    }
}

/// What pressing a button of the remote is called, wherever the app names one.
fn trigger_name(trigger: RemoteTrigger) -> String {
    let button = match trigger.button {
        RemoteButton::Mic => tr("app.tv_remote.mic"),
        button => button.label().into(),
    };
    match trigger.gesture {
        RemoteGesture::Tap => button.to_string(),
        RemoteGesture::DoubleTap => format!("2\u{00d7} {button}"),
        RemoteGesture::Hold => tr_args_string("app.tv_remote.hold", &[("button", &button)]),
    }
}

/// Whether a remote whose Back and Volume buttons can't be heard still sends `trigger`: Hold Left stands
/// in for a tap of Back, and nothing for holding it.
fn sent_without_back_and_volume(trigger: RemoteTrigger) -> bool {
    trigger == RemoteTrigger::tap(RemoteButton::Back)
        || !matches!(trigger.button, RemoteButton::Back | RemoteButton::VolUp | RemoteButton::VolDown)
}

fn remote_trigger_to_nav_action(trigger: RemoteTrigger) -> Option<NavAction> {
    match (trigger.button, trigger.gesture) {
        (RemoteButton::Up, RemoteGesture::Tap) => Some(NavAction::Move(NavDirection::Up)),
        (RemoteButton::Down, RemoteGesture::Tap) => Some(NavAction::Move(NavDirection::Down)),
        (RemoteButton::Left, RemoteGesture::Tap) => Some(NavAction::Move(NavDirection::Left)),
        (RemoteButton::Right, RemoteGesture::Tap) => Some(NavAction::Move(NavDirection::Right)),
        (RemoteButton::Right, RemoteGesture::DoubleTap) => Some(NavAction::DoubleRight),
        (RemoteButton::Left, RemoteGesture::Hold) => Some(NavAction::HoldLeft),
        (RemoteButton::Right, RemoteGesture::Hold) => Some(NavAction::HoldRight),
        (RemoteButton::Ok, RemoteGesture::Tap) => Some(NavAction::Confirm),
        (RemoteButton::Ok, RemoteGesture::Hold) => Some(NavAction::ConfirmHold),
        (RemoteButton::Back, RemoteGesture::Tap) => Some(NavAction::Back),
        _ => None,
    }
}

/// Maps an unmodified NSH [`Keystroke`] back to the [`SuppressedEvent`] keycode(s) emitted by a
/// TV remote's HID keyboard interface so app-level key dispatch ignores leaked remote keystrokes
/// even when macOS Accessibility (`CGEventTap`) is unavailable.
fn keystroke_to_suppressed_events(stroke: Keystroke) -> &'static [SuppressedEvent] {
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
