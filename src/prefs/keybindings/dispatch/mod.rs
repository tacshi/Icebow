//! Reactive keybindings store, scoped action dispatch bus, active card target stack, arrival
//! safety guard, NSH keyboard bridge, and pluggable input-plugin extension seam.

use crate::i18n::tr;
use std::{
    cell::Cell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use nsh_core::{
    keymap::{Keystroke, When},
    platform::Os,
    prelude::*,
    time::unix_ms,
};
use tokio::sync::mpsc::UnboundedReceiver;
use web_time::Instant;

use super::{
    binding::Binding,
    catalog::{ActionId, ActionScope, PluginPresetSpec, Preset},
    layer::{KeysOf, OverlayKeys},
    spatial::{FocusScope, NavAction, NavMode, NavZone, SpatialNav},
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

/// Icon hint contributed by an input plugin, mapped to `crate::ui::Icon` at the UI layer so
/// `prefs` stays decoupled from `ui`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputPluginIcon {
    Remote,
}

/// Display metadata for an action's primary shortcut badge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionBadge {
    pub(crate) label: SharedString,
    pub(crate) plugin_icon: Option<InputPluginIcon>,
}

/// Which input family the user interacted with most recently, used to choose between keyboard
/// and plugin badges when multiple are bound to an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LastInput {
    Keyboard,
    Plugin(&'static str),
}

/// Descriptor registered by a desktop input plugin (such as `tv-remote`) to contribute trigger
/// formatting, a shortcut preset, recorder UI hints, and OS keystroke suppression without adding
/// hardware-specific logic to core keybindings.
#[derive(Clone)]
pub(crate) struct InputPluginSpec {
    pub(crate) plugin_id: &'static str,
    pub(crate) namespace: &'static str,
    pub(crate) icon: InputPluginIcon,
    pub(crate) recorder_prompt: &'static str,
    pub(crate) display_trigger: fn(&str) -> Option<String>,
    /// Whether the device in use can send a trigger: the buttons of some never get here.
    pub(crate) can_send: Rc<dyn Fn(&str) -> bool>,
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
    Reply = 3,
    /// What can be done with something shown beside the session, which waits while the session offers
    /// or asks something itself.
    Steps = 4,
    Offer = 5,
    Request = 6,
    PlanSurface = 7,
}

/// Handlers for semantic button slots on a mounted interactive card.
/// Each closure returns `true` if it performed an action (false if disabled/unavailable).
#[derive(Clone, Default)]
pub(crate) struct CardHandlers {
    pub(crate) primary: Option<Rc<dyn Fn() -> bool>>,
    /// The words for what `primary` does, where a hint has the room to say so.
    pub(crate) primary_says: Option<&'static str>,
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
    /// Whether it is in the Stage. The remote's Stage mode acts on those cards alone.
    in_stage: bool,
    in_overlay: bool,
    /// Innermost trapping [`FocusScope`] enclosing this card when it registered, if any.
    trap_scope_id: Option<u64>,
    handlers: CardHandlers,
}

type ActionHandler = Rc<dyn Fn() -> bool>;
type ActionGate = Rc<dyn Fn() -> bool>;

#[derive(Clone)]
struct RegisteredHandler {
    id: u64,
    in_overlay: bool,
    active: Option<ActionGate>,
    /// Goes ahead of the active card, for a button they share.
    before_cards: bool,
    run: ActionHandler,
}
type PluginCaptureCallback = Rc<dyn Fn(Binding)>;
type FeedScroll = Rc<dyn Fn(f32)>;
type FeedScrollEntry = (u64, Option<Memo<bool>>, FeedScroll);
type ScopedHook = Option<(u64, Rc<dyn Fn()>)>;

