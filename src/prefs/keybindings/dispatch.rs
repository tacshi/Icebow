//! Reactive keybindings store, scoped action dispatch bus, active card target stack, arrival
//! safety guard, and NSH keyboard/gamepad bridge.

use std::{
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use nsh_core::{
    keymap::{Keystroke, When},
    platform::{Lifecycle, Os},
    prelude::*,
    time::unix_ms,
};
use tokio::sync::mpsc::UnboundedReceiver;

use super::{
    binding::{Binding, GlyphStyle, PadChord, RemoteButton, RemoteGesture, RemoteTrigger},
    catalog::{ActionId, ActionScope, Preset},
    gamepad::{self, GamepadEvent, GamepadInfo},
    remote::{self, RemoteControl, RemoteEvent, RemoteInfo},
    store::{BadgeMode, KeybindingsConfig, RemoteBackgroundMode, RemoteVoiceRelease},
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
    pub(crate) is_remote: bool,
}

/// Which input family the user interacted with most recently, used to choose between keyboard,
/// controller, and TV remote badges when multiple are bound to an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LastInput {
    Keyboard,
    Gamepad,
    Remote,
}

/// Active spatial zone while the TV remote is in [`RemoteMode::Navigate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub(crate) enum RemoteNavZone {
    /// Left sessions sidebar (New session, sessions list, Rex panes).
    #[default]
    Sidebar = 0,
    /// Center session pane (top toolbar & bottom PR / tray chips).
    Session = 1,
    /// Right Stage (Stage tabs, PR tabs & Merge / Review / Fix actions).
    Stage = 2,
}

impl RemoteNavZone {
    #[cfg(test)]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Sidebar => "Sidebar",
            Self::Session => "Pane",
            Self::Stage => "Stage",
        }
    }
}

/// Reactive handle returned by [`Keybindings::register_remote_focus`] so a button or chip can
/// highlight itself whenever it holds TV remote Navigate focus.
#[derive(Clone, Copy)]
pub(crate) struct RemoteFocusHandle {
    kb: Keybindings,
    id: u64,
}

impl RemoteFocusHandle {
    pub(crate) fn is_focused(self) -> bool {
        self.kb.is_remote_focused(self.id)
    }
}

struct RemoteFocusEntry {
    id: u64,
    zone: RemoteNavZone,
    row: u8,
    order: u16,
    preferred: bool,
    on_activate: Rc<dyn Fn() -> bool>,
}

/// Active interaction mode for a TV remote, toggled with Hold Home (`ActionId::RemoteCycleMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RemoteMode {
    /// Scroll the active conversation, answer cards, and dictate replies.
    #[default]
    Session,
    /// Navigate the sessions sidebar with the D-pad, open sessions, or start a new session.
    Navigate,
    /// Scroll and cycle tabs inside the open Right Stage.
    Stage,
}

impl RemoteMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Navigate => "Navigate",
            Self::Stage => "Stage",
        }
    }

    pub(crate) fn next(self, stage_open: bool) -> Self {
        match self {
            Self::Session => Self::Navigate,
            Self::Navigate if stage_open => Self::Stage,
            Self::Navigate | Self::Stage => Self::Session,
        }
    }
}

/// Priority tier for a mounted remote D-pad navigation surface. Higher priority intercepts remote
/// directional, OK, Back, and optional Mic gestures first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RemoteNavPriority {
    /// Active workspace mode or card-inline focus (Sidebar Navigate mode, Stage mode, question options, new session).
    Surface = 1,
    /// Active composer remote confirmation or focused non-empty composer (outranks cards & question options).
    Composer = 2,
    /// Full-pane takeover (Glance tile grid).
    Pane = 3,
    /// Modal overlay (Command Palette / Quick Switcher).
    Overlay = 4,
}

/// Handlers for a mounted remote D-pad / OK / Back / Mic navigation target.
/// Returning `true` consumes the trigger; returning `false` lets it fall through.
#[derive(Clone, Default)]
pub(crate) struct RemoteNavHandlers {
    pub(crate) up: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) down: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) left: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) right: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) ok: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) hold_ok: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) back: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) hold_left: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) hold_right: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) mic_press: Option<Rc<dyn Fn() -> bool>>,
    pub(crate) mic_release: Option<Rc<dyn Fn() -> bool>>,
}

impl RemoteNavHandlers {
    fn invoke(&self, trigger: RemoteTrigger, repeat: bool) -> bool {
        let call = |slot: &Option<Rc<dyn Fn() -> bool>>| slot.as_ref().is_some_and(|f| f());
        match (trigger.button, trigger.gesture) {
            (RemoteButton::Up, RemoteGesture::Tap) => call(&self.up),
            (RemoteButton::Down, RemoteGesture::Tap) => call(&self.down),
            (RemoteButton::Left, RemoteGesture::Tap) if !repeat => call(&self.left),
            (RemoteButton::Right, RemoteGesture::Tap) if !repeat => call(&self.right),
            (RemoteButton::Left, RemoteGesture::Hold) if !repeat => call(&self.hold_left),
            (RemoteButton::Right, RemoteGesture::Hold) if !repeat => call(&self.hold_right),
            (RemoteButton::Ok, RemoteGesture::Tap) if !repeat => call(&self.ok),
            (RemoteButton::Ok, RemoteGesture::Hold) if !repeat => call(&self.hold_ok),
            (RemoteButton::Back, RemoteGesture::Tap) if !repeat => call(&self.back),
            _ => false,
        }
    }
}

type RemoteNavActive = Rc<dyn Fn() -> bool>;

