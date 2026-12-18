//! Reactive keybindings store, scoped action dispatch bus, active card target stack, arrival
//! safety guard, NSH keyboard/gamepad bridge, and pluggable input-plugin extension seam.

use std::{
    cell::Cell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use nsh_core::{
    keymap::{Keystroke, When},
    platform::Os,
    prelude::*,
    time::unix_ms,
};
use tokio::sync::mpsc::UnboundedReceiver;

use super::{
    binding::{Binding, GlyphStyle, PadChord},
    catalog::{ActionId, ActionScope, PluginPresetSpec, Preset},
    gamepad::{self, GamepadEvent, GamepadInfo},
    spatial::{FocusScope, NavAction, NavZone, SpatialNav},
    store::{BadgeMode, KeybindingsConfig},
};

static NEXT_REG_ID: AtomicU64 = AtomicU64::new(1);
static HARDWARE_INPUT_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn enable_hardware_input() {
    HARDWARE_INPUT_ENABLED.store(true, Ordering::Relaxed);
}

pub(crate) fn hardware_input_enabled() -> bool {
    HARDWARE_INPUT_ENABLED.load(Ordering::Relaxed)
}

fn next_id() -> u64 {
    NEXT_REG_ID.fetch_add(1, Ordering::Relaxed)
}

/// Display metadata for an action's primary shortcut badge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionBadge {
    pub(crate) label: SharedString,
    pub(crate) is_gamepad: bool,
    pub(crate) plugin_icon: Option<crate::ui::Icon>,
}

/// Which input family the user interacted with most recently, used to choose between keyboard,
/// controller, and plugin badges when multiple are bound to an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LastInput {
    Keyboard,
    Gamepad,
    Plugin(&'static str),
}

/// Descriptor registered by a desktop input plugin (such as `tv-remote`) to contribute trigger
/// formatting, a shortcut preset, recorder UI hints, and OS keystroke suppression without adding
/// hardware-specific logic to core keybindings.
#[derive(Clone)]
pub(crate) struct InputPluginSpec {
    pub(crate) plugin_id: &'static str,
    pub(crate) namespace: &'static str,
    pub(crate) icon: crate::ui::Icon,
    pub(crate) recorder_prompt: &'static str,
    pub(crate) display_trigger: fn(&str) -> Option<String>,
    pub(crate) preset: Option<PluginPresetSpec>,
    pub(crate) is_connected: Rc<dyn Fn() -> bool>,
    pub(crate) suppress_keystroke: Rc<dyn Fn(Keystroke, Instant) -> bool>,
    pub(crate) on_preset_applied: Rc<dyn Fn(&Preset)>,
    pub(crate) on_binding_added: Rc<dyn Fn(&Binding)>,
}

/// External push-to-talk microphone provider registered by an active input plugin (such as a BLE
/// ATVV TV remote microphone).
#[derive(Clone)]
pub(crate) struct ExternalMicProvider {
    pub(crate) label: &'static str,
    pub(crate) start_pcm: Rc<dyn Fn() -> Option<UnboundedReceiver<Vec<f32>>>>,
    pub(crate) stop_pcm: Rc<dyn Fn()>,
    pub(crate) auto_send_on_release: Rc<dyn Fn() -> bool>,
}

/// Priority tier for resolving which mounted interactive card receives `card.*` actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum CardPriority {
    Notice = 1,
    Plugin = 2,
    Offer = 3,
    Request = 4,
    PlanSurface = 5,
}

/// Handlers for semantic button slots on a mounted interactive card.
/// Each closure returns `true` if it performed an action (false if disabled/unavailable).
#[derive(Clone, Default)]
pub(crate) struct CardHandlers {
    pub(crate) primary: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) secondary: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) reject: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) reject_always: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) inspect: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) choices: Vec<Rc<dyn Fn() -> bool>>,
    pub(crate) prev_page: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) next_page: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) skip: Option<Rc<dyn Fn() -> bool>>,
}

impl CardHandlers {
    fn has_handler(&self, action: ActionId) -> bool {
        match action {
            ActionId::CardPrimary => self.primary.is_some(),
            ActionId::CardSecondary => self.secondary.is_some(),
            ActionId::CardReject => self.reject.is_some(),
            ActionId::CardRejectAlways => self.reject_always.is_some(),
            ActionId::CardInspect => self.inspect.is_some(),
            ActionId::CardChoice1 => !self.choices.is_empty(),
            ActionId::CardChoice2 => self.choices.len() > 1,
            ActionId::CardChoice3 => self.choices.len() > 2,
            ActionId::CardChoice4 => self.choices.len() > 3,
            ActionId::CardChoice5 => self.choices.len() > 4,
            ActionId::CardPrevPage => self.prev_page.is_some(),
            ActionId::CardNextPage => self.next_page.is_some(),
            ActionId::CardSkip => self.skip.is_some(),
            _ => false,
        }
    }

    fn invoke(&self, action: ActionId) -> bool {
        let call = |slot: &Option<Rc<dyn Fn() -> bool>>| slot.as_ref().is_some_and(|f| f());
        match action {
            ActionId::CardPrimary => call(&self.primary),
            ActionId::CardSecondary => call(&self.secondary),
            ActionId::CardReject => call(&self.reject),
            ActionId::CardRejectAlways => call(&self.reject_always),
            ActionId::CardInspect => call(&self.inspect),
            ActionId::CardChoice1 => self.choices.first().is_some_and(|f| f()),
            ActionId::CardChoice2 => self.choices.get(1).is_some_and(|f| f()),
            ActionId::CardChoice3 => self.choices.get(2).is_some_and(|f| f()),
            ActionId::CardChoice4 => self.choices.get(3).is_some_and(|f| f()),
            ActionId::CardChoice5 => self.choices.get(4).is_some_and(|f| f()),
            ActionId::CardPrevPage => call(&self.prev_page),
            ActionId::CardNextPage => call(&self.next_page),
            ActionId::CardSkip => call(&self.skip),
            _ => false,
        }
    }
}

/// Reactive visibility gate for a mounted keep-alive pane (such as cached session tabs).
/// Interactive cards and feed scroll handlers registered under a `PaneActive` context are ignored
/// while `active` is `false` and automatically become eligible again when `active` turns `true`.
#[derive(Clone, Copy)]
pub(crate) struct PaneActive(pub(crate) Memo<bool>);

impl PaneActive {
    pub(crate) fn provide(active: Memo<bool>) {
        provide_context(Self(active));
    }

    pub(crate) fn current() -> Option<Memo<bool>> {
        use_context::<Self>().map(|scope| scope.0)
    }
}

struct CardRegistration {
    id: u64,
    priority: CardPriority,
    mounted_at_ms: f64,
    visible: Option<Memo<bool>>,
    handlers: CardHandlers,
}

type ActionHandler = Rc<dyn Fn() -> bool>;
type ActionGate = Rc<dyn Fn() -> bool>;

#[derive(Clone)]
struct RegisteredHandler {
    id: u64,
    active: Option<ActionGate>,
    run: ActionHandler,
}
type PadCaptureCallback = Rc<dyn Fn(PadChord)>;
type PluginCaptureCallback = Rc<dyn Fn(Binding)>;
type FeedScroll = Rc<dyn Fn(f32)>;
type FeedScrollEntry = (u64, Option<Memo<bool>>, FeedScroll);

/// Reactive, `Copy` handle for Icebow's customizable keybindings, gamepad connection state,
/// generalized spatial navigation, card action stack, live recorder, and input-plugin registry.
#[derive(Clone, Copy)]
pub(crate) struct Keybindings {
    config: Signal<KeybindingsConfig>,
    folder: Stored<Option<PathBuf>>,
    revision: Signal<u64>,
    nav: SpatialNav,
    connected_pad: Signal<Option<GamepadInfo>>,
    /// Non-blocking prompt offered when a controller connects while no gamepad bindings are active.
    pad_prompt: Signal<Option<GamepadInfo>>,
    input_plugins: Stored<Vec<InputPluginSpec>>,
    plugins_version: Signal<u64>,
    last_input: Signal<LastInput>,
    used_shortcut: Signal<bool>,
    overlay_blocks_cards: Signal<bool>,
    /// Whether the composer currently owns `OK`/`Enter` and `Back` confirmation.
    composer_confirm_active: Signal<bool>,
    /// Active quick-bind modal target (opened by right-click -> "Bind key..." on any button).
    quick_bind: Signal<Option<ActionId>>,
    /// Active gamepad capture listener while recording in Settings or Quick-Bind.
    pad_capture: Stored<Option<(u64, PadCaptureCallback)>>,
    /// Active input-plugin trigger capture listener while recording in Settings or Quick-Bind.
    plugin_capture: Stored<Option<(u64, PluginCaptureCallback)>>,
    is_recording: Signal<bool>,
    /// True while the remote screen viewer surface has keyboard capture, suspending Icebow's global
    /// shortcut bindings so chords like Cmd/Ctrl+K/N/T/F/P/Escape reach the remote computer.
    remote_screen_capturing: Signal<bool>,
    /// Number of mounted interactive terminal views currently holding keyboard focus.
    terminal_focus_count: Signal<usize>,
    handlers: Stored<HashMap<ActionId, Vec<RegisteredHandler>>>,
    handlers_version: Signal<u64>,
    cards: Stored<Vec<CardRegistration>>,
    cards_version: Signal<u64>,
    selected_card: Signal<Option<u64>>,
    feed_scrolls: Stored<Vec<FeedScrollEntry>>,
    stage_scroll: Stored<Option<FeedScroll>>,
    on_open_shortcuts: Stored<Option<Rc<dyn Fn()>>>,
    on_blur_empty_composer: Stored<Option<Rc<dyn Fn()>>>,
    external_mic_providers: Stored<Vec<(&'static str, ExternalMicProvider)>>,
    on_external_mic_press: Stored<Option<Rc<dyn Fn()>>>,
    on_external_mic_release: Stored<Option<Rc<dyn Fn()>>>,
    on_external_mic_double_tap: Stored<Option<Rc<dyn Fn()>>>,
    on_wake_app: Stored<Option<Rc<dyn Fn()>>>,
}

impl Keybindings {
    /// Loads `keybindings.json` from `folder` and starts the core desktop gamepad listener and
    /// AppKit beep suppression when running on a real desktop session.
    pub(crate) fn start(folder: PathBuf) -> Self {
        let initial = KeybindingsConfig::read(&folder);
        let kb = Self::from_config(initial, Some(folder));
        if is_desktop() && HARDWARE_INPUT_ENABLED.load(Ordering::Relaxed) {
            super::macos_beep::install();
            kb.spawn_gamepad_loop();
        }
        kb
    }