/// Reactive, `Copy` handle for Icebow's customizable keybindings, generalized spatial navigation,
/// card action stack, live recorder, and input-plugin registry.
#[derive(Clone, Copy)]
pub(crate) struct Keybindings {
    config: Signal<KeybindingsConfig>,
    folder: Stored<Option<PathBuf>>,
    revision: Signal<u64>,
    nav: SpatialNav,
    input_plugins: Stored<Vec<InputPluginSpec>>,
    plugins_version: Signal<u64>,
    last_input: Signal<LastInput>,
    used_shortcut: Signal<bool>,
    keys_of: Signal<KeysOf>,
    /// Whether the composer currently owns `OK`/`Enter` and `Back` confirmation.
    composer_confirm_active: Signal<bool>,
    /// Whether the Line holds anything not sent yet, or words still being heard.
    line_in_use: Signal<bool>,
    /// Active quick-bind modal target (opened by right-click -> "Bind key..." on any button).
    quick_bind: Signal<Option<ActionId>>,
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
    stage_scrolls: Stored<Vec<FeedScrollEntry>>,
    on_open_shortcuts: Stored<ScopedHook>,
    on_blur_empty_composer: Stored<ScopedHook>,
    external_mic_providers: Stored<Vec<(&'static str, ExternalMicProvider)>>,
    on_external_mic_press: Stored<ScopedHook>,
    on_external_mic_release: Stored<ScopedHook>,
    on_external_mic_double_tap: Stored<ScopedHook>,
    on_wake_app: Stored<Option<Rc<dyn Fn()>>>,
}

impl Keybindings {
    /// Loads `keybindings.json` from `folder` and starts AppKit beep suppression when running on a
    /// real desktop session.
    pub(crate) fn start(folder: PathBuf) -> Self {
        let initial = KeybindingsConfig::read(&folder);
        let kb = Self::from_config(initial, Some(folder));
        if is_desktop() && HARDWARE_INPUT_ENABLED.load(Ordering::Relaxed) {
            super::macos_beep::install();
        }
        kb
    }

    /// Creates an in-memory `Keybindings` instance (for headless tests without disk or hardware
    /// hooks).
    #[cfg(test)]
    pub(crate) fn in_memory(config: KeybindingsConfig) -> Self {
        Self::from_config(config, None)
    }