struct RemoteNavRegistration {
    id: u64,
    priority: RemoteNavPriority,
    active: RemoteNavActive,
    handlers: RemoteNavHandlers,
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

struct CardRegistration {
    id: u64,
    priority: CardPriority,
    mounted_at_ms: f64,
    handlers: CardHandlers,
}

type ActionHandler = Rc<dyn Fn() -> bool>;
type PadCaptureCallback = Rc<dyn Fn(PadChord)>;
type RemoteCaptureCallback = Rc<dyn Fn(RemoteTrigger)>;
/// Scrolls the feed by the given number of points.
type FeedScroll = Rc<dyn Fn(f32)>;

/// Reactive, `Copy` handle for Alton's customizable keybindings, gamepad & TV remote connection
/// state, card action stack, and live recorder coordination.
#[derive(Clone, Copy)]
pub(crate) struct Keybindings {
    config: Signal<KeybindingsConfig>,
    folder: Stored<Option<PathBuf>>,
    revision: Signal<u64>,
    connected_pad: Signal<Option<GamepadInfo>>,
    /// Non-blocking prompt offered when a controller connects while no gamepad bindings are active.
    pad_prompt: Signal<Option<GamepadInfo>>,
    connected_remote: Signal<Option<RemoteInfo>>,
    /// Non-blocking prompt offered when a native HID TV remote connects while not on TV Remote.
    remote_prompt: Signal<Option<RemoteInfo>>,
    remote_paused: Signal<bool>,
    remote_hud_open: Signal<bool>,
    remote_mode: Signal<RemoteMode>,
    remote_nav_zone: Signal<RemoteNavZone>,
    remote_focused_id: Signal<Option<u64>>,
    remote_focus_auto: Signal<bool>,
    remote_focus_items: Stored<Vec<RemoteFocusEntry>>,
    remote_focus_version: Signal<u64>,
    remote_nav_targets: Stored<Vec<RemoteNavRegistration>>,
    remote_control: Stored<Option<Arc<RemoteControl>>>,
    last_input: Signal<LastInput>,
    used_shortcut: Signal<bool>,
    overlay_blocks_cards: Signal<bool>,
    /// Whether the composer currently owns `OK`/`Enter` and `Back` confirmation (e.g., "Suggested · Tap OK to send").
    composer_confirm_active: Signal<bool>,
    /// Active quick-bind modal target (opened by right-click -> "Bind key..." on any button).
    quick_bind: Signal<Option<ActionId>>,
    /// Active gamepad capture listener while recording in Settings or Quick-Bind.
    pad_capture: Stored<Option<(u64, PadCaptureCallback)>>,
    /// Active remote button capture listener while recording in Settings or Quick-Bind.
    remote_capture: Stored<Option<(u64, RemoteCaptureCallback)>>,
    is_recording: Signal<bool>,
    handlers: Stored<HashMap<ActionId, Vec<(u64, ActionHandler)>>>,
    cards: Stored<Vec<CardRegistration>>,
    cards_version: Signal<u64>,
    selected_card: Signal<Option<u64>>,
    feed_scroll: Stored<Option<FeedScroll>>,
    stage_scroll: Stored<Option<FeedScroll>>,
    on_open_shortcuts: Stored<Option<Rc<dyn Fn()>>>,
    on_blur_empty_composer: Stored<Option<Rc<dyn Fn()>>>,
    on_remote_mic_press: Stored<Option<Rc<dyn Fn()>>>,
    on_remote_mic_release: Stored<Option<Rc<dyn Fn()>>>,
    on_remote_mic_double_tap: Stored<Option<Rc<dyn Fn()>>>,
    on_wake_app: Stored<Option<Rc<dyn Fn()>>>,
}

impl Keybindings {
    /// Loads `keybindings.json` from `folder` and starts the desktop gamepad + HID TV remote
    /// listeners when running on a real desktop session.
    pub(crate) fn start(folder: PathBuf) -> Self {
        let initial = KeybindingsConfig::read(&folder);
        let kb = Self::from_config(initial, Some(folder));
        if is_desktop() && HARDWARE_INPUT_ENABLED.load(Ordering::Relaxed) {
            super::macos_beep::install();
            kb.spawn_gamepad_loop();
            kb.spawn_remote_loop();
            effect(move || {
                let active = lifecycle() == Lifecycle::Active;
                kb.sync_remote_lifecycle(active);
            });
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
        Self {
            config: signal(config),
            folder: stored(folder),
            revision: signal(1),
            connected_pad: signal(None),
            pad_prompt: signal(None),
            connected_remote: signal(None),
            remote_prompt: signal(None),
            remote_paused: signal(false),
            remote_hud_open: signal(false),
            remote_mode: signal(RemoteMode::Session),
            remote_nav_zone: signal(RemoteNavZone::Sidebar),
            remote_focused_id: signal(None),
            remote_focus_auto: signal(true),
            remote_focus_items: stored(Vec::new()),
            remote_focus_version: signal(0),
            remote_nav_targets: stored(Vec::new()),
            remote_control: stored(None),
            last_input: signal(LastInput::Keyboard),
            used_shortcut: signal(false),
            overlay_blocks_cards: signal(false),
            composer_confirm_active: signal(false),
            quick_bind: signal(None),
            pad_capture: stored(None),
            remote_capture: stored(None),
            is_recording: signal(false),
            handlers: stored(HashMap::new()),
            cards: stored(Vec::new()),
            cards_version: signal(0),
            selected_card: signal(None),
            feed_scroll: stored(None),
            stage_scroll: stored(None),
            on_open_shortcuts: stored(None),
            on_blur_empty_composer: stored(None),
            on_remote_mic_press: stored(None),
            on_remote_mic_release: stored(None),
            on_remote_mic_double_tap: stored(None),
            on_wake_app: stored(None),
        }
    }

    fn spawn_remote_loop(self) {
        let (exclusive, wake) = self.config.with_untracked(|cfg| {
            (cfg.remote_exclusive, cfg.remote_background_mode == RemoteBackgroundMode::WakeOnPower)
        });
        let Some((mut rx, control)) = remote::start(exclusive, wake) else { return };
        self.remote_control.replace(Some(control));
        drop(spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    RemoteEvent::Connected(info) => {
                        self.handle_remote_connection(Some(info));
                    }
                    RemoteEvent::Disconnected => {
                        self.handle_remote_connection(None);
                    }
                    RemoteEvent::Trigger { trigger, repeat } => {
                        self.handle_remote_trigger(trigger, repeat);
                    }
                    RemoteEvent::MicPressed => {
                        self.handle_remote_mic(true);
                    }
                    RemoteEvent::MicReleased => {
                        self.handle_remote_mic(false);
                    }
                    RemoteEvent::MicDoubleTapped => {
                        self.handle_remote_mic_double_tap();
                    }
                    RemoteEvent::PausedChanged(paused) => {
                        let _ = self.remote_paused.try_set(paused);
                    }
                    RemoteEvent::WakeApp => {
                        let _ = self.on_wake_app.try_with(|cb| {
                            if let Some(cb) = cb {
                                cb();
                            }
                        });
                    }
                }
            }
        }));
    }

    fn handle_remote_connection(self, info: Option<RemoteInfo>) {
        match info {
            Some(remote) => {
                let _ = self.connected_remote.try_set(Some(remote.clone()));
                let needs_prompt = untracked(|| {
                    self.config
                        .try_get()
                        .is_some_and(|cfg| cfg.preset != Preset::TvRemote && !cfg.has_any_remote_bindings(current_os()))
                });
                if needs_prompt {
                    let _ = self.remote_prompt.try_set(Some(remote));
                }
            }
            None => {
                let _ = self.connected_remote.try_set(None);
                let _ = self.remote_prompt.try_set(None);
                let _ = self.remote_paused.try_set(false);
                let _ = self.remote_mode.try_set(RemoteMode::Session);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn simulate_remote_connection(self, info: Option<RemoteInfo>) {
        self.handle_remote_connection(info);
    }

    fn sync_remote_lifecycle(self, active: bool) {
        let _ = self.remote_control.try_with(|slot| {
            if let Some(control) = slot {
                control.set_app_active(active);
            }
        });
        if !active {
            let _ = self.on_remote_mic_release.try_with(|cb| {
                if let Some(cb) = cb {
                    cb();
                }
            });
        }
    }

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
                            let _ = self.feed_scroll.try_with(|scroll| {
                                if let Some(scroll) = scroll {
                                    scroll(delta);
                                }
                            });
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
                let needs_prompt = untracked(|| {
                    self.config
                        .try_get()
                        .is_some_and(|cfg| cfg.preset != Preset::Gamepad && !cfg.has_any_gamepad_bindings(current_os()))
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
        self.config.with(|cfg| cfg.preset)
    }

    pub(crate) fn set_preset(self, preset: Preset) {
        self.keep(|cfg| cfg.apply_preset(preset));
        if preset == Preset::Gamepad {
            self.pad_prompt.set(None);
        }
        if preset == Preset::TvRemote {
            self.remote_prompt.set(None);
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

    pub(crate) fn connected_remote(self) -> Option<RemoteInfo> {
        self.connected_remote.get()
    }

    pub(crate) fn remote_prompt(self) -> Option<RemoteInfo> {
        self.remote_prompt.get()
    }

    pub(crate) fn dismiss_remote_prompt(self) {
        self.remote_prompt.set(None);
    }

    pub(crate) fn accept_remote_prompt(self) {
        self.set_preset(Preset::TvRemote);
    }

    pub(crate) fn remote_paused(self) -> bool {
        self.remote_paused.get()
    }

    pub(crate) fn set_remote_paused(self, paused: bool) {
        self.remote_paused.set(paused);
        let _ = self.remote_control.try_with(|slot| {
            if let Some(control) = slot {
                control.set_paused(paused);
            }
        });
    }

    pub(crate) fn remote_hud_open(self) -> bool {
        self.remote_hud_open.get()
    }

    pub(crate) fn set_remote_hud_open(self, open: bool) {
        self.remote_hud_open.set(open);
    }

    pub(crate) fn toggle_remote_hud(self) {
        let next = !self.remote_hud_open.get_untracked();
        self.remote_hud_open.set(next);
    }

    pub(crate) fn remote_mode(self) -> RemoteMode {
        self.remote_mode.get()
    }

    pub(crate) fn remote_mode_untracked(self) -> RemoteMode {
        self.remote_mode.get_untracked()
    }

    pub(crate) fn set_remote_mode(self, mode: RemoteMode) {
        if self.remote_mode.get_untracked() != mode {
            self.remote_mode.set(mode);
        }
        if mode == RemoteMode::Navigate {
            self.remote_nav_zone.set(RemoteNavZone::Sidebar);
            self.remote_focused_id.set(None);
            self.remote_focus_auto.set(true);
        } else {
            self.remote_focused_id.set(None);
        }
    }

    pub(crate) fn cycle_remote_mode(self, stage_open: bool) -> RemoteMode {
        let next = self.remote_mode.get_untracked().next(stage_open);
        self.set_remote_mode(next);
        next
    }

    /// Toggles `RemoteMode::Navigate` (from `Session` or `Stage` -> `Navigate`; from `Navigate` -> `Session`).
    pub(crate) fn toggle_remote_navigate(self) -> RemoteMode {
        let next = match self.remote_mode.get_untracked() {
            RemoteMode::Navigate => RemoteMode::Session,
            RemoteMode::Session | RemoteMode::Stage => RemoteMode::Navigate,
        };
        self.set_remote_mode(next);
        next
    }

    /// Toggles `RemoteMode::Stage` (from `Session` or `Navigate` -> `Stage`; from `Stage` -> `Session`).
    pub(crate) fn toggle_remote_stage(self) -> RemoteMode {
        let next = match self.remote_mode.get_untracked() {
            RemoteMode::Stage => RemoteMode::Session,
            RemoteMode::Session | RemoteMode::Navigate => RemoteMode::Stage,
        };
        self.set_remote_mode(next);
        next
    }

    pub(crate) fn remote_nav_zone(self) -> RemoteNavZone {
        self.remote_nav_zone.get()
    }

    pub(crate) fn remote_nav_zone_untracked(self) -> RemoteNavZone {
        self.remote_nav_zone.get_untracked()
    }

    pub(crate) fn has_remote_focus_in_zone(self, zone: RemoteNavZone) -> bool {
        let _ = self.remote_focus_version.get();
        self.remote_focus_items.with(|items| items.iter().any(|item| item.zone == zone))
    }

    pub(crate) fn is_remote_focused(self, id: u64) -> bool {
        self.remote_mode() == RemoteMode::Navigate && self.remote_focused_id.get() == Some(id)
    }

    /// Switches to `zone` inside Navigate mode, selecting its preferred (or first) focusable item.
    pub(crate) fn set_remote_nav_zone(self, zone: RemoteNavZone) {
        self.remote_nav_zone.set(zone);
        self.remote_focus_auto.set(true);
        if zone == RemoteNavZone::Sidebar {
            self.remote_focused_id.set(None);
        } else {
            let next = self.pick_preferred_in_zone(zone);
            self.remote_focused_id.set(next);
        }
    }

    /// Enters Navigate mode directly in `zone` (for example, jumping onto PR actions in Right Stage
    /// immediately after activating a PR chip).
    pub(crate) fn focus_remote_zone(self, zone: RemoteNavZone) {
        if self.remote_mode.get_untracked() != RemoteMode::Navigate {
            self.remote_mode.set(RemoteMode::Navigate);
        }
        self.set_remote_nav_zone(zone);
    }

    /// Moves Navigate focus left (`dir < 0`) or right (`dir > 0`) across `Sidebar <-> Session <-> Stage`,
    /// skipping empty non-sidebar zones. Returns `true` if focus moved to another zone.
    pub(crate) fn step_remote_zone(self, dir: isize) -> bool {
        let order = [RemoteNavZone::Sidebar, RemoteNavZone::Session, RemoteNavZone::Stage];
        let cur = self.remote_nav_zone.get_untracked();
        let Some(mut idx) = order.iter().position(|z| *z == cur).map(|i| i as isize) else {
            return false;
        };
        loop {
            idx += dir.signum();
            if idx < 0 || idx >= order.len() as isize {
                return false;
            }
            let candidate = order[idx as usize];
            let has_items = candidate == RemoteNavZone::Sidebar
                || self.remote_focus_items.with(|items| items.iter().any(|it| it.zone == candidate));
            if has_items {
                self.set_remote_nav_zone(candidate);
                return true;
            }
        }
    }

    fn add_remote_focus_entry(
        self,
        id: u64,
        zone: RemoteNavZone,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: Rc<dyn Fn() -> bool>,
    ) {
        let inserted = self.remote_focus_items.with(|items| {
            if items.iter().any(|it| it.id == id) {
                return false;
            }
            items.push(RemoteFocusEntry { id, zone, row, order, preferred, on_activate });
            true
        });
        if !inserted {
            return;
        }
        self.remote_focus_version.update(|v| *v = v.wrapping_add(1));

        if self.remote_mode.get_untracked() == RemoteMode::Navigate && self.remote_nav_zone.get_untracked() == zone {
            let cur = self.remote_focused_id.get_untracked();
            let auto = self.remote_focus_auto.get_untracked();
            let cur_is_preferred = cur.is_some_and(|cid| {
                self.remote_focus_items.with(|items| items.iter().any(|it| it.id == cid && it.preferred))
            });
            if cur.is_none() || (auto && preferred && !cur_is_preferred) {
                self.remote_focused_id.set(Some(id));
            }
        }
    }

    fn remove_remote_focus_entry(self, id: u64, zone: RemoteNavZone, step_back_if_empty: bool) {
        let removed = self
            .remote_focus_items
            .try_with(|items| {
                let before = items.len();
                items.retain(|it| it.id != id);
                items.len() != before
            })
            .unwrap_or(false);
        if !removed {
            return;
        }
        if let Some(next_ver) = untracked(|| self.remote_focus_version.try_get()).map(|v| v.wrapping_add(1)) {
            let _ = self.remote_focus_version.try_set(next_ver);
        }
        let active_zone = untracked(|| self.remote_nav_zone.try_get()).unwrap_or(RemoteNavZone::Sidebar);
        let was_focused = untracked(|| self.remote_focused_id.try_get()).flatten() == Some(id);
        if was_focused {
            let next = if active_zone == zone { self.pick_preferred_in_zone(zone) } else { None };
            let _ = self.remote_focus_auto.try_set(true);
            let _ = self.remote_focused_id.try_set(next);
            if step_back_if_empty
                && next.is_none()
                && active_zone == zone
                && untracked(|| self.remote_mode.try_get()) == Some(RemoteMode::Navigate)
            {
                let _ = self.step_remote_zone(-1);
            }
        }
    }

    /// Registers a focusable control in `zone` for multi-zone TV remote Navigate mode, automatically
    /// cleaning up on unmount and re-targeting focus if the active control unmounts.
    pub(crate) fn register_remote_focus(
        self,
        zone: RemoteNavZone,
        row: u8,
        order: u16,
        preferred: bool,
        on_activate: impl Fn() -> bool + 'static,
    ) -> RemoteFocusHandle {
        let id = next_id();
        self.add_remote_focus_entry(id, zone, row, order, preferred, Rc::new(on_activate));
        cleanup(move || {
            self.remove_remote_focus_entry(id, zone, false);
        });
        RemoteFocusHandle { kb: self, id }
    }

    /// Registers a focusable control in `zone` only while `enabled()` is true (for surfaces or
    /// toolbars that stay mounted while hidden with `.hidden()`, such as `keep_alive` Stage panes).
    pub(crate) fn register_remote_focus_when(
        self,
        zone: RemoteNavZone,
        row: u8,
        order: u16,
        preferred: bool,
        enabled: impl Fn() -> bool + 'static,
        on_activate: impl Fn() -> bool + 'static,
    ) -> RemoteFocusHandle {
        let id = next_id();
        let on_activate: Rc<dyn Fn() -> bool> = Rc::new(on_activate);
        effect(move || {
            if enabled() {
                let cb = Rc::clone(&on_activate);
                untracked(|| self.add_remote_focus_entry(id, zone, row, order, preferred, cb));
            } else {
                untracked(|| self.remove_remote_focus_entry(id, zone, true));
            }
        });
        cleanup(move || {
            self.remove_remote_focus_entry(id, zone, false);
        });
        RemoteFocusHandle { kb: self, id }
    }

    fn pick_preferred_in_zone(self, zone: RemoteNavZone) -> Option<u64> {
        self.remote_focus_items
            .try_with(|items| {
                let mut in_zone: Vec<&RemoteFocusEntry> = items.iter().filter(|it| it.zone == zone).collect();
                in_zone.sort_by_key(|it| (it.row, it.order, it.id));
                in_zone.iter().find(|it| it.preferred).or_else(|| in_zone.first()).map(|it| it.id)
            })
            .flatten()
    }

    fn step_remote_focus_in_zone(self, zone: RemoteNavZone, dir_x: isize, dir_y: isize) -> bool {
        let sorted: Vec<(u64, u8, u16, bool)> = self.remote_focus_items.with(|items| {
            let mut list: Vec<(u64, u8, u16, bool)> =
                items.iter().filter(|it| it.zone == zone).map(|it| (it.id, it.row, it.order, it.preferred)).collect();
            list.sort_by_key(|&(_, row, order, id_pref)| (row, order, !id_pref));
            list
        });
        if sorted.is_empty() {
            if dir_x < 0 {
                let _ = self.step_remote_zone(-1);
            } else if dir_x > 0 {
                let _ = self.step_remote_zone(1);
            }
            return true;
        }
        let cur_id = self.remote_focused_id.get_untracked().filter(|id| sorted.iter().any(|(it, ..)| it == id));
        let cur_id = match cur_id {
            Some(id) => id,
            None => {
                let first = sorted.iter().find(|it| it.3).or_else(|| sorted.first()).map(|it| it.0);
                self.remote_focused_id.set(first);
                return true;
            }
        };
        let Some(&(_, cur_row, _, _)) = sorted.iter().find(|(id, ..)| *id == cur_id) else {
            return true;
        };

        if dir_x != 0 {
            let row_items: Vec<u64> = sorted.iter().filter(|(_, r, ..)| *r == cur_row).map(|(id, ..)| *id).collect();
            let pos = row_items.iter().position(|id| *id == cur_id).unwrap_or(0);
            if dir_x < 0 {
                if pos > 0 {
                    self.remote_focus_auto.set(false);
                    self.remote_focused_id.set(Some(row_items[pos - 1]));
                } else {
                    let _ = self.step_remote_zone(-1);
                }
            } else if pos + 1 < row_items.len() {
                self.remote_focus_auto.set(false);
                self.remote_focused_id.set(Some(row_items[pos + 1]));
            } else {
                let _ = self.step_remote_zone(1);
            }
            return true;
        }

        if dir_y != 0 {
            let mut rows: Vec<u8> = sorted.iter().map(|(_, r, ..)| *r).collect();
            rows.dedup();
            let r_pos = rows.iter().position(|r| *r == cur_row).unwrap_or(0);
            let next_r_pos = (r_pos as isize + dir_y.signum()).clamp(0, rows.len().saturating_sub(1) as isize) as usize;
            let next_row = rows[next_r_pos];
            if next_row != cur_row {
                let cur_row_items: Vec<u64> =
                    sorted.iter().filter(|(_, r, ..)| *r == cur_row).map(|(id, ..)| *id).collect();
                let col = cur_row_items.iter().position(|id| *id == cur_id).unwrap_or(0);
                let next_row_items: Vec<u64> =
                    sorted.iter().filter(|(_, r, ..)| *r == next_row).map(|(id, ..)| *id).collect();
                let target = next_row_items[col.min(next_row_items.len().saturating_sub(1))];
                self.remote_focus_auto.set(false);
                self.remote_focused_id.set(Some(target));
            }
            return true;
        }
        true
    }

    fn handle_remote_focus_nav(self, trigger: RemoteTrigger, repeat: bool) -> bool {
        if self.remote_mode.get_untracked() != RemoteMode::Navigate
            || self.remote_nav_zone.get_untracked() == RemoteNavZone::Sidebar
            || self.overlay_blocks_cards.get_untracked()
        {
            return false;
        }
        let zone = self.remote_nav_zone.get_untracked();
        match (trigger.button, trigger.gesture) {
            (RemoteButton::Up, RemoteGesture::Tap) => self.step_remote_focus_in_zone(zone, 0, -1),
            (RemoteButton::Down, RemoteGesture::Tap) => self.step_remote_focus_in_zone(zone, 0, 1),
            (RemoteButton::Left, RemoteGesture::Tap) if !repeat => self.step_remote_focus_in_zone(zone, -1, 0),
            (RemoteButton::Right, RemoteGesture::Tap) if !repeat => self.step_remote_focus_in_zone(zone, 1, 0),
            (RemoteButton::Right, RemoteGesture::DoubleTap) if !repeat => {
                let _ = self.step_remote_focus_in_zone(zone, 1, 0);
                let cur_zone = self.remote_nav_zone.get_untracked();
                if cur_zone != RemoteNavZone::Sidebar {
                    let _ = self.step_remote_focus_in_zone(cur_zone, 1, 0);
                }
                true
            }
            (RemoteButton::Ok, RemoteGesture::Tap) if !repeat => {
                let target_id = self.remote_focused_id.get_untracked().or_else(|| self.pick_preferred_in_zone(zone));
                let cb = target_id.and_then(|id| {
                    self.remote_focus_items
                        .with(|items| items.iter().find(|it| it.id == id).map(|it| it.on_activate.clone()))
                });
                if let Some(cb) = cb {
                    let _ = cb();
                }
                true
            }
            (RemoteButton::Back, RemoteGesture::Tap) if !repeat => {
                if !self.dispatch_card_action(ActionId::CardReject) {
                    self.set_remote_mode(RemoteMode::Session);
                }
                true
            }
            _ => false,
        }
    }

    /// Whether a TV remote is actively in use (connected, TV Remote preset, or last input was remote).
    pub(crate) fn remote_active(self) -> bool {
        self.connected_remote.with_untracked(Option::is_some)
            || self.preset() == Preset::TvRemote
            || self.last_input.get_untracked() == LastInput::Remote
    }

    pub(crate) fn last_input(self) -> LastInput {
        self.last_input.get()
    }

    /// Whether the on-screen visual TV remote mode pill should be shown.
    pub(crate) fn show_remote_mode_indicator(self) -> bool {
        if !is_desktop() {
            return false;
        }
        self.remote_mode() != RemoteMode::Session
            || self.remote_paused()
            || self.connected_remote.with(Option::is_some)
            || self.preset() == Preset::TvRemote
            || self.last_input() == LastInput::Remote
    }

    pub(crate) fn remote_exclusive(self) -> bool {
        self.config.with(|cfg| cfg.remote_exclusive)
    }

    pub(crate) fn set_remote_exclusive(self, on: bool) {
        self.keep(|cfg| cfg.remote_exclusive = on);
        let _ = self.remote_control.try_with(|slot| {
            if let Some(control) = slot {
                control.set_exclusive(on);
            }
        });
    }

    pub(crate) fn remote_voice_release(self) -> RemoteVoiceRelease {
        self.config.with(|cfg| cfg.remote_voice_release)
    }

    pub(crate) fn set_remote_voice_release(self, mode: RemoteVoiceRelease) {
        self.keep(|cfg| cfg.remote_voice_release = mode);
    }

    pub(crate) fn remote_background_mode(self) -> RemoteBackgroundMode {
        self.config.with(|cfg| cfg.remote_background_mode)
    }

    pub(crate) fn set_remote_background_mode(self, mode: RemoteBackgroundMode) {
        self.keep(|cfg| cfg.remote_background_mode = mode);
        let _ = self.remote_control.try_with(|slot| {
            if let Some(control) = slot {
                control.set_wake_on_power(mode == RemoteBackgroundMode::WakeOnPower);
            }
        });
    }

    pub(crate) fn has_any_remote_bindings(self) -> bool {
        let current_os = current_os();
        self.config.with(|cfg| cfg.has_any_remote_bindings(current_os))
    }

    /// Whether TV remote hardware/mic controls are relevant in Settings.
    pub(crate) fn show_remote_status(self) -> bool {
        self.preset() == Preset::TvRemote
            || self.connected_remote.with(Option::is_some)
            || self.has_any_remote_bindings()
    }

    pub(crate) fn start_remote_ble_mic(self) -> Option<UnboundedReceiver<Vec<f32>>> {
        self.remote_control.with(|slot| slot.as_ref().and_then(|c| c.start_ble_mic()))
    }

    pub(crate) fn stop_remote_ble_mic(self) {
        let _ = self.remote_control.try_with(|slot| {
            if let Some(control) = slot {
                control.stop_ble_mic();
            }
        });
    }

    pub(crate) fn has_any_gamepad_bindings(self) -> bool {
        let current_os = current_os();
        self.config.with(|cfg| cfg.has_any_gamepad_bindings(current_os))
    }

    /// Whether controller connection status is relevant in Settings (Gamepad preset, a connected
    /// controller, or at least one custom gamepad binding).
    pub(crate) fn show_controller_status(self) -> bool {
        self.preset() == Preset::Gamepad || self.connected_pad.with(Option::is_some) || self.has_any_gamepad_bindings()
    }

    /// Whether controller face-button glyph settings are relevant (Gamepad preset or at least one
    /// active gamepad binding).
    pub(crate) fn show_controller_glyphs(self) -> bool {
        self.preset() == Preset::Gamepad || self.has_any_gamepad_bindings()
    }

    pub(crate) fn resolved_glyph_style(self) -> GlyphStyle {
        let detected = self.connected_pad.with(|pad| pad.as_ref().map(|info| info.style));
        self.glyph_style().resolve(detected)
    }

    pub(crate) fn bindings_for(self, action: ActionId) -> Vec<Binding> {
        let current_os = current_os();
        self.config.with(|cfg| cfg.bindings_for(action, current_os))
    }

    pub(crate) fn is_customized(self, action: ActionId) -> bool {
        self.config.with(|cfg| cfg.is_customized(action))
    }

    pub(crate) fn has_any_overrides(self) -> bool {
        self.config.with(|cfg| !cfg.overrides.is_empty())
    }

    pub(crate) fn conflicts(self, target: ActionId, binding: &Binding) -> Vec<ActionId> {
        let current_os = current_os();
        self.config.with(|cfg| cfg.conflicts(target, binding, current_os))
    }

    pub(crate) fn add_binding(self, action: ActionId, binding: Binding, replace_conflicts: bool) {
        let current_os = current_os();
        let is_pad = binding.is_gamepad();
        let is_remote = binding.is_remote();
        self.keep(|cfg| cfg.add_binding(action, binding, current_os, replace_conflicts));
        if is_pad {
            self.pad_prompt.set(None);
        }
        if is_remote {
            self.remote_prompt.set(None);
        }
    }

    pub(crate) fn remove_binding(self, action: ActionId, binding: &Binding) {
        let current_os = current_os();
        self.keep(|cfg| cfg.remove_binding(action, binding, current_os));
    }

    pub(crate) fn clear_action(self, action: ActionId) {
        let current_os = current_os();
        self.keep(|cfg| cfg.set_bindings(action, Vec::new(), current_os));
    }

    pub(crate) fn reset_action(self, action: ActionId) {
        self.keep(|cfg| cfg.reset_action(action));
    }

    pub(crate) fn reset_all(self) {
        self.keep(|cfg| {
            let preset = cfg.preset;
            cfg.apply_preset(preset);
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
                    || self.connected_remote.with(Option::is_some)
                    || self.preset() != Preset::Default
                    || self.has_any_overrides()
                    || self.used_shortcut.get()
            }
        }
    }

    /// Best single display label + input kind for `action` (adapting between keyboard, gamepad,
    /// and TV remote glyphs based on connected hardware, active preset, and last-used input).
    pub(crate) fn primary_badge_info(self, action: ActionId) -> Option<ActionBadge> {
        let current_os = current_os();
        let list = self.config.with(|cfg| cfg.bindings_for(action, current_os));
        if list.is_empty() {
            return None;
        }
        let pad_connected = self.connected_pad.with(Option::is_some);
        let remote_connected = self.connected_remote.with(Option::is_some);
        let last = self.last_input.get();
        let preset = self.preset();
        let prefer_pad = last == LastInput::Gamepad || (pad_connected && preset == Preset::Gamepad);
        let prefer_remote = !prefer_pad
            && (last == LastInput::Remote
                || preset == Preset::TvRemote
                || (remote_connected && list.iter().any(Binding::is_remote)));
        let chosen = if prefer_pad {
            list.iter().find(|b| b.is_gamepad()).or_else(|| list.first())
        } else if prefer_remote {
            list.iter().find(|b| b.is_remote()).or_else(|| list.first())
        } else {
            list.iter().find(|b| b.is_key()).or_else(|| list.first())
        }?;
        let style = self.resolved_glyph_style();
        Some(ActionBadge {
            label: SharedString::from(chosen.display(current_os, style)),
            is_gamepad: chosen.is_gamepad(),
            is_remote: chosen.is_remote(),
        })
    }

    /// Best single display label for `action` (adapting between keyboard and gamepad glyphs based
    /// on connected controller, active preset, and last-used input).
    pub(crate) fn primary_badge(self, action: ActionId) -> Option<SharedString> {
        self.primary_badge_info(action).map(|info| info.label)
    }

    /// Best keyboard-specific label for menus/palette (or gamepad label if only a gamepad is bound).
    pub(crate) fn palette_shortcut(self, action: ActionId) -> SharedString {
        self.primary_badge(action).unwrap_or_default()
    }

    /// Formats a tooltip title with its active shortcut suffix (e.g. `"New session · ⌘N"`).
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

    pub(crate) fn set_remote_mic_handlers(
        self,
        on_press: impl Fn() + 'static,
        on_release: impl Fn() + 'static,
        on_double_tap: impl Fn() + 'static,
    ) {
        self.on_remote_mic_press.replace(Some(Rc::new(on_press)));
        self.on_remote_mic_release.replace(Some(Rc::new(on_release)));
        self.on_remote_mic_double_tap.replace(Some(Rc::new(on_double_tap)));
    }

    pub(crate) fn set_wake_app_handler(self, handler: impl Fn() + 'static) {
        self.on_wake_app.replace(Some(Rc::new(handler)));
    }

    pub(crate) fn set_feed_scroll(self, handler: impl Fn(f32) + 'static) {
        let cb: FeedScroll = Rc::new(handler);
        self.feed_scroll.replace(Some(cb));
        cleanup(move || {
            let _ = self.feed_scroll.try_with(|slot| *slot = None);
        });
    }

    pub(crate) fn scroll_feed(self, delta: f32) -> bool {
        self.feed_scroll.with(|cb| {
            if let Some(cb) = cb {
                cb(delta);
                true
            } else {
                false
            }
        })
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

    /// Registers a scoped remote D-pad navigation target (such as Glance, Palette, Navigate
    /// sidebar, Stage mode, or multi-choice question options), automatically removed on `cleanup`.
    pub(crate) fn register_remote_nav(
        self,
        priority: RemoteNavPriority,
        active: impl Fn() -> bool + 'static,
        handlers: RemoteNavHandlers,
    ) -> u64 {
        let id = next_id();
        let reg = RemoteNavRegistration { id, priority, active: Rc::new(active), handlers };
        self.remote_nav_targets.with(|list| list.push(reg));
        cleanup(move || {
            let _ = self.remote_nav_targets.try_with(|list| list.retain(|entry| entry.id != id));
        });
        id
    }

    /// Registers a temporary gamepad capture callback while recording a new binding.
    /// Automatically cleans up when the owner drops or `stop_pad_capture` is called.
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
        if cleared && self.remote_capture.with(|slot| slot.is_none()) {
            self.is_recording.set(false);
        }
    }

    /// Registers a temporary native HID remote button capture callback while recording a binding.
    pub(crate) fn start_remote_capture(self, on_trigger: impl Fn(RemoteTrigger) + 'static) -> u64 {
        let id = next_id();
        self.remote_capture.replace(Some((id, Rc::new(on_trigger))));
        self.is_recording.set(true);
        id
    }

    pub(crate) fn stop_remote_capture(self, id: u64) {
        let cleared = self.remote_capture.with(|slot| {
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

    /// Registers a handler for `action` tied to the current reactive `Owner` (unregistered on
    /// `cleanup`). The newest handler returning `true` wins.
    pub(crate) fn register_action(self, action: ActionId, handler: impl Fn() -> bool + 'static) {
        let id = next_id();
        let cb: ActionHandler = Rc::new(handler);
        self.handlers.with(|map| {
            map.entry(action).or_default().push((id, cb));
        });
        cleanup(move || {
            let _ = self.handlers.try_with(|map| {
                if let Some(list) = map.get_mut(&action) {
                    list.retain(|(entry_id, _)| *entry_id != id);
                    if list.is_empty() {
                        map.remove(&action);
                    }
                }
            });
        });
    }

    /// Registers an interactive card in the active card stack for the lifetime of the current
    /// reactive `Owner`. Returns its unique card ID for querying [`Self::is_active_card`].
    pub(crate) fn register_card(self, priority: CardPriority, handlers: CardHandlers) -> u64 {
        let id = next_id();
        let mounted_at_ms = unix_ms();
        self.cards.with(|cards| {
            cards.push(CardRegistration { id, priority, mounted_at_ms, handlers });
        });
        self.cards_version.update(|v| *v = v.wrapping_add(1));

        // In Couch/Remote mode, blur an empty composer when a new blocking request/offer arrives.
        if matches!(priority, CardPriority::Request | CardPriority::Offer | CardPriority::PlanSurface)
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

    /// Returns the ID of the card currently targeted by `card.*` actions (reactive).
    pub(crate) fn active_card_id(self) -> Option<u64> {
        let _ = self.cards_version.get();
        if self.overlay_blocks_cards.get() || self.composer_confirm_active.get() {
            return None;
        }
        let selected = self.selected_card.get();
        self.cards.with(|cards| resolve_active_card_id(cards, selected))
    }

    /// Whether `card_id` is currently the active target card (reactive).
    pub(crate) fn is_active_card(self, card_id: u64) -> bool {
        self.active_card_id() == Some(card_id)
    }

    /// Cycles the explicitly targeted card among currently mounted cards (`dir = -1` or `+1`).
    fn step_selected_card(self, dir: isize) -> bool {
        if self.overlay_blocks_cards.get_untracked() {
            return false;
        }
        let next = self.cards.with(|cards| {
            if cards.len() < 2 {
                return None;
            }
            let current = resolve_active_card_id(cards, self.selected_card.get_untracked())?;
            let pos = cards.iter().position(|c| c.id == current)?;
            let len = cards.len() as isize;
            let target = (pos as isize + dir).rem_euclid(len) as usize;
            Some(cards[target].id)
        });
        if let Some(id) = next {
            self.selected_card.set(Some(id));
            true
        } else {
            false
        }
    }

    // --- Dispatch --------------------------------------------------------------------------

    /// Dispatches a single `ActionId` directly. Returns `true` if handled.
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

        let candidates: Vec<ActionHandler> = self
            .handlers
            .with(|map| map.get(&action).map(|list| list.iter().rev().map(|(_, h)| h.clone()).collect()))
            .unwrap_or_default();
        for handler in candidates {
            if handler() {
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
            let active_id = resolve_active_card_id(cards, selected)?;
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
            && self.should_suppress_remote_keystroke(stroke)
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

    fn should_suppress_remote_keystroke(self, stroke: Keystroke) -> bool {
        let now = Instant::now();
        self.remote_control
            .try_with(|slot| slot.as_ref().is_some_and(|control| control.should_suppress_keystroke(stroke, now)))
            .unwrap_or(false)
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

    /// Dispatches a native HID TV remote tap/hold trigger (or forwards it to the active live
    /// recorder).
    pub(crate) fn handle_remote_trigger(self, trigger: RemoteTrigger, repeat: bool) -> bool {
        let _ = self.last_input.try_set(LastInput::Remote);
        let _ = self.used_shortcut.try_set(true);
        let capture = self.remote_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            if !repeat {
                cb(trigger);
            }
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        if self.dispatch_remote_nav(trigger, repeat) {
            return true;
        }
        self.dispatch_trigger(&Binding::Remote(trigger), repeat)
    }

    fn active_remote_nav_entries(self) -> Vec<(RemoteNavPriority, RemoteNavActive, RemoteNavHandlers)> {
        self.remote_nav_targets.with(|list| {
            let mut active: Vec<(RemoteNavPriority, usize, RemoteNavActive, RemoteNavHandlers)> = list
                .iter()
                .enumerate()
                .filter(|(_, reg)| untracked(|| (reg.active)()))
                .map(|(idx, reg)| (reg.priority, idx, reg.active.clone(), reg.handlers.clone()))
                .collect();
            active.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
            active.into_iter().map(|(prio, _, act, h)| (prio, act, h)).collect()
        })
    }

    fn dispatch_remote_nav(self, trigger: RemoteTrigger, repeat: bool) -> bool {
        let entries = self.active_remote_nav_entries();
        let dispatch_entry = |active: &RemoteNavActive, handlers: &RemoteNavHandlers| -> bool {
            if trigger == RemoteTrigger::double_tap(RemoteButton::Right) && !repeat {
                if handlers.invoke(RemoteTrigger::tap(RemoteButton::Right), false) {
                    if untracked(|| active()) {
                        let _ = handlers.invoke(RemoteTrigger::tap(RemoteButton::Right), false);
                    }
                    return true;
                }
                false
            } else {
                handlers.invoke(trigger, repeat)
            }
        };
        // Overlay and Pane surfaces (Palette, Glance) always outrank Navigate zone focus.
        for (priority, active, handlers) in &entries {
            if *priority >= RemoteNavPriority::Pane && dispatch_entry(active, handlers) {
                return true;
            }
        }
        if self.handle_remote_focus_nav(trigger, repeat) {
            return true;
        }
        for (priority, active, handlers) in &entries {
            if *priority < RemoteNavPriority::Pane && dispatch_entry(active, handlers) {
                return true;
            }
        }
        false
    }

    fn dispatch_remote_nav_mic(self, pressed: bool) -> bool {
        for (_, _, handlers) in self.active_remote_nav_entries() {
            let handled = if pressed {
                handlers.mic_press.as_ref().is_some_and(|f| f())
            } else {
                handlers.mic_release.as_ref().is_some_and(|f| f())
            };
            if handled {
                return true;
            }
        }
        false
    }

    /// Handles press/release edges of the remote's dedicated Microphone / Voice button.
    pub(crate) fn handle_remote_mic(self, pressed: bool) -> bool {
        let _ = self.last_input.try_set(LastInput::Remote);
        let _ = self.used_shortcut.try_set(true);
        let capture = self.remote_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            if pressed {
                cb(RemoteTrigger::tap(RemoteButton::Mic));
            }
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        if self.dispatch_remote_nav_mic(pressed) {
            return true;
        }
        if pressed {
            let called = self.on_remote_mic_press.with(|slot| {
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
            return self.dispatch_trigger(&Binding::Remote(RemoteTrigger::tap(RemoteButton::Mic)), false);
        }
        self.on_remote_mic_release.with(|slot| {
            if let Some(cb) = slot {
                cb();
                true
            } else {
                false
            }
        })
    }

    /// Handles a double-tap on the remote's Microphone button (hands-free dictation toggle).
    pub(crate) fn handle_remote_mic_double_tap(self) -> bool {
        let _ = self.last_input.try_set(LastInput::Remote);
        let _ = self.used_shortcut.try_set(true);
        let capture = self.remote_capture.with(|slot| slot.as_ref().map(|(_, cb)| cb.clone()));
        if let Some(cb) = capture {
            cb(RemoteTrigger::double_tap(RemoteButton::Mic));
            return true;
        }
        if self.is_recording.get_untracked() || self.quick_bind.with_untracked(Option::is_some) {
            return false;
        }
        if self.dispatch_remote_nav_mic(true) {
            return true;
        }
        let called = self.on_remote_mic_double_tap.with(|slot| {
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
        self.dispatch_trigger(&Binding::Remote(RemoteTrigger::double_tap(RemoteButton::Mic)), false)
    }

    fn dispatch_trigger(self, trigger: &Binding, repeat: bool) -> bool {
        let current_os = current_os();
        let mut matched: Vec<ActionId> = self.config.with_untracked(|cfg| {
            ActionId::ALL
                .into_iter()
                .filter(|&action| {
                    (!repeat || action.repeats_on_hold())
                        && cfg.bindings_for(action, current_os).iter().any(|b| b.same_trigger(trigger, current_os))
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
    /// the user's current keyboard bindings.
    pub(crate) fn keyboard_host(self) -> impl IntoElement {
        dynamic(move || {
            let _ = self.revision.get();
            if !is_desktop() {
                return view().into_element();
            }
            untracked(|| {
                let current_os = current_os();
                let apple = apple_keys();
                // Group actions by parsed Keystroke so each physical stroke is registered once.
                let mut grouped: Vec<(Keystroke, String, Vec<ActionId>)> = Vec::new();
                self.config.with_untracked(|cfg| {
                    for action in ActionId::ALL {
                        for binding in cfg.bindings_for(action, current_os) {
                            let Binding::Key(raw) = binding else { continue };
                            let Ok(parsed) = Keystroke::parse_with(&raw, apple) else { continue };
                            if parsed.reserved(current_os).is_some() {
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
                    let stroke_text = raw.clone();
                    on_key_with(&raw, options, move |_| {
                        self.dispatch_keystroke(&stroke_text);
                    });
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

fn scope_rank(scope: ActionScope) -> u8 {
    match scope {
        ActionScope::Card => 0,
        ActionScope::Terminal => 1,
        ActionScope::Stage => 2,
        ActionScope::Session => 3,
        ActionScope::Global => 4,
    }
}

fn resolve_active_card_id(cards: &[CardRegistration], selected: Option<u64>) -> Option<u64> {
    if let Some(sel) = selected
        && cards.iter().any(|c| c.id == sel)
    {
        return Some(sel);
    }
    // Highest priority tier wins; within the same tier, most recently mounted (bottom of feed) wins.
    cards.iter().enumerate().max_by_key(|(idx, c)| (c.priority, *idx)).map(|(_, c)| c.id)
}

fn current_os() -> Os {
    let built_for = if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(target_os = "windows") {
        Os::Windows
    } else {
        Os::Linux
    };
    try_os().unwrap_or(built_for)
}

/// Convenience helper: fetches `Keybindings` from NSH reactive context.
pub(crate) fn current_keybindings() -> Option<Keybindings> {
    use_context::<Keybindings>()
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
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() }; // disable timing flake in unit test
            cfg.apply_preset(Preset::Gamepad);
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

            // Gamepad South (A) triggers CardPrimary on Request card.
            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::South), false));
            assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(OFFER_COUNT.load(Ordering::SeqCst), 0);

            // Overlay open suppresses Card scope, so East (B) falls through to NavDismiss instead of CardReject!
            kb.set_overlay_blocks_cards(true);
            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::East), false));
            assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(DISMISS_COUNT.load(Ordering::SeqCst), 1);

            // Close overlay -> East (B) now triggers CardReject.
            kb.set_overlay_blocks_cards(false);
            assert!(kb.handle_gamepad_chord(PadChord::single(PadButton::East), false));
            assert_eq!(ALLOW_COUNT.load(Ordering::SeqCst), 11);

            // Cycle active card to Offer -> South now triggers Offer primary!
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
            let cfg = KeybindingsConfig { arrival_guard_ms: 5_000, ..KeybindingsConfig::default() }; // long guard window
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
            // Commit action blocked while within arrival guard.
            assert!(!kb.dispatch_action(ActionId::CardPrimary));
            // Non-commit inspect action is NOT blocked by arrival guard.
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
    fn remote_hold_ok_suppresses_leaked_enter_keystroke_so_hold_fires_secondary() {
        static PRIMARY_HITS: AtomicUsize = AtomicUsize::new(0);
        static SECONDARY_HITS: AtomicUsize = AtomicUsize::new(0);
        PRIMARY_HITS.store(0, Ordering::SeqCst);
        SECONDARY_HITS.store(0, Ordering::SeqCst);

        #[component]
        fn HoldHarness() -> impl IntoElement {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);
            let control = RemoteControl::for_test();
            kb.remote_control.replace(Some(Arc::clone(&control)));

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

            // Simulate pressing and holding OK on an unseized BLE remote (HID 0x07:0x28 = Return).
            // Even if macOS delivers the leaked Enter KeyDown into NSH (e.g. without Accessibility
            // permission for CGEventTap), dispatch_keystroke must ignore it so Hold OK can fire
            // CardSecondary ("Allow, always") instead of premature CardPrimary ("Allow").
            control.record_hid_input(0x07, 0x28, true, Instant::now());
            assert!(!kb.dispatch_keystroke("enter"));
            assert_eq!(PRIMARY_HITS.load(Ordering::SeqCst), 0);

            assert!(kb.handle_remote_trigger(RemoteTrigger::hold(RemoteButton::Ok), false));
            assert_eq!(PRIMARY_HITS.load(Ordering::SeqCst), 0);
            assert_eq!(SECONDARY_HITS.load(Ordering::SeqCst), 1);

            // Once the remote is no longer suppressing Return, a real keyboard Enter works normally.
            control.clear_suppressor();
            assert!(kb.dispatch_keystroke("enter"));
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
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);

            // Cycle mode without Stage: Session <-> Navigate.
            assert_eq!(kb.remote_mode(), RemoteMode::Session);
            assert_eq!(kb.cycle_remote_mode(false), RemoteMode::Navigate);
            assert_eq!(kb.cycle_remote_mode(false), RemoteMode::Session);
            // Cycle mode with Stage open: Session -> Navigate -> Stage -> Session.
            assert_eq!(kb.cycle_remote_mode(true), RemoteMode::Navigate);
            assert_eq!(kb.cycle_remote_mode(true), RemoteMode::Stage);
            assert_eq!(kb.cycle_remote_mode(true), RemoteMode::Session);

            // Direct mode toggles: Hold Home -> Navigate, Hold TV -> Stage.
            assert_eq!(kb.toggle_remote_stage(), RemoteMode::Stage);
            assert_eq!(kb.toggle_remote_navigate(), RemoteMode::Navigate);
            assert_eq!(kb.toggle_remote_navigate(), RemoteMode::Session);
            assert!(kb.remote_active());

            // Hold Home triggers RemoteCycleMode.
            kb.register_action(ActionId::RemoteCycleMode, move || {
                CYCLE_HITS.fetch_add(1, Ordering::SeqCst);
                kb.cycle_remote_mode(false);
                true
            });
            assert!(kb.handle_remote_trigger(RemoteTrigger::hold(RemoteButton::Home), false));
            assert_eq!(CYCLE_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(kb.remote_mode(), RemoteMode::Navigate);

            // Tap Menu opens Palette when no inspectable card is mounted.
            kb.register_action(ActionId::NavPaletteSessions, || {
                PALETTE_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            assert!(kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Menu), false));
            assert_eq!(PALETTE_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(INSPECT_HITS.load(Ordering::SeqCst), 0);

            // With an inspectable card mounted, Tap Menu inspects the card instead of opening Palette.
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
            assert!(kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Menu), false));
            assert_eq!(INSPECT_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(PALETTE_HITS.load(Ordering::SeqCst), 1);

            // Overlay priority outranks Surface priority; returning false on mic_press falls through.
            let overlay_active = signal(false);
            kb.set_remote_mic_handlers(
                || {
                    COMPOSER_MIC.fetch_add(1, Ordering::SeqCst);
                },
                || {},
                || {
                    COMPOSER_MIC.fetch_add(10, Ordering::SeqCst);
                },
            );
            kb.register_remote_nav(
                RemoteNavPriority::Surface,
                move || kb.remote_mode() == RemoteMode::Navigate,
                RemoteNavHandlers {
                    up: Some(Rc::new(|| {
                        SURFACE_UP.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    mic_press: Some(Rc::new(|| {
                        NAV_MIC_PREP.fetch_add(1, Ordering::SeqCst);
                        false
                    })),
                    ..RemoteNavHandlers::default()
                },
            );
            kb.register_remote_nav(
                RemoteNavPriority::Overlay,
                move || overlay_active.get(),
                RemoteNavHandlers {
                    up: Some(Rc::new(|| {
                        OVERLAY_UP.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    mic_press: Some(Rc::new(|| true)),
                    ..RemoteNavHandlers::default()
                },
            );

            assert!(kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Up), false));
            assert_eq!(SURFACE_UP.load(Ordering::SeqCst), 1);
            assert_eq!(OVERLAY_UP.load(Ordering::SeqCst), 0);

            // Surface mic_press runs prep and falls through to composer mic handler.
            assert!(kb.handle_remote_mic(true));
            assert_eq!(NAV_MIC_PREP.load(Ordering::SeqCst), 1);
            assert_eq!(COMPOSER_MIC.load(Ordering::SeqCst), 1);
            assert!(kb.handle_remote_mic_double_tap());
            assert_eq!(COMPOSER_MIC.load(Ordering::SeqCst), 11);

            // Overlay active intercepts both Up and Mic exclusively.
            overlay_active.set(true);
            assert!(kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Up), false));
            assert_eq!(OVERLAY_UP.load(Ordering::SeqCst), 1);
            assert_eq!(SURFACE_UP.load(Ordering::SeqCst), 1);
            assert!(kb.handle_remote_mic(true));
            assert_eq!(COMPOSER_MIC.load(Ordering::SeqCst), 11);

            nsh_core::element::desktop::window().id("main").open(true).content(view)
        }

        let mut config = EngineConfig::new(Root::of::<ModeHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let _app = Headless::start(config).unwrap();
    }

    #[test]
    fn composer_confirm_active_outranks_cards_for_remote_ok_back_and_keyboard_enter() {
        static CANVAS_HITS: AtomicUsize = AtomicUsize::new(0);
        static CARD_REJECT_HITS: AtomicUsize = AtomicUsize::new(0);
        static SEND_HITS: AtomicUsize = AtomicUsize::new(0);
        static DISMISS_HITS: AtomicUsize = AtomicUsize::new(0);
        static SURFACE_OK_HITS: AtomicUsize = AtomicUsize::new(0);
        static PANE_OK_HITS: AtomicUsize = AtomicUsize::new(0);
        CANVAS_HITS.store(0, Ordering::SeqCst);
        CARD_REJECT_HITS.store(0, Ordering::SeqCst);
        SEND_HITS.store(0, Ordering::SeqCst);
        DISMISS_HITS.store(0, Ordering::SeqCst);
        SURFACE_OK_HITS.store(0, Ordering::SeqCst);
        PANE_OK_HITS.store(0, Ordering::SeqCst);

        #[component]
        fn ComposerPriorityHarness() -> impl IntoElement {
            let mut cfg = KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() };
            cfg.apply_preset(Preset::TvRemote);
            let kb = Keybindings::in_memory(cfg);

            let card_id = kb.register_card(
                CardPriority::Plugin,
                CardHandlers {
                    primary: Some(Rc::new(|| {
                        CANVAS_HITS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    reject: Some(Rc::new(|| {
                        CARD_REJECT_HITS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..CardHandlers::default()
                },
            );

            kb.register_action(ActionId::ComposerSend, || {
                SEND_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });
            kb.register_action(ActionId::NavDismiss, || {
                DISMISS_HITS.fetch_add(1, Ordering::SeqCst);
                true
            });

            let surface_active = signal(true);
            let pane_active = signal(false);
            let composer_nav_active = signal(false);

            kb.register_remote_nav(
                RemoteNavPriority::Surface,
                move || surface_active.get(),
                RemoteNavHandlers {
                    ok: Some(Rc::new(|| {
                        SURFACE_OK_HITS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..RemoteNavHandlers::default()
                },
            );
            kb.register_remote_nav(
                RemoteNavPriority::Composer,
                move || composer_nav_active.get(),
                RemoteNavHandlers {
                    ok: Some(Rc::new(|| {
                        SEND_HITS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    back: Some(Rc::new(|| {
                        DISMISS_HITS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..RemoteNavHandlers::default()
                },
            );
            kb.register_remote_nav(
                RemoteNavPriority::Pane,
                move || pane_active.get(),
                RemoteNavHandlers {
                    ok: Some(Rc::new(|| {
                        PANE_OK_HITS.fetch_add(1, Ordering::SeqCst);
                        true
                    })),
                    ..RemoteNavHandlers::default()
                },
            );

            // Initially, card is active and keyboard Enter / remote OK hit card / surface.
            assert_eq!(kb.active_card_id(), Some(card_id));
            assert!(kb.dispatch_keystroke("enter"));
            assert_eq!(CANVAS_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(SEND_HITS.load(Ordering::SeqCst), 0);

            // With composer confirmation active: card badge hides, Enter sends, Escape/Backspace dismiss.
            kb.set_composer_confirm_active(true);
            assert_eq!(kb.active_card_id(), None);
            assert!(kb.dispatch_keystroke("enter"));
            assert_eq!(SEND_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(CANVAS_HITS.load(Ordering::SeqCst), 1);

            assert!(kb.dispatch_keystroke("escape"));
            assert!(kb.dispatch_keystroke("backspace"));
            assert_eq!(DISMISS_HITS.load(Ordering::SeqCst), 2);
            assert_eq!(CARD_REJECT_HITS.load(Ordering::SeqCst), 0);

            // RemoteNavPriority::Composer outranks Surface, but Pane (Glance) outranks Composer.
            composer_nav_active.set(true);
            assert!(kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Ok), false));
            assert_eq!(SEND_HITS.load(Ordering::SeqCst), 2);
            assert_eq!(SURFACE_OK_HITS.load(Ordering::SeqCst), 0);

            pane_active.set(true);
            assert!(kb.handle_remote_trigger(RemoteTrigger::tap(RemoteButton::Ok), false));
            assert_eq!(PANE_OK_HITS.load(Ordering::SeqCst), 1);
            assert_eq!(SEND_HITS.load(Ordering::SeqCst), 2);

            // Clearing composer confirmation restores the active card badge.
            kb.set_composer_confirm_active(false);
            assert_eq!(kb.active_card_id(), Some(card_id));

            nsh_core::element::desktop::window().id("main").open(true).content(view)
        }

        let mut config = EngineConfig::new(Root::of::<ComposerPriorityHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let _app = Headless::start(config).unwrap();
    }
}