    /// Creates an in-memory `Keybindings` instance (for headless tests without disk or hardware
    /// polling).
    #[cfg(test)]
    pub(crate) fn in_memory(config: KeybindingsConfig) -> Self {
        Self::from_config(config, None)
    }

    fn from_config(config: KeybindingsConfig, folder: Option<PathBuf>) -> Self {
        let overlay_blocks_cards = signal(false);
        Self {
            config: signal(config),
            folder: stored(folder),
            revision: signal(1),
            nav: SpatialNav::new(overlay_blocks_cards),
            connected_pad: signal(None),
            pad_prompt: signal(None),
            input_plugins: stored(Vec::new()),
            plugins_version: signal(0),
            last_input: signal(LastInput::Keyboard),
            used_shortcut: signal(false),
            overlay_blocks_cards,
            composer_confirm_active: signal(false),
            quick_bind: signal(None),
            pad_capture: stored(None),
            plugin_capture: stored(None),
            is_recording: signal(false),
            remote_screen_capturing: signal(false),
            terminal_focus_count: signal(0),
            handlers: stored(HashMap::new()),
            handlers_version: signal(0),
            cards: stored(Vec::new()),
            cards_version: signal(0),
            selected_card: signal(None),
            feed_scrolls: stored(Vec::new()),
            stage_scroll: stored(None),
            on_open_shortcuts: stored(None),
            on_blur_empty_composer: stored(None),
            external_mic_providers: stored(Vec::new()),
            on_external_mic_press: stored(None),
            on_external_mic_release: stored(None),
            on_external_mic_double_tap: stored(None),
            on_wake_app: stored(None),
        }
    }

    /// Returns the generalized spatial focus & navigation engine.
    pub(crate) fn nav(self) -> SpatialNav {
        self.nav
    }

    // --- Input plugin registry -------------------------------------------------------------

    /// Registers (or replaces) a desktop input plugin's trigger formatter, preset, and hooks.
    pub(crate) fn register_input_plugin(self, spec: InputPluginSpec) {
        let _ = self.input_plugins.try_with(|list| {
            list.retain(|entry| entry.plugin_id != spec.plugin_id);
            list.push(spec);
        });
        self.bump_plugins_version();
    }

    /// Unregisters a desktop input plugin when disabled or uninstalled.
    pub(crate) fn unregister_input_plugin(self, plugin_id: &str) {
        let removed_ns: Option<&'static str> = self
            .input_plugins
            .try_with(|list| {
                let ns = list.iter().find(|entry| entry.plugin_id == plugin_id).map(|entry| entry.namespace);
                list.retain(|entry| entry.plugin_id != plugin_id);
                ns
            })
            .flatten();
        let _ = self.external_mic_providers.try_with(|list| {
            list.retain(|(id, _)| *id != plugin_id);
        });
        if let Some(ns) = removed_ns
            && untracked(|| self.last_input.try_get()) == Some(LastInput::Plugin(ns))
        {
            let _ = self.last_input.try_set(LastInput::Keyboard);
        }
        self.bump_plugins_version();
    }

    fn bump_plugins_version(self) {
        if let Some(next) = untracked(|| self.plugins_version.try_get()).map(|v| v.wrapping_add(1)) {
            let _ = self.plugins_version.try_set(next);
        }
        if let Some(next) = untracked(|| self.revision.try_get()).map(|r| r.wrapping_add(1)) {
            let _ = self.revision.try_set(next);
        }
    }

    /// Whether any registered input plugin is actively in use (hardware connected, its preset
    /// selected, or its namespace was the most recent input).
    pub(crate) fn has_active_input_plugin(self) -> bool {
        let _ = self.plugins_version.get();
        let preset = self.preset();
        let last = self.last_input.get_untracked();
        let entries: Vec<InputPluginSpec> = self.input_plugins.try_with(|list| list.clone()).unwrap_or_default();
        entries.iter().any(|entry| {
            untracked(|| (entry.is_connected)())
                || entry.preset.is_some_and(|p| preset == Preset::Plugin(p.key.to_owned()))
                || last == LastInput::Plugin(entry.namespace)
        })
    }

    pub(crate) fn has_input_plugin(self, plugin_id: &str) -> bool {
        let _ = self.plugins_version.get();
        self.input_plugins.try_with(|list| list.iter().any(|entry| entry.plugin_id == plugin_id)).unwrap_or(false)
    }

    pub(crate) fn plugin_presets(self) -> Vec<PluginPresetSpec> {
        let _ = self.plugins_version.get();
        self.plugin_presets_untracked()
    }

    fn plugin_presets_untracked(self) -> Vec<PluginPresetSpec> {
        self.input_plugins.try_with(|list| list.iter().filter_map(|entry| entry.preset).collect()).unwrap_or_default()
    }

    /// Whether `action` should be shown in Settings -> Shortcuts (hides plugin-only actions while
    /// their plugin is disabled).
    pub(crate) fn action_visible(self, action: ActionId) -> bool {
        action.required_plugin().is_none_or(|id| self.has_input_plugin(id))
    }

    /// Formats a binding for human display using any registered plugin formatter.
    pub(crate) fn format_binding(self, binding: &Binding, os: Os, pad_style: GlyphStyle) -> String {
        let _ = self.plugins_version.get();
        self.format_binding_untracked(binding, os, pad_style)
    }

    fn format_binding_untracked(self, binding: &Binding, os: Os, pad_style: GlyphStyle) -> String {
        binding.display_with(os, pad_style, |raw| {
            let ns = raw.split_once(':').map(|(ns, _)| ns)?;
            self.input_plugins
                .try_with(|list| {
                    list.iter().find(|entry| entry.namespace == ns).and_then(|entry| (entry.display_trigger)(raw))
                })
                .flatten()
        })
    }

    /// Returns the icon contributed by the input plugin owning `binding`, if any.
    pub(crate) fn plugin_icon_for_binding(self, binding: &Binding) -> Option<crate::ui::Icon> {
        let _ = self.plugins_version.get();
        let ns = binding.plugin_namespace()?;
        self.input_plugins
            .try_with(|list| list.iter().find(|entry| entry.namespace == ns).map(|entry| entry.icon))
            .flatten()
    }

    /// Returns an active input plugin's recorder icon & prompt when a plugin device is connected
    /// or its preset is selected.
    pub(crate) fn active_recorder_hint(self) -> Option<(crate::ui::Icon, &'static str)> {
        let _ = self.plugins_version.get();
        let preset = self.preset();
        let entries: Vec<InputPluginSpec> = self.input_plugins.try_with(|list| list.clone()).unwrap_or_default();
        for entry in entries {
            let preset_matches = entry.preset.is_some_and(|p| preset == Preset::Plugin(p.key.to_owned()));
            if (entry.is_connected)() || preset_matches {
                return Some((entry.icon, entry.recorder_prompt));
            }
        }
        None
    }

    fn any_plugin_connected(self) -> bool {
        let _ = self.plugins_version.get();
        let checks: Vec<_> = self
            .input_plugins
            .try_with(|list| list.iter().map(|e| Rc::clone(&e.is_connected)).collect())
            .unwrap_or_default();
        checks.iter().any(|f| f())
    }

    fn connected_plugin_namespace(self) -> Option<&'static str> {
        let _ = self.plugins_version.get();
        let entries: Vec<_> = self
            .input_plugins
            .try_with(|list| list.iter().map(|e| (e.namespace, Rc::clone(&e.is_connected))).collect())
            .unwrap_or_default();
        entries.into_iter().find_map(|(ns, check)| check().then_some(ns))
    }

    /// Returns the active preset key for Settings UI, falling back to `"default"` if the stored
    /// preset belongs to a currently disabled plugin.
    pub(crate) fn effective_preset_key(self) -> String {
        let preset = self.preset();
        match preset {
            Preset::Default => "default".to_owned(),
            Preset::Gamepad => "gamepad".to_owned(),
            Preset::Plugin(ref key) => {
                if self.plugin_presets().iter().any(|p| p.key == key) {
                    key.clone()
                } else {
                    "default".to_owned()
                }
            }
        }
    }