    fn from_config(config: KeybindingsConfig, folder: Option<PathBuf>) -> Self {
        let keys_of = signal(KeysOf::default());
        Self {
            config: signal(config),
            folder: stored(folder),
            revision: signal(1),
            nav: SpatialNav::new(keys_of),
            input_plugins: stored(Vec::new()),
            plugins_version: signal(0),
            last_input: signal(LastInput::Keyboard),
            used_shortcut: signal(false),
            keys_of,
            composer_confirm_active: signal(false),
            line_in_use: signal(false),
            quick_bind: signal(None),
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
            stage_scrolls: stored(Vec::new()),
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
    pub(crate) fn format_binding(self, binding: &Binding, os: Os) -> String {
        let _ = self.plugins_version.get();
        self.format_binding_untracked(binding, os)
    }

    fn format_binding_untracked(self, binding: &Binding, os: Os) -> String {
        binding.display_with(os, |raw| {
            let ns = raw.split_once(':').map(|(ns, _)| ns)?;
            self.input_plugins
                .try_with(|list| {
                    list.iter().find(|entry| entry.namespace == ns).and_then(|entry| (entry.display_trigger)(raw))
                })
                .flatten()
        })
    }

    /// Whether the device in use has what `binding` asks for. A key always does.
    pub(crate) fn can_be_sent(self, binding: &Binding) -> bool {
        let Binding::Plugin(raw) = binding else { return true };
        let can_send = self.input_plugins.try_with(|list| {
            list.iter().find(|entry| binding.is_plugin_namespace(entry.namespace)).map(|entry| entry.can_send.clone())
        });
        can_send.flatten().is_none_or(|can_send| can_send(raw))
    }

    /// Returns the icon contributed by the input plugin owning `binding`, if any.
    pub(crate) fn plugin_icon_for_binding(self, binding: &Binding) -> Option<InputPluginIcon> {
        let _ = self.plugins_version.get();
        let ns = binding.plugin_namespace()?;
        self.input_plugins
            .try_with(|list| list.iter().find(|entry| entry.namespace == ns).map(|entry| entry.icon))
            .flatten()
    }

    /// Returns an active input plugin's recorder icon & prompt when a plugin device is connected
    /// or its preset is selected.
    pub(crate) fn active_recorder_hint(self) -> Option<(InputPluginIcon, &'static str)> {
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
            Preset::Plugin(ref key) => {
                if self.plugin_presets().iter().any(|p| p.key == key) {
                    key.clone()
                } else {
                    "default".to_owned()
                }
            }
        }
    }

    pub(crate) fn effective_preset_about(self) -> SharedString {
        let preset = self.preset();
        let presets = self.plugin_presets();
        let usual = || tr("app.prefs_keybindings.desktop_keyboard_shortcuts");
        match preset {
            Preset::Default => usual(),
            Preset::Plugin(ref key) => presets.iter().find(|p| p.key == key).map_or_else(usual, |p| p.about.into()),
        }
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

    pub(crate) fn last_input(self) -> LastInput {
        self.last_input.get()
    }

    pub(crate) fn has_any_plugin_bindings(self, namespace: &str) -> bool {
        let current_os = current_os();
        let presets = self.plugin_presets();
        self.config.with(|cfg| cfg.has_any_plugin_bindings(namespace, current_os, &presets))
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
        let callbacks: Vec<_> = self
            .input_plugins
            .try_with(|list| list.iter().map(|e| Rc::clone(&e.on_binding_added)).collect())
            .unwrap_or_default();
        for cb in callbacks {
            cb(&added);
        }
    }

    /// Has `list` be all the bindings of `action`, unless one of them is another action's: gives
    /// back that one and whose it is.
    pub(crate) fn give_bindings(self, action: ActionId, list: Vec<Binding>) -> Result<(), (Binding, ActionId)> {
        let current_os = current_os();
        let presets = self.plugin_presets_untracked();
        let mut went = Ok(());
        self.keep(|cfg| went = cfg.give_bindings(action, list, current_os, &presets));
        went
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

    /// Whether inline keycap/plugin badges should render on active card buttons right now.
    pub(crate) fn show_card_badges(self) -> bool {
        if !is_desktop() {
            return false;
        }
        match self.badge_mode() {
            BadgeMode::Always => true,
            BadgeMode::Off => false,
            BadgeMode::Auto => {
                self.any_plugin_connected()
                    || self.effective_preset_key() != "default"
                    || self.has_any_overrides()
                    || self.used_shortcut.get()
            }
        }
    }

    /// Best single display label + input kind for `action` (adapting between keyboard and
    /// registered input plugins based on connected hardware, active preset, and last input).
    pub(crate) fn primary_badge_info(self, action: ActionId) -> Option<ActionBadge> {
        let current_os = current_os();
        let presets = self.plugin_presets();
        let mut list = self.config.with(|cfg| cfg.bindings_for(action, current_os, &presets));
        list.retain(|binding| self.can_be_sent(binding) && !self.is_taken_from(action, binding));
        if list.is_empty() {
            return None;
        }
        let last = self.last_input.get();
        let preset = self.preset();
        let preferred_plugin_ns: Option<&str> = if let LastInput::Plugin(ns) = last {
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

        let chosen = if let Some(ns) = preferred_plugin_ns {
            list.iter().find(|b| b.is_plugin_namespace(ns)).or_else(|| list.first())
        } else {
            list.iter().find(|b| b.is_key()).or_else(|| list.first())
        }?;
        let plugin_icon = self.plugin_icon_for_binding(chosen);
        Some(ActionBadge { label: SharedString::from(self.format_binding(chosen, current_os)), plugin_icon })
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
        let id = next_id();
        self.on_open_shortcuts.replace(Some((id, Rc::new(handler))));
        cleanup(move || {
            let _ = self.on_open_shortcuts.try_with(|slot| {
                if slot.as_ref().is_some_and(|(cur, _)| *cur == id) {
                    *slot = None;
                }
            });
        });
    }

    pub(crate) fn open_shortcuts_settings(self) {
        let _ = self.quick_bind.try_set(None);
        let cb = self.on_open_shortcuts.try_with(|slot| slot.as_ref().map(|(_, cb)| Rc::clone(cb))).flatten();
        if let Some(cb) = cb {
            cb();
        }
    }

    pub(crate) fn set_blur_empty_composer(self, handler: impl Fn() + 'static) {
        let id = next_id();
        self.on_blur_empty_composer.replace(Some((id, Rc::new(handler))));
        cleanup(move || {
            let _ = self.on_blur_empty_composer.try_with(|slot| {
                if slot.as_ref().is_some_and(|(cur, _)| *cur == id) {
                    *slot = None;
                }
            });
        });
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
        let id = next_id();
        self.on_external_mic_press.replace(Some((id, Rc::new(on_press))));
        self.on_external_mic_release.replace(Some((id, Rc::new(on_release))));
        self.on_external_mic_double_tap.replace(Some((id, Rc::new(on_double_tap))));
        cleanup(move || {
            let clear = |slot: &mut ScopedHook| {
                if slot.as_ref().is_some_and(|(cur, _)| *cur == id) {
                    *slot = None;
                }
            };
            let _ = self.on_external_mic_press.try_with(clear);
            let _ = self.on_external_mic_release.try_with(clear);
            let _ = self.on_external_mic_double_tap.try_with(clear);
        });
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
        let cb = self.on_external_mic_release.try_with(|slot| slot.as_ref().map(|(_, cb)| Rc::clone(cb))).flatten();
        if let Some(cb) = cb {
            cb();
        }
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
        if self.is_recording.get_untracked()
            || self.quick_bind.with_untracked(Option::is_some)
            || untracked(|| self.remote_screen_capturing.try_get()).unwrap_or(false)
        {
            return false;
        }
        if self.nav.dispatch_mic(pressed) {
            return true;
        }
        if pressed {
            let cb = self.on_external_mic_press.try_with(|slot| slot.as_ref().map(|(_, cb)| Rc::clone(cb))).flatten();
            if let Some(cb) = cb {
                cb();
                return true;
            }
            return self.dispatch_trigger(&Binding::Plugin(canonical), false);
        }
        let cb = self.on_external_mic_release.try_with(|slot| slot.as_ref().map(|(_, cb)| Rc::clone(cb))).flatten();
        if let Some(cb) = cb {
            cb();
            true
        } else {
            false
        }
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
        if self.is_recording.get_untracked()
            || self.quick_bind.with_untracked(Option::is_some)
            || untracked(|| self.remote_screen_capturing.try_get()).unwrap_or(false)
        {
            return false;
        }
        if self.nav.dispatch_mic(true) {
            return true;
        }
        let cb = self.on_external_mic_double_tap.try_with(|slot| slot.as_ref().map(|(_, cb)| Rc::clone(cb))).flatten();
        if let Some(cb) = cb {
            cb();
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
        self.set_stage_scroll_when(PaneActive::current(), handler);
    }

    pub(crate) fn set_stage_scroll_when(self, visible: Option<Memo<bool>>, handler: impl Fn(f32) + 'static) {
        let id = next_id();
        let cb: FeedScroll = Rc::new(handler);
        self.stage_scrolls.with(|list| list.push((id, visible, cb)));
        cleanup(move || {
            let _ = self.stage_scrolls.try_with(|list| list.retain(|(entry_id, _, _)| *entry_id != id));
        });
    }

    pub(crate) fn has_stage_scroll(self) -> bool {
        self.stage_scrolls
            .try_with(|list| list.iter().rev().any(|(_, visible, _)| visible.is_none_or(|gate| gate.get_untracked())))
            .unwrap_or(false)
    }

    pub(crate) fn scroll_stage(self, delta: f32) -> bool {
        let target = self
            .stage_scrolls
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

    // --- Live capture for recorder ---------------------------------------------------------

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
        if cleared {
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

    pub(crate) fn set_keys_of(self, keys_of: KeysOf) {
        if self.keys_of.get_untracked() != keys_of {
            self.keys_of.set(keys_of);
        }
    }

    /// Whether an overlay keeps the sessions from their shortcuts.
    pub(crate) fn sessions_are_covered(self) -> bool {
        self.keys_of.get().covers_sessions()
    }

    pub(crate) fn set_composer_confirm_active(self, active: bool) {
        if self.composer_confirm_active.get_untracked() != active {
            self.composer_confirm_active.set(active);
        }
    }

    pub(crate) fn set_line_in_use(self, in_use: bool) {
        if self.line_in_use.get_untracked() != in_use {
            self.line_in_use.set(in_use);
        }
    }

    pub(crate) fn line_in_use(self) -> bool {
        self.line_in_use.get()
    }

    /// Whether a plugin's button for [`ActionId::SessionSettle`] would reach a session now: the one
    /// highlighted in the list, whatever goes on in the open one, or else the open one, unless a card
    /// there asks for an answer or the Line holds something. Neither while anything lies over them.
    pub(crate) fn can_settle_now(self) -> bool {
        let reaches = match self.nav.mode() {
            NavMode::Session => !self.line_in_use.get() && !self.a_card_asks(),
            NavMode::Navigate => self.nav.on_list(),
            NavMode::Stage => false,
        };
        reaches && self.nothing_over_sessions()
    }

    /// Whether a plugin's buttons are about the open session now: in none of the modes that move
    /// around the window, and with nothing over the sessions.
    pub(crate) fn on_open_session(self) -> bool {
        self.nav.mode() == NavMode::Session && self.nothing_over_sessions()
    }

    fn nothing_over_sessions(self) -> bool {
        self.keys_of.get() == KeysOf::Sessions && self.nav.active_trapping_scope_id().is_none()
    }

    /// Whether a card in view asks for an answer. The others stay long after anyone is done with them,
    /// as a notice does, or an offer that can't be turned down, such as to resume a stopped session.
    fn a_card_asks(self) -> bool {
        let _ = self.cards_version.get();
        let reach = CardReach::of(self.keys_of.get(), self.nav.mode(), None);
        self.cards.with(|cards| {
            cards.iter().any(|card| {
                let asks = card.priority > CardPriority::Offer
                    || (card.priority == CardPriority::Offer && card.handlers.reject.is_some());
                asks && reach.covers(card) && card.visible.is_none_or(|gate| gate.get())
            })
        })
    }

    // --- Scoped action & card registration -------------------------------------------------

    pub(crate) fn register_action(self, action: ActionId, handler: impl Fn() -> bool + 'static) {
        self.register_action_entry(action, None, false, handler);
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
        self.register_action_entry(action, Some(Rc::new(active)), false, handler);
    }

    /// Registers what [`ActionId::NavDismiss`] closes first while it is `open`, ahead of a card that the
    /// same button would turn down: a remote's Back, or the keys that stand for it in the remote's
    /// preset. A draft waiting to be sent goes before it, and Escape is left alone without a remote.
    pub(crate) fn register_dismissed_first(self, open: impl Fn() -> bool + 'static, close: impl Fn() + 'static) {
        let by_remote =
            move || matches!(self.last_input.get(), LastInput::Plugin(_)) || self.effective_preset_key() != "default";
        let active = move || open() && !self.composer_confirm_active.get() && by_remote();
        self.register_action_entry(ActionId::NavDismiss, Some(Rc::new(active)), true, move || {
            close();
            true
        });
    }

    fn register_action_entry(
        self,
        action: ActionId,
        active: Option<ActionGate>,
        before_cards: bool,
        handler: impl Fn() -> bool + 'static,
    ) {
        let id = next_id();
        let run = Rc::new(handler);
        let entry = RegisteredHandler { id, in_overlay: OverlayKeys::here(), active, before_cards, run };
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

    /// The actions `trigger` is bound to.
    fn bound_to(self, trigger: &Binding) -> Vec<ActionId> {
        let os = current_os();
        let presets = self.plugin_presets();
        self.config.with(|cfg| {
            let does = |action: &ActionId| {
                cfg.bindings_for(*action, os, &presets).iter().any(|binding| binding.same_trigger(trigger, os))
            };
            ActionId::ALL.into_iter().filter(does).collect()
        })
    }

    /// Whether `trigger` now closes something ahead of the active card.
    fn dismisses_first(self, trigger: &Binding) -> bool {
        let _ = self.handlers_version.get();
        let keys_of = self.keys_of.get();
        let gates: Vec<ActionGate> = self.handlers.with(|map| {
            let entries = map.get(&ActionId::NavDismiss).into_iter().flatten();
            entries
                .filter(|entry| entry.before_cards && keys_of.reaches(entry.in_overlay))
                .filter_map(|entry| entry.active.clone())
                .collect()
        });
        gates.iter().any(|open| open()) && self.bound_to(trigger).contains(&ActionId::NavDismiss)
    }

    /// Whether `trigger` now does something else ahead of `action`, whose badge then can't name it.
    fn is_taken_from(self, action: ActionId, trigger: &Binding) -> bool {
        let by_card = || {
            let mut on_card = self.bound_to(trigger);
            on_card.retain(|other| other.scope() == ActionScope::Card);
            self.active_card_handles(&on_card)
        };
        (action != ActionId::NavDismiss && self.dismisses_first(trigger)) || (action.yields_to_card() && by_card())
    }

    /// Whether [`Self::dispatch_action`] would find a handler for `action` now, also from an overlay.
    pub(crate) fn has_active_handler(self, action: ActionId) -> bool {
        let keys_of = if action.conditional_capture() { self.keys_of.get() } else { KeysOf::Sessions };
        self.a_handler_is_active(&[action], keys_of)
    }

    fn has_multiple_visible_cards(self) -> bool {
        let _ = self.cards_version.get();
        let keys_of = self.keys_of.get();
        let reach = CardReach::of(keys_of, self.nav.mode(), self.nav.active_trapping_scope_id());
        self.cards
            .try_with(|cards| {
                cards.iter().filter(|c| reach.covers(c) && c.visible.is_none_or(|gate| gate.get())).take(2).count() >= 2
            })
            .unwrap_or(false)
    }

    fn any_conditional_handler_active(self, actions: &[ActionId]) -> bool {
        let keys_of = self.keys_of.get();
        if self.is_recording.get() || self.quick_bind.with(Option::is_some) || keys_of == KeysOf::Nobody {
            return false;
        }
        if actions.iter().any(|a| matches!(a, ActionId::CardPrevCard | ActionId::CardNextCard))
            && self.has_multiple_visible_cards()
        {
            return true;
        }
        if actions.iter().any(|a| a.scope() == ActionScope::Card) && self.active_card_handles(actions) {
            return true;
        }
        self.a_handler_is_active(actions, keys_of)
    }

    fn a_handler_is_active(self, actions: &[ActionId], keys_of: KeysOf) -> bool {
        let _ = self.handlers_version.get();
        let predicates: Vec<Option<ActionGate>> = self
            .handlers
            .try_with(|map| {
                actions
                    .iter()
                    .flat_map(|action| map.get(action).into_iter().flatten())
                    .filter(|entry| keys_of.reaches(entry.in_overlay))
                    .map(|entry| entry.active.clone())
                    .collect()
            })
            .unwrap_or_default();
        let mut active = false;
        for pred in predicates {
            // Evaluate every predicate so reactive dependencies stay tracked across focus changes.
            if pred.is_none_or(|check| check()) {
                active = true;
            }
        }
        active
    }

    pub(crate) fn register_card(self, priority: CardPriority, handlers: CardHandlers) -> u64 {
        self.register_card_when(PaneActive::current(), priority, handlers)
    }

    /// Like [`Self::register_card`], for a card that takes actions only while `visible` holds.
    pub(crate) fn register_card_when(
        self,
        visible: Option<Memo<bool>>,
        priority: CardPriority,
        handlers: CardHandlers,
    ) -> u64 {
        let id = next_id();
        let mounted_at_ms = unix_ms();
        let current_scope = super::spatial::current_focus_scope();
        let in_stage = current_scope.as_ref().is_some_and(|scope| scope.zone == NavZone::Stage);
        let trap_scope_id = current_scope.filter(|scope| scope.trap).map(|scope| scope.id);
        let in_overlay = OverlayKeys::here();
        self.cards.with(|cards| {
            cards.push(CardRegistration {
                id,
                priority,
                mounted_at_ms,
                visible,
                in_stage,
                in_overlay,
                trap_scope_id,
                handlers,
            });
        });
        self.cards_version.update(|v| *v = v.wrapping_add(1));

        if visible.is_none_or(|gate| gate.get_untracked())
            && matches!(priority, CardPriority::Request | CardPriority::Offer | CardPriority::PlanSurface)
            && self.config.with_untracked(|cfg| cfg.couch_mode)
        {
            let cb = self.on_blur_empty_composer.try_with(|slot| slot.as_ref().map(|(_, cb)| Rc::clone(cb))).flatten();
            if let Some(cb) = cb {
                cb();
            }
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
        let keys_of = self.keys_of.get();
        // The composer that confirms is one of the sessions'.
        if self.composer_confirm_active.get() && !keys_of.covers_sessions() {
            return None;
        }
        let selected = self.selected_card.get();
        let reach = CardReach::of(keys_of, self.nav.mode(), self.nav.active_trapping_scope_id());
        self.cards.with(|cards| resolve_active_card_id(cards, selected, reach, true))
    }

    /// What the active card's primary action does, when it has words for it.
    pub(crate) fn active_card_says(self) -> Option<SharedString> {
        let active_id = self.active_card_id()?;
        let says =
            self.cards.with(|cards| cards.iter().find(|c| c.id == active_id).and_then(|c| c.handlers.primary_says))?;
        Some(tr(says))
    }

    pub(crate) fn is_active_card(self, card_id: u64) -> bool {
        self.active_card_id() == Some(card_id)
    }

    fn card_reach_untracked(self) -> CardReach {
        CardReach::of(
            self.keys_of.get_untracked(),
            self.nav.mode_untracked(),
            self.nav.active_trapping_scope_id_untracked(),
        )
    }

    fn step_selected_card(self, dir: isize) -> bool {
        let reach = self.card_reach_untracked();
        let next = self.cards.with(|cards| {
            let visible_ids: Vec<u64> = cards
                .iter()
                .filter(|c| reach.covers(c) && c.visible.is_none_or(|gate| gate.get_untracked()))
                .map(|c| c.id)
                .collect();
            if visible_ids.len() < 2 {
                return None;
            }
            let current = resolve_active_card_id(cards, self.selected_card.get_untracked(), reach, false)?;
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

        let keys_of = if action.conditional_capture() { self.keys_of.get_untracked() } else { KeysOf::Sessions };
        let mut candidates: Vec<RegisteredHandler> = self
            .handlers
            .with(|map| map.get(&action).map(|list| list.iter().rev().cloned().collect()))
            .unwrap_or_default();
        candidates.sort_by_key(|entry| !entry.before_cards);
        for entry in candidates.into_iter().filter(|entry| keys_of.reaches(entry.in_overlay)) {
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
        let guard_ms = self.config.with_untracked(|cfg| cfg.arrival_guard_ms) as f64;
        let now = unix_ms();
        let selected = self.selected_card.get_untracked();
        let reach = self.card_reach_untracked();
        let target = self.cards.with(|cards| {
            let active_id = resolve_active_card_id(cards, selected, reach, false)?;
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
            && !self.keys_of.get_untracked().covers_sessions()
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
        if self.is_recording.get_untracked()
            || self.quick_bind.with_untracked(Option::is_some)
            || untracked(|| self.remote_screen_capturing.try_get()).unwrap_or(false)
        {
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
        let mut matched = untracked(|| self.bound_to(trigger));
        matched.retain(|action| !repeat || action.repeats_on_hold());
        if !repeat && untracked(|| self.dismisses_first(trigger)) && self.dispatch_action(ActionId::NavDismiss) {
            return true;
        }
        // On the list a button that settles is about the session highlighted there, and never answers
        // a card of the open one. Elsewhere a card that asks has it first.
        if matches!(trigger, Binding::Plugin(_)) && matched.contains(&ActionId::SessionSettle) {
            let (settles, on_list) = untracked(|| (self.can_settle_now(), self.nav.on_list()));
            matched.retain(|action| match action {
                ActionId::SessionSettle => settles,
                other => !on_list || other.scope() != ActionScope::Card,
            });
        }
        let composer_confirm =
            self.composer_confirm_active.get_untracked() && !self.keys_of.get_untracked().covers_sessions();
        matched.sort_by_key(|action| {
            if composer_confirm
                && matches!(action, ActionId::ComposerSend | ActionId::ComposerSendTo | ActionId::NavDismiss)
            {
                0
            } else {
                scope_rank(action.scope()) + 1
            }
        });
        // A card only just come does not take its keys yet. One pressed for it is not a wish to ask
        // someone else.
        let on_card: Vec<ActionId> = matched.iter().copied().filter(|a| a.scope() == ActionScope::Card).collect();
        let is_cards = !composer_confirm && untracked(|| self.active_card_handles(&on_card));
        for action in matched {
            if is_cards && action.yields_to_card() {
                continue;
            }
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
    let all_terminal = actions.iter().all(|a| a.scope() == ActionScope::Terminal);
    if m == nsh_core::keymap::Modifiers::default() && matches!(stroke.key, nsh_core::keymap::Key::F(_)) && !all_terminal
    {
        return true;
    }
    // The C0 control chords a terminal sends for Ctrl with punctuation (`Ctrl+[` is Escape). Off
    // Apple platforms `mod` is Ctrl, so `mod+[`, `mod+]` and `mod+/` (plus unmodified `Ctrl+<letter>`)
    // would otherwise take them away from the running shell or TUI.
    if m.ctrl
        && !m.alt
        && !m.cmd
        && matches!(stroke.key, nsh_core::keymap::Key::Char(' ' | '[' | ']' | '\\' | '/' | '-' | '2' | '6'))
    {
        return true;
    }
    if !apple_keys()
        && m.ctrl
        && !m.alt
        && !m.cmd
        && !m.shift
        && !all_terminal
        && matches!(stroke.key, nsh_core::keymap::Key::Char(c) if c.is_ascii_alphabetic() || c == '.')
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

/// Which cards card actions can go to.
#[derive(Clone, Copy)]
struct CardReach {
    keys_of: KeysOf,
    /// The Stage's cards alone, unless an overlay lies over it: the remote's Stage mode acts on those,
    /// and the Stage may lie over the session's.
    stage_only: bool,
    /// Topmost active trapping focus scope (such as an open dropdown popover or modal); cards
    /// registered outside that scope wait until it closes.
    active_trap: Option<u64>,
}

impl CardReach {
    fn of(keys_of: KeysOf, mode: NavMode, active_trap: Option<u64>) -> Self {
        Self { keys_of, stage_only: mode == NavMode::Stage || keys_of == KeysOf::Stage, active_trap }
    }

    fn covers(self, card: &CardRegistration) -> bool {
        self.keys_of.reaches(card.in_overlay)
            && (card.in_stage || card.in_overlay || !self.stage_only)
            && self.active_trap.is_none_or(|trap_id| card.trap_scope_id == Some(trap_id))
    }
}

fn resolve_active_card_id(
    cards: &[CardRegistration],
    selected: Option<u64>,
    reach: CardReach,
    tracked: bool,
) -> Option<u64> {
    let mut visible: Vec<(usize, &CardRegistration)> = Vec::with_capacity(cards.len());
    for (idx, card) in cards.iter().enumerate() {
        let is_vis = match card.visible {
            Some(gate) if tracked => gate.get(),
            Some(gate) => gate.get_untracked(),
            None => true,
        };
        if is_vis && reach.covers(card) {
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

/// As [`focus_scope`], for what is drawn over all else: its controls are reached from an open
/// trapping scope as well.
pub(crate) fn floating_scope<E: IntoElement + 'static>(zone: NavZone, build: impl Fn() -> E + 'static) -> AnyElement {
    dynamic(move || {
        let scope = FocusScope::floating(zone);
        provide_context(scope.clone());
        if let Some(kb) = current_keybindings() {
            kb.nav().register_focus_scope(scope);
        }
        untracked(|| build().into_element())
    })
    .into_element()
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
            (FocusScope { enabled: combined_enabled, ..p }, false)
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
mod tests;