    pub(crate) fn effective_preset_about(self) -> &'static str {
        let preset = self.preset();
        let presets = self.plugin_presets();
        match preset {
            Preset::Default => "Desktop keyboard shortcuts.",
            Preset::Gamepad => "Controller-first bindings with couch mode enabled for hands-off coding.",
            Preset::Plugin(ref key) => {
                presets.iter().find(|p| p.key == key).map_or("Desktop keyboard shortcuts.", |p| p.about)
            }
        }
    }

    // --- Gamepad loop ----------------------------------------------------------------------

    fn spawn_gamepad_loop(self) {
        let Some(mut rx) = gamepad::start() else { return };
        drop(spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    GamepadEvent::Connected(info) => {
                        self.handle_pad_connection(Some(info));
                    }
                    GamepadEvent::Disconnected => {
                        self.handle_pad_connection(None);
                    }
                    GamepadEvent::Trigger { chord, repeat } => {
                        self.handle_gamepad_chord(chord, repeat);
                    }
                    GamepadEvent::AnalogScroll(delta) => {
                        let _ = self.last_input.try_set(LastInput::Gamepad);
                        let recording = untracked(|| self.is_recording.try_get()).unwrap_or(false);
                        let blocked = untracked(|| self.overlay_blocks_cards.try_get()).unwrap_or(false);
                        if !recording && !blocked {
                            let _ = self.scroll_feed(delta);
                        }
                    }
                }
            }
        }));
    }

    fn handle_pad_connection(self, info: Option<GamepadInfo>) {
        match info {
            Some(pad) => {
                let _ = self.connected_pad.try_set(Some(pad.clone()));
                let presets = self.plugin_presets_untracked();
                let needs_prompt = untracked(|| {
                    self.config.try_get().is_some_and(|cfg| {
                        cfg.preset != Preset::Gamepad && !cfg.has_any_gamepad_bindings(current_os(), &presets)
                    })
                });
                if needs_prompt {
                    let _ = self.pad_prompt.try_set(Some(pad));
                }
            }
            None => {
                let _ = self.connected_pad.try_set(None);
                let _ = self.pad_prompt.try_set(None);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn simulate_pad_connection(self, info: Option<GamepadInfo>) {
        self.handle_pad_connection(info);
    }

    fn keep(self, mutate: impl FnOnce(&mut KeybindingsConfig)) {
        self.config.update(|cfg| {
            mutate(cfg);
            self.folder.with(|folder| {
                if let Some(folder) = folder {
                    cfg.write(folder);
                }
            });
        });
        self.revision.update(|rev| *rev = rev.wrapping_add(1));
    }

    // --- Configuration getters & setters ---------------------------------------------------

    pub(crate) fn preset(self) -> Preset {
        self.config.with(|cfg| cfg.preset.clone())
    }

    pub(crate) fn set_preset(self, preset: Preset) {
        let presets = self.plugin_presets_untracked();
        let applied = preset.clone();
        self.keep(|cfg| cfg.apply_preset(preset, &presets));
        if applied == Preset::Gamepad {
            self.pad_prompt.set(None);
        }
        let callbacks: Vec<_> = self
            .input_plugins
            .try_with(|list| list.iter().map(|e| Rc::clone(&e.on_preset_applied)).collect())
            .unwrap_or_default();
        for cb in callbacks {
            cb(&applied);
        }
    }

    pub(crate) fn badge_mode(self) -> BadgeMode {
        self.config.with(|cfg| cfg.badge_mode)
    }

    pub(crate) fn set_badge_mode(self, mode: BadgeMode) {
        self.keep(|cfg| cfg.badge_mode = mode);
    }

    pub(crate) fn glyph_style(self) -> GlyphStyle {
        self.config.with(|cfg| cfg.glyph_style)
    }

    pub(crate) fn set_glyph_style(self, style: GlyphStyle) {
        self.keep(|cfg| cfg.glyph_style = style);
    }

    pub(crate) fn couch_mode(self) -> bool {
        self.config.with(|cfg| cfg.couch_mode)
    }

    pub(crate) fn set_couch_mode(self, on: bool) {
        self.keep(|cfg| cfg.couch_mode = on);
    }

    pub(crate) fn arrival_guard_ms(self) -> u64 {
        self.config.with(|cfg| cfg.arrival_guard_ms)
    }

    pub(crate) fn set_arrival_guard_ms(self, ms: u64) {
        self.keep(|cfg| cfg.arrival_guard_ms = ms.min(2000));
    }

    pub(crate) fn connected_pad(self) -> Option<GamepadInfo> {
        self.connected_pad.get()
    }

    pub(crate) fn pad_prompt(self) -> Option<GamepadInfo> {
        self.pad_prompt.get()
    }

    pub(crate) fn dismiss_pad_prompt(self) {
        self.pad_prompt.set(None);
    }

    pub(crate) fn accept_pad_prompt(self) {
        self.set_preset(Preset::Gamepad);
    }

    pub(crate) fn last_input(self) -> LastInput {
        self.last_input.get()
    }

    pub(crate) fn has_any_gamepad_bindings(self) -> bool {
        let current_os = current_os();
        let presets = self.plugin_presets();
        self.config.with(|cfg| cfg.has_any_gamepad_bindings(current_os, &presets))
    }

    pub(crate) fn has_any_plugin_bindings(self, namespace: &str) -> bool {
        let current_os = current_os();
        let presets = self.plugin_presets();
        self.config.with(|cfg| cfg.has_any_plugin_bindings(namespace, current_os, &presets))
    }

    /// Whether controller connection status is relevant in Settings.
    pub(crate) fn show_controller_status(self) -> bool {
        self.preset() == Preset::Gamepad || self.connected_pad.with(Option::is_some) || self.has_any_gamepad_bindings()
    }

    /// Whether controller face-button glyph settings are relevant.
    pub(crate) fn show_controller_glyphs(self) -> bool {
        self.preset() == Preset::Gamepad || self.has_any_gamepad_bindings()
    }

    pub(crate) fn resolved_glyph_style(self) -> GlyphStyle {
        let detected = self.connected_pad.with(|pad| pad.as_ref().map(|info| info.style));
        self.glyph_style().resolve(detected)
    }

    pub(crate) fn bindings_for(self, action: ActionId) -> Vec<Binding> {
        let current_os = current_os();
        let presets = self.plugin_presets();
        self.config.with(|cfg| cfg.bindings_for(action, current_os, &presets))
    }

    pub(crate) fn is_customized(self, action: ActionId) -> bool {
        self.config.with(|cfg| cfg.is_customized(action))
    }

    pub(crate) fn has_any_overrides(self) -> bool {
        self.config.with(|cfg| !cfg.overrides.is_empty())
    }

    pub(crate) fn conflicts(self, target: ActionId, binding: &Binding) -> Vec<ActionId> {
        let current_os = current_os();
        let presets = self.plugin_presets();
        self.config.with(|cfg| cfg.conflicts(target, binding, current_os, &presets))
    }

    pub(crate) fn add_binding(self, action: ActionId, binding: Binding, replace_conflicts: bool) {
        let current_os = current_os();
        let presets = self.plugin_presets_untracked();
        let added = binding.clone();
        self.keep(|cfg| cfg.add_binding(action, binding, current_os, replace_conflicts, &presets));
        if added.is_gamepad() {
            self.pad_prompt.set(None);
        }
        let callbacks: Vec<_> = self
            .input_plugins
            .try_with(|list| list.iter().map(|e| Rc::clone(&e.on_binding_added)).collect())
            .unwrap_or_default();
        for cb in callbacks {
            cb(&added);
        }
    }

    pub(crate) fn remove_binding(self, action: ActionId, binding: &Binding) {
        let current_os = current_os();
        let presets = self.plugin_presets_untracked();
        self.keep(|cfg| cfg.remove_binding(action, binding, current_os, &presets));
    }

    pub(crate) fn clear_action(self, action: ActionId) {
        let current_os = current_os();
        let presets = self.plugin_presets_untracked();
        self.keep(|cfg| cfg.set_bindings(action, Vec::new(), current_os, &presets));
    }

    pub(crate) fn reset_action(self, action: ActionId) {
        self.keep(|cfg| cfg.reset_action(action));
    }

    pub(crate) fn reset_all(self) {
        let presets = self.plugin_presets_untracked();
        self.keep(|cfg| {
            let preset = cfg.preset.clone();
            cfg.apply_preset(preset, &presets);
        });
    }

    // --- Display / badge helpers -----------------------------------------------------------

    /// Whether inline keycap/controller badges should render on active card buttons right now.
    pub(crate) fn show_card_badges(self) -> bool {
        if !is_desktop() {
            return false;
        }
        match self.badge_mode() {
            BadgeMode::Always => true,
            BadgeMode::Off => false,
            BadgeMode::Auto => {
                self.connected_pad.with(Option::is_some)
                    || self.any_plugin_connected()
                    || self.effective_preset_key() != "default"
                    || self.has_any_overrides()
                    || self.used_shortcut.get()
            }
        }
    }

    /// Best single display label + input kind for `action` (adapting between keyboard, gamepad,
    /// and registered input plugins based on connected hardware, active preset, and last input).
    pub(crate) fn primary_badge_info(self, action: ActionId) -> Option<ActionBadge> {
        let current_os = current_os();
        let presets = self.plugin_presets();
        let list = self.config.with(|cfg| cfg.bindings_for(action, current_os, &presets));
        if list.is_empty() {
            return None;
        }
        let pad_connected = self.connected_pad.with(Option::is_some);
        let last = self.last_input.get();
        let preset = self.preset();
        let prefer_pad = last == LastInput::Gamepad || (pad_connected && preset == Preset::Gamepad);
        let preferred_plugin_ns: Option<&str> = if prefer_pad {
            None
        } else if let LastInput::Plugin(ns) = last {
            Some(ns)
        } else if let Preset::Plugin(ref key) = preset {
            self.input_plugins
                .try_with(|plugins| {
                    plugins.iter().find(|e| e.preset.is_some_and(|p| p.key == key)).map(|e| e.namespace)
                })
                .flatten()
        } else {
            self.connected_plugin_namespace().filter(|ns| list.iter().any(|b| b.is_plugin_namespace(ns)))
        };

        let chosen = if prefer_pad {
            list.iter().find(|b| b.is_gamepad()).or_else(|| list.first())
        } else if let Some(ns) = preferred_plugin_ns {
            list.iter().find(|b| b.is_plugin_namespace(ns)).or_else(|| list.first())
        } else {
            list.iter().find(|b| b.is_key()).or_else(|| list.first())
        }?;
        let style = self.resolved_glyph_style();
        let plugin_icon = self.plugin_icon_for_binding(chosen);
        Some(ActionBadge {
            label: SharedString::from(self.format_binding(chosen, current_os, style)),
            is_gamepad: chosen.is_gamepad(),
            plugin_icon,
        })
    }

    pub(crate) fn primary_badge(self, action: ActionId) -> Option<SharedString> {
        self.primary_badge_info(action).map(|info| info.label)
    }

    pub(crate) fn palette_shortcut(self, action: ActionId) -> SharedString {
        self.primary_badge(action).unwrap_or_default()
    }

    pub(crate) fn tooltip_with_shortcut(self, base: SharedString, action: ActionId) -> SharedString {
        if !is_desktop() {
            return base;
        }
        match self.primary_badge(action) {
            Some(badge) if !badge.is_empty() => SharedString::from(format!("{base} \u{00b7} {badge}")),
            _ => base,
        }
    }

    // --- Quick-bind & recorder coordination ------------------------------------------------

    pub(crate) fn quick_bind_target(self) -> Option<ActionId> {
        self.quick_bind.get()
    }

    pub(crate) fn open_quick_bind(self, action: ActionId) {
        self.quick_bind.set(Some(action));
    }

    pub(crate) fn close_quick_bind(self) {
        self.quick_bind.set(None);
    }

    pub(crate) fn set_open_shortcuts_handler(self, handler: impl Fn() + 'static) {
        self.on_open_shortcuts.replace(Some(Rc::new(handler)));
    }

    pub(crate) fn open_shortcuts_settings(self) {
        self.quick_bind.set(None);
        self.on_open_shortcuts.with(|cb| {
            if let Some(cb) = cb {
                cb();
            }
        });
    }

    pub(crate) fn set_blur_empty_composer(self, handler: impl Fn() + 'static) {
        self.on_blur_empty_composer.replace(Some(Rc::new(handler)));
    }

    pub(crate) fn set_wake_app_handler(self, handler: impl Fn() + 'static) {
        self.on_wake_app.replace(Some(Rc::new(handler)));
    }

    pub(crate) fn wake_app(self) {
        let _ = self.on_wake_app.try_with(|cb| {
            if let Some(cb) = cb {
                cb();
            }
        });
    }

    // --- External push-to-talk voice bridge ------------------------------------------------

    pub(crate) fn set_external_mic_provider(self, plugin_id: &'static str, provider: Option<ExternalMicProvider>) {
        let _ = self.external_mic_providers.try_with(|list| {
            list.retain(|(id, _)| *id != plugin_id);
            if let Some(p) = provider {
                list.push((plugin_id, p));
            }
        });
    }

    pub(crate) fn set_external_mic_handlers(
        self,
        on_press: impl Fn() + 'static,
        on_release: impl Fn() + 'static,
        on_double_tap: impl Fn() + 'static,
    ) {
        self.on_external_mic_press.replace(Some(Rc::new(on_press)));
        self.on_external_mic_release.replace(Some(Rc::new(on_release)));
        self.on_external_mic_double_tap.replace(Some(Rc::new(on_double_tap)));
    }

    pub(crate) fn start_external_mic_pcm(self) -> Option<(UnboundedReceiver<Vec<f32>>, &'static str)> {
        let providers: Vec<ExternalMicProvider> = self
            .external_mic_providers
            .try_with(|list| list.iter().map(|(_, p)| p.clone()).collect())
            .unwrap_or_default();
        for p in providers {
            if let Some(rx) = (p.start_pcm)() {
                return Some((rx, p.label));
            }
        }
        None
    }

    pub(crate) fn stop_external_mic_pcm(self) {
        let providers: Vec<ExternalMicProvider> = self
            .external_mic_providers
            .try_with(|list| list.iter().map(|(_, p)| p.clone()).collect())
            .unwrap_or_default();
        for p in providers {
            (p.stop_pcm)();
        }
    }

    pub(crate) fn external_mic_auto_send(self) -> bool {
        let providers: Vec<ExternalMicProvider> = self
            .external_mic_providers
            .try_with(|list| list.iter().map(|(_, p)| p.clone()).collect())
            .unwrap_or_default();
        providers.iter().any(|p| (p.auto_send_on_release)())
    }

    /// Releases any active push-to-talk hold when the app loses focus or a plugin disables.
    pub(crate) fn release_external_mic(self) {
        let _ = self.on_external_mic_release.try_with(|cb| {
            if let Some(cb) = cb {
                cb();
            }
        });
    }

    /// Handles press/release edges of an external plugin's Microphone / Voice button.
    pub(crate) fn handle_external_mic(self, namespace: &'static str, canonical: String, pressed: bool) -> bool {
        let _ = self.last_input.try_set(LastInput::Plugin(namespace));
        let _ = self.used_shortcut.try_set(true);
        let capture = self.plugin_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            if pressed {
                cb(Binding::Plugin(canonical));
            }
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        if self.nav.dispatch_mic(pressed) {
            return true;
        }
        if pressed {
            let called = self.on_external_mic_press.with(|slot| {
                if let Some(cb) = slot {
                    cb();
                    true
                } else {
                    false
                }
            });
            if called {
                return true;
            }
            return self.dispatch_trigger(&Binding::Plugin(canonical), false);
        }
        self.on_external_mic_release.with(|slot| {
            if let Some(cb) = slot {
                cb();
                true
            } else {
                false
            }
        })
    }

    /// Handles a double-tap on an external plugin's Microphone button (hands-free dictation toggle).
    pub(crate) fn handle_external_mic_double_tap(self, namespace: &'static str, canonical: String) -> bool {
        let _ = self.last_input.try_set(LastInput::Plugin(namespace));
        let _ = self.used_shortcut.try_set(true);
        let capture = self.plugin_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            cb(Binding::Plugin(canonical));
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        if self.nav.dispatch_mic(true) {
            return true;
        }
        let called = self.on_external_mic_double_tap.with(|slot| {
            if let Some(cb) = slot {
                cb();
                true
            } else {
                false
            }
        });
        if called {
            return true;
        }
        self.dispatch_trigger(&Binding::Plugin(canonical), false)
    }

    // --- Scroll handlers -------------------------------------------------------------------

    pub(crate) fn set_feed_scroll(self, handler: impl Fn(f32) + 'static) {
        let id = next_id();
        let visible = PaneActive::current();
        let cb: FeedScroll = Rc::new(handler);
        self.feed_scrolls.with(|list| list.push((id, visible, cb)));
        cleanup(move || {
            let _ = self.feed_scrolls.try_with(|list| list.retain(|(entry_id, _, _)| *entry_id != id));
        });
    }

    pub(crate) fn scroll_feed(self, delta: f32) -> bool {
        let target = self
            .feed_scrolls
            .try_with(|list| {
                list.iter()
                    .rev()
                    .find(|(_, visible, _)| visible.is_none_or(|gate| gate.get_untracked()))
                    .map(|(_, _, cb)| Rc::clone(cb))
            })
            .flatten();
        if let Some(cb) = target {
            cb(delta);
            true
        } else {
            false
        }
    }

    pub(crate) fn set_stage_scroll(self, handler: impl Fn(f32) + 'static) {
        let cb: FeedScroll = Rc::new(handler);
        self.stage_scroll.replace(Some(cb));
        cleanup(move || {
            let _ = self.stage_scroll.try_with(|slot| *slot = None);
        });
    }

    pub(crate) fn scroll_stage(self, delta: f32) -> bool {
        self.stage_scroll.with(|cb| {
            if let Some(cb) = cb {
                cb(delta);
                true
            } else {
                false
            }
        })
    }

    // --- Live capture for recorder ---------------------------------------------------------

    pub(crate) fn start_pad_capture(self, on_chord: impl Fn(PadChord) + 'static) -> u64 {
        let id = next_id();
        self.pad_capture.replace(Some((id, Rc::new(on_chord))));
        self.is_recording.set(true);
        id
    }

    pub(crate) fn stop_pad_capture(self, id: u64) {
        let cleared = self.pad_capture.with(|slot| {
            if slot.as_ref().is_some_and(|(cur, _)| *cur == id) {
                *slot = None;
                true
            } else {
                false
            }
        });
        if cleared && self.plugin_capture.with(|slot| slot.is_none()) {
            self.is_recording.set(false);
        }
    }

    /// Registers a temporary plugin-trigger capture callback while recording a binding.
    pub(crate) fn start_plugin_capture(self, on_binding: impl Fn(Binding) + 'static) -> u64 {
        let id = next_id();
        self.plugin_capture.replace(Some((id, Rc::new(on_binding))));
        self.is_recording.set(true);
        id
    }

    pub(crate) fn stop_plugin_capture(self, id: u64) {
        let cleared = self.plugin_capture.with(|slot| {
            if slot.as_ref().is_some_and(|(cur, _)| *cur == id) {
                *slot = None;
                true
            } else {
                false
            }
        });
        if cleared && self.pad_capture.with(|slot| slot.is_none()) {
            self.is_recording.set(false);
        }
    }

    pub(crate) fn set_recording_flag(self, active: bool) {
        self.is_recording.set(active);
    }

    pub(crate) fn set_remote_screen_capturing(self, capturing: bool) {
        if self.remote_screen_capturing.get_untracked() != capturing {
            self.remote_screen_capturing.set(capturing);
        }
    }

    pub(crate) fn terminal_focused(self) -> bool {
        self.terminal_focus_count.get() > 0
    }

    /// Tracks focus of an interactive terminal container (built-in or Rex) so terminal-owned
    /// chords such as `Option+Delete`, `Option+Enter`, `Option+Shift+Enter`, and non-Apple
    /// `Alt+Left`/`Alt+Right` are never stolen by global card or navigation bindings while the
    /// terminal holds keyboard focus.
    pub(crate) fn track_terminal_focus(self, host_ref: ElementRef) {
        let held = Rc::new(Cell::new(false));
        let enter_held = held.clone();
        host_ref.on_focus_in(move || {
            if !enter_held.replace(true) {
                self.terminal_focus_count.update(|n| *n += 1);
            }
        });
        let leave_held = held.clone();
        host_ref.on_focus_out(move || {
            if leave_held.replace(false) {
                self.terminal_focus_count.update(|n| *n = n.saturating_sub(1));
            }
        });
        cleanup(move || {
            if held.replace(false)
                && let Some(n) = untracked(|| self.terminal_focus_count.try_get())
            {
                let _ = self.terminal_focus_count.try_set(n.saturating_sub(1));
            }
        });
    }

    pub(crate) fn set_overlay_blocks_cards(self, blocked: bool) {
        if self.overlay_blocks_cards.get_untracked() != blocked {
            self.overlay_blocks_cards.set(blocked);
        }
    }

    pub(crate) fn set_composer_confirm_active(self, active: bool) {
        if self.composer_confirm_active.get_untracked() != active {
            self.composer_confirm_active.set(active);
        }
    }

    // --- Scoped action & card registration -------------------------------------------------

    pub(crate) fn register_action(self, action: ActionId, handler: impl Fn() -> bool + 'static) {
        self.register_action_entry(action, None, handler);
    }

    /// Registers an action handler gated by a reactive `active` predicate. For actions marked
    /// [`ActionId::conditional_capture`], NSH's keyboard binding is only mounted while at least
    /// one registered handler's predicate evaluates to `true`, letting chords like `Cmd+W` fall
    /// through to the focused OS window otherwise.
    pub(crate) fn register_action_when(
        self,
        action: ActionId,
        active: impl Fn() -> bool + 'static,
        handler: impl Fn() -> bool + 'static,
    ) {
        self.register_action_entry(action, Some(Rc::new(active)), handler);
    }

    fn register_action_entry(self, action: ActionId, active: Option<ActionGate>, handler: impl Fn() -> bool + 'static) {
        let id = next_id();
        let entry = RegisteredHandler { id, active, run: Rc::new(handler) };
        self.handlers.with(|map| {
            map.entry(action).or_default().push(entry);
        });
        if let Some(next) = untracked(|| self.handlers_version.try_get()).map(|v| v.wrapping_add(1)) {
            let _ = self.handlers_version.try_set(next);
        }
        cleanup(move || {
            let _ = self.handlers.try_with(|map| {
                if let Some(list) = map.get_mut(&action) {
                    list.retain(|entry| entry.id != id);
                    if list.is_empty() {
                        map.remove(&action);
                    }
                }
            });
            if let Some(next) = untracked(|| self.handlers_version.try_get()).map(|v| v.wrapping_add(1)) {
                let _ = self.handlers_version.try_set(next);
            }
        });
    }

    fn active_card_handles(self, actions: &[ActionId]) -> bool {
        let Some(active_id) = self.active_card_id() else {
            return false;
        };
        self.cards
            .try_with(|cards| {
                cards
                    .iter()
                    .find(|c| c.id == active_id)
                    .is_some_and(|c| actions.iter().any(|&a| c.handlers.has_handler(a)))
            })
            .unwrap_or(false)
    }

    fn any_conditional_handler_active(self, actions: &[ActionId]) -> bool {
        let _ = self.handlers_version.get();
        if self.is_recording.get() || self.quick_bind.with(Option::is_some) || self.overlay_blocks_cards.get() {
            return false;
        }
        if actions.iter().any(|a| a.scope() == ActionScope::Card) && self.active_card_handles(actions) {
            return true;
        }
        let predicates: Vec<Option<ActionGate>> = self
            .handlers
            .try_with(|map| {
                actions
                    .iter()
                    .flat_map(|action| map.get(action).into_iter().flatten())
                    .map(|entry| entry.active.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut active = false;
        for pred in predicates {
            // Evaluate every predicate so reactive dependencies stay tracked across focus changes.
            if pred.map_or(true, |check| check()) {
                active = true;
            }
        }
        active
    }

    pub(crate) fn register_card(self, priority: CardPriority, handlers: CardHandlers) -> u64 {
        let id = next_id();
        let mounted_at_ms = unix_ms();
        let visible = PaneActive::current();
        self.cards.with(|cards| {
            cards.push(CardRegistration { id, priority, mounted_at_ms, visible, handlers });
        });
        self.cards_version.update(|v| *v = v.wrapping_add(1));

        if visible.is_none_or(|gate| gate.get_untracked())
            && matches!(priority, CardPriority::Request | CardPriority::Offer | CardPriority::PlanSurface)
            && self.config.with_untracked(|cfg| cfg.couch_mode)
        {
            self.on_blur_empty_composer.with(|cb| {
                if let Some(cb) = cb {
                    cb();
                }
            });
        }

        cleanup(move || {
            let _ = self.cards.try_with(|cards| {
                cards.retain(|c| c.id != id);
            });
            if untracked(|| self.selected_card.try_get()).flatten() == Some(id) {
                let _ = self.selected_card.try_set(None);
            }
            if let Some(next_ver) = untracked(|| self.cards_version.try_get()).map(|v| v.wrapping_add(1)) {
                let _ = self.cards_version.try_set(next_ver);
            }
        });
        id
    }

    pub(crate) fn active_card_id(self) -> Option<u64> {
        let _ = self.cards_version.get();
        if self.overlay_blocks_cards.get() || self.composer_confirm_active.get() {
            return None;
        }
        let selected = self.selected_card.get();
        self.cards.with(|cards| resolve_active_card_id(cards, selected, true))
    }

    pub(crate) fn is_active_card(self, card_id: u64) -> bool {
        self.active_card_id() == Some(card_id)
    }

    fn step_selected_card(self, dir: isize) -> bool {
        if self.overlay_blocks_cards.get_untracked() {
            return false;
        }
        let next = self.cards.with(|cards| {
            let visible_ids: Vec<u64> =
                cards.iter().filter(|c| c.visible.is_none_or(|gate| gate.get_untracked())).map(|c| c.id).collect();
            if visible_ids.len() < 2 {
                return None;
            }
            let current = resolve_active_card_id(cards, self.selected_card.get_untracked(), false)?;
            let pos = visible_ids.iter().position(|id| *id == current)?;
            let len = visible_ids.len() as isize;
            let target = (pos as isize + dir).rem_euclid(len) as usize;
            Some(visible_ids[target])
        });
        if let Some(id) = next {
            self.selected_card.set(Some(id));
            true
        } else {
            false
        }
    }

    // --- Dispatch --------------------------------------------------------------------------

    pub(crate) fn dispatch_action(self, action: ActionId) -> bool {
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        match action {
            ActionId::CardPrevCard => return self.step_selected_card(-1),
            ActionId::CardNextCard => return self.step_selected_card(1),
            _ => {}
        }

        if action.scope() == ActionScope::Card {
            return self.dispatch_card_action(action);
        }

        if action.conditional_capture() && self.overlay_blocks_cards.get_untracked() {
            return false;
        }

        let candidates: Vec<RegisteredHandler> = self
            .handlers
            .with(|map| map.get(&action).map(|list| list.iter().rev().cloned().collect()))
            .unwrap_or_default();
        for entry in candidates {
            if let Some(check) = &entry.active
                && !untracked(|| check())
            {
                continue;
            }
            if (entry.run)() {
                return true;
            }
        }
        false
    }

    fn dispatch_card_action(self, action: ActionId) -> bool {
        if self.overlay_blocks_cards.get_untracked() {
            return false;
        }
        let guard_ms = self.config.with_untracked(|cfg| cfg.arrival_guard_ms) as f64;
        let now = unix_ms();
        let selected = self.selected_card.get_untracked();
        let target = self.cards.with(|cards| {
            let active_id = resolve_active_card_id(cards, selected, false)?;
            let card = cards.iter().find(|c| c.id == active_id)?;
            if action.guarded_on_card_arrival() && guard_ms > 0.0 && (now - card.mounted_at_ms) < guard_ms {
                return None;
            }
            Some(card.handlers.clone())
        });
        target.is_some_and(|handlers| handlers.invoke(action))
    }

    /// Dispatches a pressed keyboard keystroke across all actions bound to it, ordered by scope
    /// priority (`Card > Terminal > Stage > Session > Global`).
    pub(crate) fn dispatch_keystroke(self, raw_stroke: &str) -> bool {
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        let current_os = current_os();
        let Some(target) = Binding::parse(raw_stroke, current_os) else {
            return false;
        };
        if let Some(stroke) = target.keystroke(current_os)
            && self.should_suppress_keystroke(stroke)
        {
            return false;
        }
        self.last_input.set(LastInput::Keyboard);
        self.used_shortcut.set(true);
        if self.composer_confirm_active.get_untracked()
            && let Some(stroke) = target.keystroke(current_os)
            && stroke.modifiers == nsh_core::keymap::Modifiers::default()
        {
            match stroke.key {
                nsh_core::keymap::Key::Enter if self.dispatch_action(ActionId::ComposerSend) => {
                    return true;
                }
                nsh_core::keymap::Key::Escape | nsh_core::keymap::Key::Backspace
                    if self.dispatch_action(ActionId::NavDismiss) =>
                {
                    return true;
                }
                _ => {}
            }
        }
        self.dispatch_trigger(&target, false)
    }

    fn should_suppress_keystroke(self, stroke: Keystroke) -> bool {
        let now = Instant::now();
        let checks: Vec<Rc<dyn Fn(Keystroke, Instant) -> bool>> = self
            .input_plugins
            .try_with(|list| list.iter().map(|e| Rc::clone(&e.suppress_keystroke)).collect())
            .unwrap_or_default();
        checks.iter().any(|check| check(stroke, now))
    }

    /// Dispatches a gamepad chord (or forwards it to the active live recorder).
    pub(crate) fn handle_gamepad_chord(self, chord: PadChord, repeat: bool) -> bool {
        let _ = self.last_input.try_set(LastInput::Gamepad);
        let _ = self.used_shortcut.try_set(true);
        let capture = self.pad_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            if !repeat {
                cb(chord);
            }
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        self.dispatch_trigger(&Binding::Gamepad(chord), repeat)
    }

    /// Dispatches an input-plugin trigger: forwards to the live recorder when recording, otherwise
    /// routes through [`SpatialNav`] first when `nav_action` is present, then bound `ActionId`s.
    pub(crate) fn dispatch_plugin_trigger(
        self,
        namespace: &'static str,
        canonical: String,
        nav_action: Option<NavAction>,
        repeat: bool,
    ) -> bool {
        let _ = self.last_input.try_set(LastInput::Plugin(namespace));
        let _ = self.used_shortcut.try_set(true);
        let capture = self.plugin_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            if !repeat {
                cb(Binding::Plugin(canonical));
            }
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        if let Some(action) = nav_action
            && self.nav.dispatch_action(action, repeat, || self.dispatch_card_action(ActionId::CardReject))
        {
            return true;
        }
        self.dispatch_trigger(&Binding::Plugin(canonical), repeat)
    }

    fn dispatch_trigger(self, trigger: &Binding, repeat: bool) -> bool {
        let current_os = current_os();
        let presets = self.plugin_presets_untracked();
        let mut matched: Vec<ActionId> = self.config.with_untracked(|cfg| {
            ActionId::ALL
                .into_iter()
                .filter(|&action| {
                    (!repeat || action.repeats_on_hold())
                        && cfg
                            .bindings_for(action, current_os, &presets)
                            .iter()
                            .any(|b| b.same_trigger(trigger, current_os))
                })
                .collect()
        });
        let composer_confirm = self.composer_confirm_active.get_untracked();
        matched.sort_by_key(|action| {
            if composer_confirm && matches!(action, ActionId::ComposerSend | ActionId::NavDismiss) {
                0
            } else {
                scope_rank(action.scope()) + 1
            }
        });
        for action in matched {
            if self.dispatch_action(action) {
                return true;
            }
        }
        false
    }

    /// Mounts a reactive zero-size element that keeps NSH's `on_key_with` table synchronized with
    /// the user's current keyboard bindings (all desktop bindings on desktop, and hardware-keyboard
    /// terminal/Rex shortcuts such as `Cmd+T` / `Cmd+D` on iPad & touch platforms).
    pub(crate) fn keyboard_host(self) -> impl IntoElement {
        dynamic(move || {
            let _ = self.revision.get();
            if self.remote_screen_capturing.get() {
                return view().into_element();
            }
            let desktop = is_desktop();
            untracked(|| {
                let current_os = current_os();
                let apple = apple_keys();
                let presets = self.plugin_presets_untracked();
                let mut grouped: Vec<(Keystroke, String, Vec<ActionId>)> = Vec::new();
                self.config.with_untracked(|cfg| {
                    for action in ActionId::ALL {
                        if !desktop && !action.is_touch_hardware_shortcut() {
                            continue;
                        }
                        for binding in cfg.bindings_for(action, current_os, &presets) {
                            let Binding::Key(raw) = binding else { continue };
                            let Ok(parsed) = Keystroke::parse_with(&raw, apple) else { continue };
                            if parsed.reserved(current_os).is_some() {
                                continue;
                            }
                            if !desktop && (!has_shortcut_modifier(parsed) || is_standard_edit_chord(parsed)) {
                                continue;
                            }
                            if let Some((_, _, actions)) = grouped.iter_mut().find(|(k, _, _)| *k == parsed) {
                                if !actions.contains(&action) {
                                    actions.push(action);
                                }
                            } else {
                                grouped.push((parsed, raw, vec![action]));
                            }
                        }
                    }
                });

                for (parsed, raw, actions) in grouped {
                    let is_escape = parsed.key == nsh_core::keymap::Key::Escape
                        && parsed.modifiers == nsh_core::keymap::Modifiers::default();
                    let modified_or_fn = has_shortcut_modifier(parsed) && !is_standard_edit_chord(parsed);
                    let in_text_ok = modified_or_fn && actions.iter().any(|a| a.fires_in_text_when_modified());
                    let repeat = actions.iter().any(|a| a.repeats_on_hold());
                    let when = if in_text_ok { When::Always } else { When::NotEditing };
                    let over_focused = in_text_ok.into();
                    let pass_through = is_escape;
                    let options = KeyOptions { when, repeat, pass_through, over_focused, ..KeyOptions::default() };
                    let conditional = actions.iter().all(|a| a.conditional_capture())
                        && (in_text_ok || actions.iter().all(|a| a.scope() != ActionScope::Card));
                    let yield_to_terminal = in_text_ok && yields_to_focused_terminal(parsed, &actions);
                    if conditional || yield_to_terminal {
                        let stroke_text = raw.clone();
                        let raw_key = raw;
                        let gated_actions = actions;
                        effect(move || {
                            if yield_to_terminal && self.terminal_focused() {
                                return;
                            }
                            if conditional && !self.any_conditional_handler_active(&gated_actions) {
                                return;
                            }
                            let stroke_text = stroke_text.clone();
                            on_key_with(&raw_key, options, move |_| {
                                self.dispatch_keystroke(&stroke_text);
                            });
                        });
                    } else {
                        let stroke_text = raw.clone();
                        on_key_with(&raw, options, move |_| {
                            self.dispatch_keystroke(&stroke_text);
                        });
                    }
                }
            });
            view().into_element()
        })
    }
}

fn has_shortcut_modifier(stroke: Keystroke) -> bool {
    let m = stroke.modifiers;
    m.cmd || m.ctrl || m.alt || matches!(stroke.key, nsh_core::keymap::Key::F(_))
}

fn is_standard_edit_chord(stroke: Keystroke) -> bool {
    let m = stroke.modifiers;
    if m.alt || m.shift || !(m.cmd || m.ctrl) {
        return false;
    }
    matches!(stroke.key, nsh_core::keymap::Key::Char('a' | 'c' | 'v' | 'x' | 'y' | 'z'))
}

fn yields_to_focused_terminal(stroke: Keystroke, actions: &[ActionId]) -> bool {
    if actions.iter().all(|a| a.scope() == ActionScope::Card) {
        return true;
    }
    let m = stroke.modifiers;
    // The C0 control chords a terminal sends for Ctrl with punctuation (`Ctrl+[` is Escape). Off
    // Apple platforms `mod` is Ctrl, so `mod+[`, `mod+]` and `mod+/` would otherwise take them.
    if m.ctrl
        && !m.alt
        && !m.cmd
        && matches!(stroke.key, nsh_core::keymap::Key::Char(' ' | '[' | ']' | '\\' | '/' | '-' | '2' | '6'))
    {
        return true;
    }
    m.alt
        && !m.cmd
        && !m.ctrl
        && matches!(
            stroke.key,
            nsh_core::keymap::Key::Backspace
                | nsh_core::keymap::Key::Delete
                | nsh_core::keymap::Key::Enter
                | nsh_core::keymap::Key::Left
                | nsh_core::keymap::Key::Right
        )
        && actions.iter().all(|a| matches!(a, ActionId::NavBack | ActionId::NavForward))
}

fn scope_rank(scope: ActionScope) -> u8 {
    match scope {
        ActionScope::Card => 0,
        ActionScope::Terminal => 1,
        ActionScope::Stage => 2,
        ActionScope::Session => 3,
        ActionScope::Global => 4,
    }
}

fn resolve_active_card_id(cards: &[CardRegistration], selected: Option<u64>, tracked: bool) -> Option<u64> {
    let mut visible: Vec<(usize, &CardRegistration)> = Vec::with_capacity(cards.len());
    for (idx, card) in cards.iter().enumerate() {
        let is_vis = match card.visible {
            Some(gate) if tracked => gate.get(),
            Some(gate) => gate.get_untracked(),
            None => true,
        };
        if is_vis {
            visible.push((idx, card));
        }
    }
    if let Some(sel) = selected
        && visible.iter().any(|(_, c)| c.id == sel)
    {
        return Some(sel);
    }
    visible.into_iter().max_by_key(|(idx, c)| (c.priority, *idx)).map(|(_, c)| c.id)
}

fn current_os() -> Os {
    let built_for = if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(target_os = "ios") {
        Os::Ios
    } else if cfg!(target_os = "windows") {
        Os::Windows
    } else if cfg!(target_os = "android") {
        Os::Android
    } else {
        Os::Linux
    };
    try_os().unwrap_or(built_for)
}

/// Convenience helper: fetches `Keybindings` from NSH reactive context.
pub(crate) fn current_keybindings() -> Option<Keybindings> {
    use_context::<Keybindings>()
}

/// Wraps `build` in an isolated child owner with a [`FocusScope`] context registered on the
/// current [`SpatialNav`].
///
/// `build` must be repeatable (`Fn`) because lazy overlay hosts such as `Popover` clone and
/// remount their child element on every opening.
pub(crate) fn focus_scope<E: IntoElement + 'static>(
    zone: NavZone,
    enabled: impl Fn() -> bool + 'static,
    trap: bool,
    on_dismiss: Option<Rc<dyn Fn() -> bool>>,
    build: impl Fn() -> E + 'static,
) -> AnyElement {
    let enabled: Rc<dyn Fn() -> bool> = Rc::new(enabled);
    dynamic(move || {
        let parent = super::spatial::current_focus_scope();
        let combined_enabled: Rc<dyn Fn() -> bool> = if !trap && let Some(ref p) = parent {
            let p_en = Rc::clone(&p.enabled);
            let own_en = Rc::clone(&enabled);
            Rc::new(move || p_en() && own_en())
        } else {
            Rc::clone(&enabled)
        };
        let (scope, should_register) = if !trap
            && let Some(p) = parent
            && p.trap
        {
            (
                FocusScope { id: p.id, zone: p.zone, enabled: combined_enabled, trap: true, on_dismiss: p.on_dismiss },
                false,
            )
        } else {
            (FocusScope::new(zone, combined_enabled, trap, on_dismiss.clone()), true)
        };
        provide_context(scope.clone());
        if should_register && let Some(kb) = current_keybindings() {
            kb.nav().register_focus_scope(scope);
        }
        untracked(|| build().into_element())
    })
    .into_element()
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size};
    use nsh_testing::Headless;

    use super::*;
    use crate::keybindings::binding::PadButton;

    #[test]
    fn card_target_respects_priority_arrival_guard_and_overlay_suppression() {
        static ALLOW_COUNT: AtomicUsize = AtomicUsize::new(0);
        static OFFER_COUNT: AtomicUsize = AtomicUsize::new(0);
        static DISMISS_COUNT: AtomicUsize = AtomicUsize::new(0);
        ALLOW_COUNT.store(0, Ordering::SeqCst);
        OFFER_COUNT.store(0, Ordering::SeqCst);
        DISMISS_COUNT.store(0, Ordering::SeqCst);

        #[component]
        fn DispatchHarness() -> impl IntoElement {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::Gamepad, &[]);
            let kb = Keybindings::in_memory(cfg);
            provide_context(kb);

            kb.register_action(ActionId::NavDismiss, || {
                DISMISS_COUNT.fetch_add(1, Ordering::SeqCst);
                true
            });

            let offer_id = kb.register_card(
                CardPriority::Offer,
                CardHandlers {
                    primary: Some(Rc::new(|| {
                        OFFER_COUNT.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..CardHandlers::default()
                },
            );
            let req_id = kb.register_card(
                CardPriority::Request,
                CardHandlers {
                    primary: Some(Rc::new(|| {
                        ALLOW_COUNT.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    reject: Some(Rc::new(|| {
                        ALLOW_COUNT.fetch_add(10, Ordering::SeqCst);
                        true
                    })),
                    ..CardHandlers::default()
                },
            );

            assert_eq!(kb.active_card_id(), Some(req_id), "Request outranks Offer");
            assert!(!kb.is_active_card(offer_id));

            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::South), false));
            assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(OFFER_COUNT.load(Ordering::SeqCst), 0);

            kb.set_overlay_blocks_cards(true);
            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::East), false));
            assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(DISMISS_COUNT.load(Ordering::SeqCst), 1);

            kb.set_overlay_blocks_cards(false);
            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::East), false));
            assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 11);

            assert!(kb.dispatch_action(ActionId::CardNextCard));
            assert_eq!(kb.active_card_id(), Some(offer_id));
            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::South), false));
            assert_eq!(OFFER_COUNT.load(Ordering::SeqCst), 1);

            nsh_core::element::desktop::window().id("main").open(true).content(view)
        }

        let mut config = EngineConfig::new(Root::of::<DispatchHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let _app = Headless::start(config).unwrap();
    }

    #[test]
    fn arrival_guard_blocks_immediate_commit_on_newly_mounted_card() {
        let hit = Arc::new(AtomicUsize::new(0));
        let hit_check = hit.clone();

        #[component]
        fn GuardHarness() -> impl IntoElement {
            let cfg = KeybindingsConfig { arrival_guard_ms: 5_000, ..KeybindingsConfig::default() };
            let kb = Keybindings::in_memory(cfg);
            let called = Arc::new(AtomicUsize::new(0));
            let c1 = called.clone();
            let c2 = called.clone();
            kb.register_card(
                CardPriority::Request,
                CardHandlers {
                    primary: Some(Rc::new(move || {
                        c1.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    inspect: Some(Rc::new(move || {
                        c2.fetch_add(10, Ordering::SeqCst);
                        true
                    })),
                    ..CardHandlers::default()
                },
            );
            assert!(!kb.dispatch_action(ActionId::CardPrimary));
            assert!(kb.dispatch_action(ActionId::CardInspect));
            assert_eq!(called.load(Ordering::SeqCst), 10);
            nsh_core::element::desktop::window().id("main").open(true).content(view)
        }

        let mut config = EngineConfig::new(Root::of::<GuardHarness>());
        config.environment.os = Os::Windows;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let _app = Headless::start(config).unwrap();
        assert_eq!(hit_check.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn ios_hardware_keyboard_dispatches_cmd_t_and_cmd_d() -> Result<(), String> {
        static NEW_TAB_HITS: AtomicUsize = AtomicUsize::new(0);
        static CLOSE_HITS: AtomicUsize = AtomicUsize::new(0);
        static SPLIT_RIGHT_HITS: AtomicUsize = AtomicUsize::new(0);
        static SPLIT_DOWN_HITS: AtomicUsize = AtomicUsize::new(0);
        static DESKTOP_ONLY_HITS: AtomicUsize = AtomicUsize::new(0);
        NEW_TAB_HITS.store(0, Ordering::SeqCst);
        CLOSE_HITS.store(0, Ordering::SeqCst);
        SPLIT_RIGHT_HITS.store(0, Ordering::SeqCst);
        SPLIT_DOWN_HITS.store(0, Ordering::SeqCst);
        DESKTOP_ONLY_HITS.store(0, Ordering::SeqCst);

        #[component]
        fn IpadKeyboardHarness() -> impl IntoElement {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);
            kb.register_action(ActionId::TerminalNewTab, || {
                NEW_TAB_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            kb.register_action_when(
                ActionId::CloseFocused,
                || true,
                || {
                    CLOSE_HITS.fetch_add(1, Ordering::SeqCst);
                    true
                },
            );
            kb.register_action(ActionId::StageSplitTerminal, || {
                SPLIT_RIGHT_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            kb.register_action(ActionId::StageSplitTerminalDown, || {
                SPLIT_DOWN_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            kb.register_action(ActionId::NavPaletteSessions, || {
                DESKTOP_ONLY_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            view().flex_1().child(kb.keyboard_host()).child(nsh_base::input().test_id("ipad-term-input"))
        }

        let mut config = EngineConfig::new(Root::of::<IpadKeyboardHarness>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:ipad-term-input")?;

        // Focus the input (simulating focused terminal hidden input on iPad) and send Cmd+T/W/D.
        app.type_text("id:ipad-term-input", "ls")?;
        app.press_key("cmd+t")?;
        app.press_key("cmd+w")?;
        app.press_key("cmd+d")?;
        app.press_key("cmd+shift+d")?;
        app.press_key("cmd+k")?;

        assert_eq!(NEW_TAB_HITS.load(Ordering::SeqCst), 1, "Cmd+T should open a new tab on iPad");
        assert_eq!(CLOSE_HITS.load(Ordering::SeqCst), 1, "Cmd+W should close the focused pane on iPad");
        assert_eq!(SPLIT_RIGHT_HITS.load(Ordering::SeqCst), 1, "Cmd+D should split right on iPad");
        assert_eq!(SPLIT_DOWN_HITS.load(Ordering::SeqCst), 1, "Cmd+Shift+D should split down on iPad");
        assert_eq!(DESKTOP_ONLY_HITS.load(Ordering::SeqCst), 0, "desktop-only shortcuts stay unbound on iPad");
        Ok(())
    }

    #[test]
    fn cmd_w_only_captures_while_conditional_handler_is_active_and_falls_through_otherwise() -> Result<(), String> {
        static PANE_CLOSES: AtomicUsize = AtomicUsize::new(0);
        static WINDOW_FALLTHROUGH: AtomicUsize = AtomicUsize::new(0);
        PANE_CLOSES.store(0, Ordering::SeqCst);
        WINDOW_FALLTHROUGH.store(0, Ordering::SeqCst);

        #[component]
        fn CmdWHarness() -> impl IntoElement {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);

            let pane_focused = signal(false);
            let overlay_open = signal(false);
            let remote_screen = signal(false);

            effect(move || kb.set_overlay_blocks_cards(overlay_open.get()));
            effect(move || kb.set_remote_screen_capturing(remote_screen.get()));

            // Outer fallback listener simulates the focused OS window receiving Cmd+W whenever
            // Keybindings leaves Cmd+W unbound.
            on_key_with(
                "mod+w",
                KeyOptions { when: When::Always, over_focused: true.into(), ..KeyOptions::default() },
                move |_| {
                    WINDOW_FALLTHROUGH.fetch_add(1, Ordering::SeqCst);
                },
            );

            kb.register_action_when(
                ActionId::CloseFocused,
                move || pane_focused.get(),
                move || {
                    if pane_focused.get_untracked() {
                        PANE_CLOSES.fetch_add(1, Ordering::SeqCst);
                        true
                    } else {
                        false
                    }
                },
            );

            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(kb.keyboard_host())
                    .child(
                        nsh_base::button()
                            .test_id("focus-pane")
                            .on_press(move || pane_focused.set(true))
                            .child(text("Focus")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("blur-pane")
                            .on_press(move || pane_focused.set(false))
                            .child(text("Blur")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("toggle-overlay")
                            .on_press(move || overlay_open.update(|v| *v = !*v))
                            .child(text("Overlay")),
                    )
                    .child(
                        nsh_base::button()
                            .test_id("toggle-remote")
                            .on_press(move || remote_screen.update(|v| *v = !*v))
                            .child(text("Remote")),
                    )
            })
        }

        let mut config = EngineConfig::new(Root::of::<CmdWHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:focus-pane")?;

        // 1. Unfocused: Cmd+W must fall through to the focused OS window.
        app.press_key("cmd+w")?;
        assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 0);
        assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 1);

        // 2. Pane focused: Cmd+W is captured by the focused pane, never closing the window.
        app.press("id:focus-pane")?;
        app.press_key("cmd+w")?;
        assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
        assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 1);

        // 3. Modal overlay open over focused pane: Cmd+W is not hijacked by the background pane.
        app.press("id:toggle-overlay")?;
        app.press_key("cmd+w")?;
        assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
        assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 2);
        app.press("id:toggle-overlay")?;

        // 4. Remote screen capturing: Cmd+W stays on the local window rather than closing a pane.
        app.press("id:toggle-remote")?;
        app.press_key("cmd+w")?;
        assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
        assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 3);
        app.press("id:toggle-remote")?;

        // 5. Blurring the pane releases Cmd+W back to the focused window.
        app.press("id:blur-pane")?;
        app.press_key("cmd+w")?;
        assert_eq!(PANE_CLOSES.load(Ordering::SeqCst), 1);
        assert_eq!(WINDOW_FALLTHROUGH.load(Ordering::SeqCst), 4);
        Ok(())
    }

    #[test]
    fn terminal_shortcuts_reach_focused_terminal_even_when_card_is_active() -> Result<(), String> {
        use std::sync::{Mutex, OnceLock};

        static SENT: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
        static PRIMARY: AtomicUsize = AtomicUsize::new(0);
        static SECONDARY: AtomicUsize = AtomicUsize::new(0);
        static REJECT: AtomicUsize = AtomicUsize::new(0);
        static FALLTHROUGH_ALT_BS: AtomicUsize = AtomicUsize::new(0);
        SENT.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();
        PRIMARY.store(0, Ordering::SeqCst);
        SECONDARY.store(0, Ordering::SeqCst);
        REJECT.store(0, Ordering::SeqCst);
        FALLTHROUGH_ALT_BS.store(0, Ordering::SeqCst);

        #[component]
        fn TerminalShortcutHarness() -> impl IntoElement {
            let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
            provide_context(kb);

            // Simulates a focused text input receiving Option+Delete when no card captures it.
            on_key_with(
                "alt+backspace",
                KeyOptions { when: When::Always, ..KeyOptions::default() },
                move |_| {
                    FALLTHROUGH_ALT_BS.fetch_add(1, Ordering::SeqCst);
                },
            );

            let show_card = signal(true);
            let term_ref = element_ref();
            kb.track_terminal_focus(term_ref);

            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(kb.keyboard_host())
                    .child(dynamic(move || {
                        show_card.get().then(|| {
                            kb.register_card(
                                CardPriority::Request,
                                CardHandlers {
                                    primary: Some(Rc::new(|| {
                                        PRIMARY.fetch_add(1, Ordering::SeqCst);
                                        true
                                    })),
                                    secondary: Some(Rc::new(|| {
                                        SECONDARY.fetch_add(1, Ordering::SeqCst);
                                        true
                                    })),
                                    reject: Some(Rc::new(|| {
                                        REJECT.fetch_add(1, Ordering::SeqCst);
                                        true
                                    })),
                                    ..CardHandlers::default()
                                },
                            );
                            text("card")
                        })
                    }))
                    .child(nsh_base::input().test_id("composer").h(px(32.0)))
                    .child(
                        nsh_base::button()
                            .test_id("hide-card")
                            .on_press(move || show_card.set(false))
                            .child(text("Hide")),
                    )
                    .child(
                        view().element_ref(&term_ref).flex_1().child(
                            nsh_base::terminal().test_id("term").flex_1().on_data(move |data: &SharedString| {
                                SENT.get().unwrap().lock().unwrap().push(data.to_string());
                            }),
                        ),
                    )
            })
        }

        let mut config = EngineConfig::new(Root::of::<TerminalShortcutHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:term")?;

        // Focus the terminal while an active card is mounted: all terminal shortcuts must reach it.
        app.press("id:term")?;
        let cases = [
            ("alt+backspace", "\x1b\x7f"),
            ("alt+delete", "\x1bd"),
            ("alt+enter", "\x1b\r"),
            ("shift+alt+enter", "\x1b\r"),
            ("shift+enter", "\x1b\r"),
            ("cmd+backspace", "\x15"),
            ("cmd+delete", "\x0b"),
            ("cmd+left", "\x01"),
            ("cmd+right", "\x05"),
            ("alt+tab", "\x1b\t"),
            ("shift+alt+tab", "\x1b\x1b[Z"),
            ("shift+backspace", "\x7f"),
            ("ctrl+backspace", "\x08"),
            ("ctrl+alt+backspace", "\x1b\x08"),
            ("ctrl+space", "\x00"),
            ("ctrl+shift+2", "\x00"),
            ("ctrl+[", "\x1b"),
            ("ctrl+\\", "\x1c"),
            ("ctrl+]", "\x1d"),
            ("ctrl+6", "\x1e"),
            ("ctrl+shift+6", "\x1e"),
            ("ctrl+-", "\x1f"),
            ("ctrl+shift+-", "\x1f"),
            ("ctrl+/", "\x1f"),
            ("ctrl+shift+/", "\x7f"),
            ("insert", "\x1b[2~"),
            ("shift+insert", "\x1b[2;2~"),
        ];
        for (key, expected) in cases {
            SENT.get().unwrap().lock().unwrap().clear();
            app.press_key(key)?;
            let got = SENT.get().unwrap().lock().unwrap().join("");
            assert_eq!(got, expected, "expected {key} to send {expected:?}, got {got:?}");
        }
        assert_eq!(PRIMARY.load(Ordering::SeqCst), 0);
        assert_eq!(SECONDARY.load(Ordering::SeqCst), 0);
        assert_eq!(REJECT.load(Ordering::SeqCst), 0);

        // Moving focus to the composer while the card is active restores card chords.
        app.type_text("id:composer", "hi")?;
        app.press_key("alt+enter")?;
        app.press_key("alt+shift+enter")?;
        app.press_key("alt+backspace")?;
        assert_eq!(PRIMARY.load(Ordering::SeqCst), 1);
        assert_eq!(SECONDARY.load(Ordering::SeqCst), 1);
        assert_eq!(REJECT.load(Ordering::SeqCst), 1);

        // Once the card is gone, Option+Delete is no longer captured by Keybindings.
        app.press("id:hide-card")?;
        app.type_text("id:composer", "!")?;
        app.press_key("alt+backspace")?;
        assert_eq!(REJECT.load(Ordering::SeqCst), 1);
        assert_eq!(FALLTHROUGH_ALT_BS.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn non_apple_alt_arrows_reach_focused_terminal_instead_of_nav_history() -> Result<(), String> {
        use std::sync::{Mutex, OnceLock};

        static SENT: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
        static BACK: AtomicUsize = AtomicUsize::new(0);
        static FORWARD: AtomicUsize = AtomicUsize::new(0);
        SENT.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap().clear();
        BACK.store(0, Ordering::SeqCst);
        FORWARD.store(0, Ordering::SeqCst);

        #[component]
        fn LinuxAltArrowHarness() -> impl IntoElement {
            let kb = Keybindings::in_memory(KeybindingsConfig::default());
            provide_context(kb);
            kb.register_action(ActionId::NavBack, || {
                BACK.fetch_add(1, Ordering::SeqCst);
                true
            });
            kb.register_action(ActionId::NavForward, || {
                FORWARD.fetch_add(1, Ordering::SeqCst);
                true
            });

            let term_ref = element_ref();
            kb.track_terminal_focus(term_ref);

            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(kb.keyboard_host())
                    .child(nsh_base::input().test_id("composer").h(px(32.0)))
                    .child(
                        view().element_ref(&term_ref).flex_1().child(
                            nsh_base::terminal().test_id("term").flex_1().on_data(move |data: &SharedString| {
                                SENT.get().unwrap().lock().unwrap().push(data.to_string());
                            }),
                        ),
                    )
            })
        }

        let mut config = EngineConfig::new(Root::of::<LinuxAltArrowHarness>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:term")?;

        app.press("id:term")?;
        app.press_key("alt+left")?;
        app.press_key("alt+right")?;
        // Off Apple, `mod+[` / `mod+]` are Ctrl+[ / Ctrl+], which the terminal sends as ESC / GS.
        app.press_key("ctrl+[")?;
        app.press_key("ctrl+]")?;
        assert_eq!(SENT.get().unwrap().lock().unwrap().join(""), "\x1bb\x1bf\x1b\x1d");
        assert_eq!(BACK.load(Ordering::SeqCst), 0);
        assert_eq!(FORWARD.load(Ordering::SeqCst), 0);

        app.type_text("id:composer", "hi")?;
        app.press_key("alt+left")?;
        app.press_key("alt+right")?;
        assert_eq!(BACK.load(Ordering::SeqCst), 1);
        assert_eq!(FORWARD.load(Ordering::SeqCst), 1);
        app.press_key("ctrl+[")?;
        app.press_key("ctrl+]")?;
        assert_eq!(BACK.load(Ordering::SeqCst), 2);
        assert_eq!(FORWARD.load(Ordering::SeqCst), 2);
        Ok(())
    }
}
