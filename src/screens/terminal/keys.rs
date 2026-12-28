use crate::i18n::tr;
use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use nsh_base::MenuButtonItem;
use nsh_core::{Haptic, HapticImpact, TouchEvent, TouchPhase, platform::Os, prelude::*};
use web_time::Instant;

use crate::{
    terminal::Shells,
    ui::{
        Icon, WheelDirection, key_attach_menu_button, key_bar_divider, key_bar_frame_with_leading, key_button,
        key_circle_button, key_direction_wheel, key_icon_button, key_icon_toggle_button,
    },
};

/// Minimum keyboard height treated as an on-screen software keyboard rather than iPadOS's
/// compact hardware-keyboard input-assistant strip (~44–65pt). Matches `HOME_KEYBOARD_COLLAPSE`
/// in `ui::layout::pages`.
pub(crate) const SOFT_KEYBOARD_MIN_HEIGHT: f32 = 120.0;

/// True when an on-screen software keyboard is up (excluding compact hardware-keyboard assistant
/// strips on iPadOS).
pub(crate) fn soft_keyboard_visible() -> bool {
    keyboard_height().0 >= SOFT_KEYBOARD_MIN_HEIGHT
}

static NEXT_TARGET_ID: AtomicU64 = AtomicU64::new(1);

/// Optional clipboard & file-upload actions attached to a mobile terminal key bar target.
#[derive(Clone)]
pub(crate) struct TerminalKeyActions {
    pub paste: Rc<dyn Fn()>,
    pub upload_photo: Rc<dyn Fn()>,
    pub upload_files: Rc<dyn Fn()>,
    pub can_upload: Rc<dyn Fn() -> bool>,
    pub uploading: Rc<dyn Fn() -> bool>,
}

/// Registration for an interactive terminal surface participating in the single shared mobile
/// key bar.
#[derive(Clone)]
pub(crate) struct TerminalKeyTarget {
    id: u64,
    label: Rc<dyn Fn() -> SharedString>,
    send: Rc<dyn Fn(&str)>,
    app_cursor: Rc<dyn Fn() -> bool>,
    can_accept: Rc<dyn Fn() -> bool>,
    refocus: Rc<dyn Fn()>,
    actions: Option<TerminalKeyActions>,
}

impl PartialEq for TerminalKeyTarget {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for TerminalKeyTarget {}

impl TerminalKeyTarget {
    pub(crate) fn new(
        label: impl Fn() -> SharedString + 'static,
        send: impl Fn(&str) + 'static,
        app_cursor: impl Fn() -> bool + 'static,
        can_accept: impl Fn() -> bool + 'static,
        refocus: impl Fn() + 'static,
    ) -> Self {
        Self {
            id: NEXT_TARGET_ID.fetch_add(1, Ordering::Relaxed),
            label: Rc::new(label),
            send: Rc::new(send),
            app_cursor: Rc::new(app_cursor),
            can_accept: Rc::new(can_accept),
            refocus: Rc::new(refocus),
            actions: None,
        }
    }

    pub(crate) fn with_actions(mut self, actions: TerminalKeyActions) -> Self {
        self.actions = Some(actions);
        self
    }
}

/// Workspace-scoped coordinator for the single shared mobile terminal key bar.
///
/// Provided once at the sessions root so that at most one accessory key bar appears above the
/// software keyboard even when two terminals (e.g. Rex and the Right Stage) are open side by side
/// on iPad, automatically following keyboard focus and clearing sticky modifiers on handoff.
#[derive(Clone, Copy)]
pub(crate) struct TerminalKeys {
    active: Signal<Option<TerminalKeyTarget>>,
    retained: Signal<Option<TerminalKeyTarget>>,
    bar_focused: Signal<bool>,
    /// The bar's own menu is open: it has the focus, and the software keyboard may be away.
    menu_open: Signal<bool>,
    modifiers: Signal<Modifiers>,
}

impl TerminalKeys {
    pub(crate) fn provide() -> Self {
        let hub = Self {
            active: signal(None),
            retained: signal(None),
            bar_focused: signal(false),
            menu_open: signal(false),
            modifiers: signal(Modifiers::default()),
        };
        provide_context(hub);
        hub
    }

    pub(crate) fn current() -> Option<Self> {
        use_context::<Self>()
    }

    pub(crate) fn modifiers(self) -> Signal<Modifiers> {
        self.modifiers
    }

    pub(crate) fn clear_modifiers_if_active(self, id: u64) {
        let is_active = self.active.with_untracked(|cur| cur.as_ref().is_some_and(|c| c.id == id));
        if is_active {
            self.modifiers.set(Modifiers::default());
        }
    }

    pub(crate) fn focus(self, target: TerminalKeyTarget) {
        let switching = self.retained.with_untracked(|prev| prev.as_ref().is_some_and(|p| p.id != target.id));
        if switching {
            self.modifiers.set(Modifiers::default());
        }
        self.active.set(Some(target.clone()));
        self.retained.set(Some(target));
    }

    pub(crate) fn blur(self, id: u64) {
        let is_active = self.active.with_untracked(|cur| cur.as_ref().is_some_and(|c| c.id == id));
        if is_active {
            self.active.set(None);
        }
    }

    pub(crate) fn unregister(self, id: u64) {
        let is_active = self.active.with_untracked(|cur| cur.as_ref().is_some_and(|c| c.id == id));
        if is_active {
            self.active.set(None);
            self.modifiers.set(Modifiers::default());
        }
        let is_retained = self.retained.with_untracked(|cur| cur.as_ref().is_some_and(|c| c.id == id));
        if is_retained {
            self.retained.set(None);
        }
    }

    /// Binds a terminal wrapper's focus lifecycle to this shared key bar hub and returns the
    /// registered target id.
    pub(crate) fn bind(self, host_ref: ElementRef, target: TerminalKeyTarget) -> u64 {
        let id = target.id;
        host_ref.on_focus_in(move || self.focus(target.clone()));
        host_ref.on_focus_out(move || self.blur(id));
        cleanup(move || self.unregister(id));
        id
    }

    fn current_target(self) -> Option<TerminalKeyTarget> {
        let on_the_bar = || self.bar_focused.get() || self.menu_open.get();
        self.active.get().or_else(|| on_the_bar().then(|| self.retained.get()).flatten())
    }

    fn current_target_untracked(self) -> Option<TerminalKeyTarget> {
        untracked(|| self.current_target())
    }

    /// Renders the single shared accessory bar above the software keyboard whenever a bound
    /// interactive terminal holds focus and an on-screen software keyboard is visible, and for as
    /// long as its own menu is open.
    pub(crate) fn shared_bar(self) -> impl IntoElement {
        let bar_ref = element_ref();
        bar_ref.on_focus_in(move || self.bar_focused.set(true));
        bar_ref.on_focus_out(move || self.bar_focused.set(false));

        let sink = KeySink {
            send: Rc::new(move |bytes: &str| {
                if let Some(target) = self.current_target_untracked()
                    && untracked(|| (target.can_accept)())
                {
                    (target.send)(bytes);
                }
            }),
            app_cursor: Rc::new(move || {
                self.current_target_untracked().is_some_and(|target| untracked(|| (target.app_cursor)()))
            }),
        };
        let target_label = move || self.current_target().map(|target| (target.label)()).unwrap_or_default();
        let actions = TerminalKeyActions {
            paste: Rc::new(move || {
                if let Some(actions) = self.current_target_untracked().and_then(|t| t.actions) {
                    (actions.paste)();
                }
            }),
            upload_photo: Rc::new(move || {
                if let Some(actions) = self.current_target_untracked().and_then(|t| t.actions) {
                    (actions.upload_photo)();
                }
            }),
            upload_files: Rc::new(move || {
                if let Some(actions) = self.current_target_untracked().and_then(|t| t.actions) {
                    (actions.upload_files)();
                }
            }),
            can_upload: Rc::new(move || {
                self.current_target().and_then(|t| t.actions).is_some_and(|actions| (actions.can_upload)())
            }),
            uploading: Rc::new(move || {
                self.current_target().and_then(|t| t.actions).is_some_and(|actions| (actions.uploading)())
            }),
        };
        let has_actions = computed(move || self.current_target().is_some_and(|t| t.actions.is_some()));
        let visible = computed(move || {
            (soft_keyboard_visible() || self.menu_open.get())
                && self.current_target().is_some_and(|target| (target.can_accept)())
        });
        // A browser moves the focus to what a finger presses, and the software keyboard goes with it,
        // unless that same touch gives the focus to a field. The system's apps leave it alone. The
        // terminal the bar stayed for, while its menu was open or a key of it had the focus, gets it
        // back the same way.
        let touched = move |touch: &TouchEvent| {
            if touch.phase == TouchPhase::Start
                && let Some(target) = self.current_target_untracked()
            {
                (target.refocus)();
            }
        };
        dynamic(move || {
            visible.get().then(|| {
                let actions = has_actions.get().then(|| (actions.clone(), self.menu_open));
                visible_bar_with_target(sink.clone(), self.modifiers, Some(target_label), actions)
                    .element_ref(&bar_ref)
                    .when(os() == Os::Web, |bar| bar.on_touch(touched))
            })
        })
    }
}

const WHEEL_ENGAGE_DEADZONE: f32 = 10.0;
const WHEEL_RELEASE_DEADZONE: f32 = 6.0;
const WHEEL_AXIS_HYSTERESIS: f32 = 1.55;
const WHEEL_MAX_TRAVEL: f32 = 10.5;
const WHEEL_FULL_PULL: f32 = 64.0;
const WHEEL_TURBO_THRESHOLD: f32 = 0.75;
const WHEEL_TAP_INNER: f32 = 5.0;
const WHEEL_TAP_NUDGE: f32 = 5.5;
const WHEEL_TAP_FLASH_MS: u64 = 130;
const WHEEL_INITIAL_REPEAT_MS: u64 = 420;
const WHEEL_INITIAL_REPEAT_MIN_MS: u64 = 340;
const WHEEL_SWITCH_REPEAT_MS: u64 = 360;
const WHEEL_SWITCH_REPEAT_MIN_MS: u64 = 290;
const WHEEL_SLOW_REPEAT_MS: u64 = 280;
const WHEEL_FAST_REPEAT_MS: u64 = 120;
const WHEEL_REENGAGE_COOLDOWN_MS: u64 = 180;

/// Sticky one-shot modifiers armed from the mobile terminal key bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub cmd: bool,
}

impl Modifiers {
    pub(crate) fn is_empty(self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.cmd
    }

    /// xterm / Kitty modifier parameter (`1 + shift(1) + alt(2) + ctrl(4) + super(8)`), or `None`
    /// when unmodified.
    fn xterm_param(self) -> Option<u8> {
        let mask =
            u8::from(self.shift) | (u8::from(self.alt) << 1) | (u8::from(self.ctrl) << 2) | (u8::from(self.cmd) << 3);
        (mask != 0).then_some(mask + 1)
    }
}

/// True when `data` combined with armed `mods` is the mobile `⌘V` paste chord.
pub(crate) fn is_paste_chord(data: &str, mods: Modifiers) -> bool {
    mods.cmd && !mods.ctrl && !mods.alt && matches!(data, "v" | "V")
}

/// Keys exposed by the mobile terminal key bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolKey {
    Escape,
    Tab,
    Left,
    Up,
    Down,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Char(char),
}

/// Kind of directional step emitted by the Direction Wheel, selecting its haptic cue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WheelStepKind {
    /// Initial directional engagement, axis switch, or quadrant tap.
    Engage,
    /// Sustained auto-repeat step while holding a direction.
    Repeat,
}

pub(super) fn wheel_step_haptic(kind: WheelStepKind) -> Haptic {
    match kind {
        WheelStepKind::Engage => Haptic::Impact(HapticImpact::Light),
        WheelStepKind::Repeat => Haptic::Selection,
    }
}

fn wheel_tool_key(dir: WheelDirection) -> ToolKey {
    match dir {
        WheelDirection::Up => ToolKey::Up,
        WheelDirection::Down => ToolKey::Down,
        WheelDirection::Left => ToolKey::Left,
        WheelDirection::Right => ToolKey::Right,
    }
}

pub(super) fn wheel_tap_nudge(dir: WheelDirection) -> (f32, f32) {
    match dir {
        WheelDirection::Up => (0.0, -WHEEL_TAP_NUDGE),
        WheelDirection::Down => (0.0, WHEEL_TAP_NUDGE),
        WheelDirection::Left => (-WHEEL_TAP_NUDGE, 0.0),
        WheelDirection::Right => (WHEEL_TAP_NUDGE, 0.0),
    }
}

fn wheel_return_spring() -> Spring {
    Spring { stiffness: 380.0, damping: 28.0, mass: 1.0, velocity: None, frame_rate: None }
}

/// Result of sampling a touch drag `(dx, dy)` relative to the direction wheel's touch-down point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WheelSample {
    pub thumb_x: f32,
    pub thumb_y: f32,
    pub direction: Option<WheelDirection>,
    pub repeat_ms: u64,
    pub pull: f32,
}

/// Computes circularly clamped puck translation, active cardinal direction, and deflection-scaled
/// repeat cadence from a drag delta `(dx, dy)` in points, starting from neutral.
#[cfg(test)]
pub(super) fn wheel_sample(dx: f32, dy: f32) -> WheelSample {
    wheel_sample_with_prev(dx, dy, None)
}

/// Samples a touch drag `(dx, dy)` with deadzone hysteresis and diagonal axis stickiness relative
/// to `prev`, preventing thumb micro-tremors from misfiring arrows or jumping axes unintentionally.
pub(super) fn wheel_sample_with_prev(dx: f32, dy: f32, prev: Option<WheelDirection>) -> WheelSample {
    let dist = dx.hypot(dy);
    let (thumb_x, thumb_y) = if dist > WHEEL_MAX_TRAVEL {
        let scale = WHEEL_MAX_TRAVEL / dist;
        (dx * scale, dy * scale)
    } else {
        (dx, dy)
    };
    let deadzone = if prev.is_some() { WHEEL_RELEASE_DEADZONE } else { WHEEL_ENGAGE_DEADZONE };
    if dist < deadzone {
        return WheelSample { thumb_x, thumb_y, direction: None, repeat_ms: WHEEL_SLOW_REPEAT_MS, pull: 0.0 };
    }
    let horizontal = match prev {
        Some(WheelDirection::Left | WheelDirection::Right) => dy.abs() <= dx.abs() * WHEEL_AXIS_HYSTERESIS,
        Some(WheelDirection::Up | WheelDirection::Down) => dx.abs() > dy.abs() * WHEEL_AXIS_HYSTERESIS,
        None => dx.abs() >= dy.abs(),
    };
    let direction = if horizontal {
        if dx < 0.0 { WheelDirection::Left } else { WheelDirection::Right }
    } else if dy < 0.0 {
        WheelDirection::Up
    } else {
        WheelDirection::Down
    };
    let pull = ((dist - WHEEL_ENGAGE_DEADZONE) / (WHEEL_FULL_PULL - WHEEL_ENGAGE_DEADZONE)).clamp(0.0, 1.0);
    let curved = 0.25 * pull + 0.75 * pull * pull;
    let span = (WHEEL_SLOW_REPEAT_MS - WHEEL_FAST_REPEAT_MS) as f32;
    let repeat_ms = WHEEL_SLOW_REPEAT_MS - (span * curved).round() as u64;
    WheelSample { thumb_x, thumb_y, direction: Some(direction), repeat_ms, pull }
}

/// Returns whether entering `dir` should immediately fire an arrow step rather than waiting for the
/// next repeat tick. Prevents deadzone-boundary thumb jitter from double-firing the same direction
/// inside a single continuous drag, while always firing immediately on fresh engagements or
/// deliberate direction changes.
pub(super) fn wheel_should_emit_immediately(
    last_emit: Option<(WheelDirection, Instant)>,
    dir: WheelDirection,
    now: Instant,
) -> bool {
    match last_emit {
        Some((prev_dir, at)) if prev_dir == dir => {
            now.saturating_duration_since(at) >= Duration::from_millis(WHEEL_REENGAGE_COOLDOWN_MS)
        }
        _ => true,
    }
}

/// Delay before the second arrow fires when entering or switching to a direction, keeping quick
/// single-step flicks from accidentally double-firing while remaining snappy on sustained holds.
pub(super) fn wheel_initial_delay_ms(prev: Option<WheelDirection>, pull: f32) -> u64 {
    let (max_ms, min_ms) = if prev.is_some() {
        (WHEEL_SWITCH_REPEAT_MS, WHEEL_SWITCH_REPEAT_MIN_MS)
    } else {
        (WHEEL_INITIAL_REPEAT_MS, WHEEL_INITIAL_REPEAT_MIN_MS)
    };
    let span = (max_ms - min_ms) as f32;
    max_ms - (span * pull.clamp(0.0, 1.0)).round() as u64
}

/// Resolves a quick tap inside the direction wheel (without dragging past the deadzone) into a
/// single cardinal arrow step when tapped outside the center hub.
pub(super) fn wheel_tap_direction(loc_x: f32, loc_y: f32, side: f32) -> Option<WheelDirection> {
    let center = side * 0.5;
    let dx = loc_x - center;
    let dy = loc_y - center;
    if dx.hypot(dy) < WHEEL_TAP_INNER {
        return None;
    }
    Some(if dx.abs() >= dy.abs() {
        if dx < 0.0 { WheelDirection::Left } else { WheelDirection::Right }
    } else if dy < 0.0 {
        WheelDirection::Up
    } else {
        WheelDirection::Down
    })
}

fn encode_cursor(code: char, mods: Modifiers, application_cursor: bool) -> String {
    // Cmd+Left / Cmd+Right jump to line start / end, matching Apple terminals (`APPLE_LINE_EDITING`).
    if mods.cmd && !mods.ctrl && !mods.alt && !mods.shift {
        match code {
            'D' => return "\x01".to_owned(),
            'C' => return "\x05".to_owned(),
            _ => {}
        }
    }
    // Alt+Left / Alt+Right send readline's backward-word / forward-word sequences, matching
    // `nsh_base::Terminal`'s hardware key bindings.
    if mods.alt && !mods.ctrl && !mods.shift && !mods.cmd {
        match code {
            'D' => return "\x1bb".to_owned(),
            'C' => return "\x1bf".to_owned(),
            _ => {}
        }
    }
    match mods.xterm_param() {
        Some(param) => format!("\x1b[1;{param}{code}"),
        None if application_cursor => format!("\x1bO{code}"),
        None => format!("\x1b[{code}"),
    }
}

fn encode_tilde(number: u8, mods: Modifiers) -> String {
    match mods.xterm_param() {
        Some(param) => format!("\x1b[{number};{param}~"),
        None => format!("\x1b[{number}~"),
    }
}

/// Encodes a [`ToolKey`] press with the currently armed [`Modifiers`] and DECCKM cursor mode.
pub(super) fn encode_key(key: ToolKey, mods: Modifiers, application_cursor: bool) -> String {
    match key {
        ToolKey::Escape => "\x1b".to_owned(),
        ToolKey::Tab => match (mods.alt, mods.shift) {
            (false, true) => "\x1b[Z".to_owned(),
            (true, true) => "\x1b\x1b[Z".to_owned(),
            (true, false) => "\x1b\t".to_owned(),
            (false, false) => "\t".to_owned(),
        },
        ToolKey::Up => encode_cursor('A', mods, application_cursor),
        ToolKey::Down => encode_cursor('B', mods, application_cursor),
        ToolKey::Right => encode_cursor('C', mods, application_cursor),
        ToolKey::Left => encode_cursor('D', mods, application_cursor),
        ToolKey::Home => encode_cursor('H', mods, application_cursor),
        ToolKey::End => encode_cursor('F', mods, application_cursor),
        ToolKey::PageUp => encode_tilde(5, mods),
        ToolKey::PageDown => encode_tilde(6, mods),
        ToolKey::Char(ch) => {
            let mut buf = [0_u8; 4];
            apply_modifiers(ch.encode_utf8(&mut buf), mods)
        }
    }
}

fn ctrl_byte(ch: char) -> Option<u8> {
    match ch {
        'a'..='z' => Some(ch as u8 - b'a' + 1),
        'A'..='Z' => Some(ch as u8 - b'A' + 1),
        ' ' | '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' | '~' => Some(0x1e),
        '_' | '/' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// Applies armed [`Modifiers`] to bytes arriving from the software (or hardware) keyboard.
pub(crate) fn apply_modifiers(data: &str, mods: Modifiers) -> String {
    if mods.is_empty() || data.is_empty() {
        return data.to_owned();
    }

    // Re-encode bare arrow/home/end/tilde escape sequences if a touch modifier was armed alongside
    // a hardware keyboard press (e.g. on iPad).
    if let Some(code) = data
        .strip_prefix("\x1b[")
        .or_else(|| data.strip_prefix("\x1bO"))
        .filter(|rest| rest.len() == 1)
        .and_then(|rest| rest.chars().next())
        .filter(|c| matches!(c, 'A' | 'B' | 'C' | 'D' | 'H' | 'F'))
    {
        return encode_cursor(code, mods, false);
    }
    if let Some(number) = match data {
        "\x1b[2~" => Some(2),
        "\x1b[3~" => Some(3),
        "\x1b[5~" => Some(5),
        "\x1b[6~" => Some(6),
        _ => None,
    } {
        if number == 3 && mods.cmd && !mods.ctrl && !mods.alt && !mods.shift {
            return "\x0b".to_owned();
        }
        if number == 3 && mods.alt && !mods.ctrl && !mods.shift && !mods.cmd {
            return "\x1bd".to_owned();
        }
        return encode_tilde(number, mods);
    }

    let mut chars = data.chars();
    let Some(ch) = chars.next() else {
        return data.to_owned();
    };
    if chars.next().is_some() {
        // Multi-character paste or IME commit: do not mangle pasted text.
        return data.to_owned();
    }

    match ch {
        '\r' => {
            if (mods.shift || mods.alt) && !mods.ctrl && !mods.cmd {
                "\x1b\r".to_owned()
            } else {
                "\r".to_owned()
            }
        }
        '\x7f' => {
            if mods.cmd && !mods.ctrl && !mods.alt {
                "\x15".to_owned()
            } else if mods.ctrl && mods.alt {
                "\x1b\x08".to_owned()
            } else if mods.alt {
                "\x1b\x7f".to_owned()
            } else if mods.ctrl {
                "\x08".to_owned()
            } else {
                "\x7f".to_owned()
            }
        }
        '\t' => encode_key(ToolKey::Tab, mods, false),
        _ if mods.cmd => {
            // Apple terminal Cmd+K clears screen (Ctrl-L); other Cmd+<key> chords encode via
            // Kitty CSI u with the Super modifier bit so modern TUIs (Neovim, Ghostty, tmux)
            // receive them cleanly.
            if !mods.ctrl && !mods.alt && !mods.shift && matches!(ch, 'k' | 'K') {
                return "\x0c".to_owned();
            }
            let codepoint = ch.to_ascii_lowercase() as u32;
            let param = mods.xterm_param().unwrap_or(9);
            format!("\x1b[{codepoint};{param}u")
        }
        _ if mods.ctrl => {
            if let Some(byte) = ctrl_byte(ch) {
                let ctrl_char = byte as char;
                if mods.alt { format!("\x1b{ctrl_char}") } else { ctrl_char.to_string() }
            } else if mods.alt {
                format!("\x1b{ch}")
            } else {
                ch.to_string()
            }
        }
        _ => {
            let shifted = if mods.shift { ch.to_ascii_uppercase() } else { ch };
            if mods.alt { format!("\x1b{shifted}") } else { shifted.to_string() }
        }
    }
}

#[derive(Clone)]
struct KeySink {
    send: Rc<dyn Fn(&str)>,
    app_cursor: Rc<dyn Fn() -> bool>,
}

fn send_tool_key(sink: &KeySink, modifiers: Signal<Modifiers>, key: ToolKey) {
    let mods = modifiers.get_untracked();
    if !mods.is_empty() {
        modifiers.set(Modifiers::default());
    }
    let encoded = encode_key(key, mods, (sink.app_cursor)());
    (sink.send)(&encoded);
}

fn emit_wheel_step(sink: &KeySink, modifiers: Signal<Modifiers>, dir: WheelDirection, kind: WheelStepKind) {
    haptic(wheel_step_haptic(kind));
    send_tool_key(sink, modifiers, wheel_tool_key(dir));
}

fn schedule_wheel_repeat(
    token: u64,
    delay: Duration,
    alive: Rc<Cell<bool>>,
    hold: Rc<Cell<u64>>,
    interval_ms: Rc<Cell<u64>>,
    fire: Rc<dyn Fn()>,
) {
    set_timeout(delay, move || {
        if !alive.get() || hold.get() != token {
            return;
        }
        fire();
        let next = Duration::from_millis(interval_ms.get().clamp(WHEEL_FAST_REPEAT_MS, WHEEL_SLOW_REPEAT_MS));
        schedule_wheel_repeat(token, next, alive, hold, interval_ms, fire);
    });
}

/// Interactive circular Direction Wheel inspired by Rex mobile: tracks the finger 1:1 on a
/// circular thumbstick, fires cursor arrows with 1:1 haptic feedback on drag or quadrant tap,
/// applies deadzone and axis hysteresis, accelerates repeat cadence smoothly with pull distance,
/// shows active directional feedback above the thumb, and springs crisply back to center on release.
fn direction_wheel(sink: KeySink, modifiers: Signal<Modifiers>) -> View {
    let thumb_x = animated_value(0.0);
    let thumb_y = animated_value(0.0);
    let active_dir = signal(Option::<WheelDirection>::None);
    let visual_dir = signal(Option::<WheelDirection>::None);
    let engaged = signal(false);
    let turbo = signal(false);

    let alive = Rc::new(Cell::new(true));
    let hold_token = Rc::new(Cell::new(0_u64));
    let flash_token = Rc::new(Cell::new(0_u64));
    let repeat_ms = Rc::new(Cell::new(WHEEL_SLOW_REPEAT_MS));
    let last_emit = Rc::new(Cell::new(Option::<(WheelDirection, Instant)>::None));
    let moved_past_deadzone = Rc::new(Cell::new(false));
    let grant_loc = Rc::new(Cell::new(Point { x: Points(0.0), y: Points(0.0) }));
    let wheel_side = Rc::new(Cell::new(44.0_f32));

    let cleanup_alive = alive.clone();
    let cleanup_hold = hold_token.clone();
    let cleanup_flash = flash_token.clone();
    cleanup(move || {
        cleanup_alive.set(false);
        cleanup_hold.set(cleanup_hold.get().wrapping_add(1));
        cleanup_flash.set(cleanup_flash.get().wrapping_add(1));
    });

    let spring_home = move || {
        if reduce_motion() {
            thumb_x.set(0.0);
            thumb_y.set(0.0);
        } else {
            let spring = wheel_return_spring();
            let _ = thumb_x.spring(0.0, spring);
            let _ = thumb_y.spring(0.0, spring);
        }
    };

    let grant_moved = moved_past_deadzone.clone();
    let grant_point = grant_loc.clone();
    let grant_hold = hold_token.clone();
    let grant_flash = flash_token.clone();
    let grant_emit = last_emit.clone();

    let move_tx = thumb_x;
    let move_ty = thumb_y;
    let move_alive = alive.clone();
    let move_hold = hold_token.clone();
    let move_ms = repeat_ms.clone();
    let move_emit = last_emit.clone();
    let move_past = moved_past_deadzone.clone();
    let move_sink = sink.clone();

    let release_tx = thumb_x;
    let release_ty = thumb_y;
    let release_alive = alive.clone();
    let release_hold = hold_token.clone();
    let release_flash = flash_token.clone();
    let release_emit = last_emit.clone();
    let release_past = moved_past_deadzone.clone();
    let release_point = grant_loc.clone();
    let release_side = wheel_side.clone();
    let release_home = spring_home;
    let release_sink = sink;

    let cancel_hold = hold_token.clone();
    let cancel_flash = flash_token.clone();
    let cancel_emit = last_emit;
    let cancel_past = moved_past_deadzone.clone();
    let cancel_home = spring_home;

    let layout_side = wheel_side;

    key_direction_wheel(move || engaged.get(), move || visual_dir.get(), move || turbo.get(), &thumb_x, &thumb_y)
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 {
                layout_side.set(bounds.size.width.0);
            }
        })
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| {
            grant_hold.set(grant_hold.get().wrapping_add(1));
            grant_flash.set(grant_flash.get().wrapping_add(1));
            grant_emit.set(None);
            grant_moved.set(false);
            grant_point.set(event.location);
            active_dir.set(None);
            visual_dir.set(None);
            turbo.set(false);
            engaged.set(true);
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let prev = active_dir.get_untracked();
            let sample = wheel_sample_with_prev(event.gesture.delta.x.0, event.gesture.delta.y.0, prev);
            move_tx.set(sample.thumb_x);
            move_ty.set(sample.thumb_y);
            move_ms.set(sample.repeat_ms);
            let next_turbo = sample.direction.is_some() && sample.pull >= WHEEL_TURBO_THRESHOLD;
            if turbo.get_untracked() != next_turbo {
                turbo.set(next_turbo);
            }

            if sample.direction != prev {
                active_dir.set(sample.direction);
                visual_dir.set(sample.direction);
                let next_token = move_hold.get().wrapping_add(1);
                move_hold.set(next_token);
                if let Some(dir) = sample.direction {
                    move_past.set(true);
                    let now = Instant::now();
                    let emitted_now = wheel_should_emit_immediately(move_emit.get(), dir, now);
                    if emitted_now {
                        move_emit.set(Some((dir, now)));
                        emit_wheel_step(&move_sink, modifiers, dir, WheelStepKind::Engage);
                    }
                    let repeat_sink = move_sink.clone();
                    let repeat_emit = move_emit.clone();
                    let fire: Rc<dyn Fn()> = Rc::new(move || {
                        repeat_emit.set(Some((dir, Instant::now())));
                        emit_wheel_step(&repeat_sink, modifiers, dir, WheelStepKind::Repeat);
                    });
                    let initial = if emitted_now {
                        Duration::from_millis(wheel_initial_delay_ms(prev, sample.pull))
                    } else {
                        Duration::from_millis(sample.repeat_ms)
                    };
                    schedule_wheel_repeat(
                        next_token,
                        initial,
                        move_alive.clone(),
                        move_hold.clone(),
                        move_ms.clone(),
                        fire,
                    );
                }
            }
        })
        .on_responder_release(move |_: &ResponderEvent| {
            release_hold.set(release_hold.get().wrapping_add(1));
            release_emit.set(None);
            engaged.set(false);
            active_dir.set(None);
            turbo.set(false);
            if !release_past.replace(false) {
                let loc = release_point.get();
                if let Some(dir) = wheel_tap_direction(loc.x.0, loc.y.0, release_side.get()) {
                    emit_wheel_step(&release_sink, modifiers, dir, WheelStepKind::Engage);
                    visual_dir.set(Some(dir));
                    let token = release_flash.get().wrapping_add(1);
                    release_flash.set(token);
                    let flash_alive = release_alive.clone();
                    let flash_cell = release_flash.clone();
                    set_timeout(Duration::from_millis(WHEEL_TAP_FLASH_MS), move || {
                        if flash_alive.get() && flash_cell.get() == token {
                            visual_dir.set(None);
                        }
                    });
                    if !reduce_motion() {
                        let (nx, ny) = wheel_tap_nudge(dir);
                        release_tx.set(nx);
                        release_ty.set(ny);
                    }
                } else {
                    visual_dir.set(None);
                }
            } else {
                visual_dir.set(None);
            }
            release_home();
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            cancel_hold.set(cancel_hold.get().wrapping_add(1));
            cancel_flash.set(cancel_flash.get().wrapping_add(1));
            cancel_emit.set(None);
            cancel_past.set(false);
            engaged.set(false);
            active_dir.set(None);
            visual_dir.set(None);
            turbo.set(false);
            cancel_home();
        })
}

fn action_key(
    sink: KeySink,
    modifiers: Signal<Modifiers>,
    caption: &'static str,
    name: &'static str,
    key: ToolKey,
    monospace: bool,
) -> impl IntoElement {
    key_button(caption, name, monospace).on_press(move || send_tool_key(&sink, modifiers, key))
}

fn icon_action_key(
    sink: KeySink,
    modifiers: Signal<Modifiers>,
    glyph: Icon,
    name: &'static str,
    key: ToolKey,
) -> impl IntoElement {
    key_icon_button(glyph, name).on_press(move || send_tool_key(&sink, modifiers, key))
}

/// Mobile terminal accessory bar sitting above the software keyboard with keys mobile keyboards
/// omit: floating glass pill (pinned attach/paste menu, icon keys `⎋`/`⇥`/`⌃`/`⌥`/`⇧`/optional `⌘`,
/// navigation, shell symbols), Rex-style circular Direction Wheel, and floating keyboard dismiss button.
pub(super) fn bar(shells: Shells, modifiers: Signal<Modifiers>) -> impl IntoElement {
    bar_for(move |bytes| shells.send_to_focused(bytes), move || shells.focused_application_cursor(), modifiers)
}

/// Generic mobile terminal accessory bar reusable by any interactive terminal surface when
/// mounted standalone outside a shared [`TerminalKeys`] workspace.
pub(crate) fn bar_for(
    send: impl Fn(&str) + 'static,
    app_cursor: impl Fn() -> bool + 'static,
    modifiers: Signal<Modifiers>,
) -> impl IntoElement {
    let sink = KeySink { send: Rc::new(send), app_cursor: Rc::new(app_cursor) };
    let visible = computed(soft_keyboard_visible);
    dynamic(move || visible.get().then(|| visible_bar(sink.clone(), modifiers)))
}

fn visible_bar(sink: KeySink, modifiers: Signal<Modifiers>) -> View {
    visible_bar_with_target(sink, modifiers, None::<fn() -> SharedString>, None)
}

fn attach_menu_button(actions: TerminalKeyActions, menu_open: Signal<bool>) -> View {
    cleanup(move || {
        let _ = menu_open.try_set(false);
    });
    let can_upload = actions.can_upload.clone();
    let uploading = actions.uploading.clone();
    let paste = actions.paste.clone();
    let upload_photo = actions.upload_photo.clone();
    let upload_files = actions.upload_files.clone();
    let items = move || {
        let mut list = Vec::new();
        if (can_upload)() {
            list.push(
                MenuButtonItem::new("photo", tr("app.terminal_keys.photo_library"))
                    .icon("photo.on.rectangle")
                    .svg(Icon::Photo.bar_symbol()),
            );
            list.push(
                MenuButtonItem::new("files", tr("app.terminal_keys.choose_files"))
                    .icon("doc")
                    .svg(Icon::File.bar_symbol()),
            );
        }
        list.push(
            MenuButtonItem::new("paste", tr("app.terminal_keys.paste"))
                .icon("doc.on.clipboard")
                .svg(Icon::ClipboardPaste.bar_symbol()),
        );
        list
    };
    let on_select = move |id: &str| match id {
        "photo" => (upload_photo)(),
        "files" => (upload_files)(),
        "paste" => (paste)(),
        _ => {}
    };
    key_attach_menu_button(items, move || (uploading)(), on_select, move |shown| menu_open.set(shown))
}

fn visible_bar_with_target<F>(
    sink: KeySink,
    modifiers: Signal<Modifiers>,
    target: Option<F>,
    actions: Option<(TerminalKeyActions, Signal<bool>)>,
) -> View
where
    F: Fn() -> SharedString + Copy + 'static,
{
    let hide_keyboard =
        key_circle_button(|| Icon::ChevronDown, || tr("app.terminal_keys.hide_keyboard"), dismiss_keyboard);

    // Clear an armed `cmd` modifier automatically if the user disables the optional Cmd key pref.
    effect(move || {
        if !crate::prefs::terminal_cmd_key() && modifiers.get_untracked().cmd {
            modifiers.update(|m| m.cmd = false);
        }
    });

    let ctrl = key_icon_toggle_button(Icon::KeyControl, "Control", move || modifiers.get().ctrl)
        .on_press(move || modifiers.update(|m| m.ctrl = !m.ctrl));
    let alt = key_icon_toggle_button(Icon::KeyOption, "Alt", move || modifiers.get().alt)
        .on_press(move || modifiers.update(|m| m.alt = !m.alt));
    let shift = key_icon_toggle_button(Icon::KeyShift, "Shift", move || modifiers.get().shift)
        .on_press(move || modifiers.update(|m| m.shift = !m.shift));
    let cmd = when(crate::prefs::terminal_cmd_key, move || {
        key_icon_toggle_button(Icon::Command, "Command", move || modifiers.get().cmd)
            .test_id("terminal-key-cmd")
            .on_press(move || modifiers.update(|m| m.cmd = !m.cmd))
    });

    let keys = view()
        .flex_row()
        .items_center()
        .gap_0p5()
        // Core terminal keys immediately visible as crisp icons in the pill without scrolling.
        .child(icon_action_key(sink.clone(), modifiers, Icon::KeyEscape, "Escape", ToolKey::Escape))
        .child(icon_action_key(sink.clone(), modifiers, Icon::KeyTab, "Tab", ToolKey::Tab))
        .child(ctrl)
        .child(alt)
        .child(shift)
        .child(cmd)
        // Navigation keys reachable with a short swipe inside the pill.
        .child(key_bar_divider())
        .child(action_key(sink.clone(), modifiers, "Home", "Home", ToolKey::Home, false))
        .child(action_key(sink.clone(), modifiers, "End", "End", ToolKey::End, false))
        .child(action_key(sink.clone(), modifiers, "PgUp", "Page Up", ToolKey::PageUp, false))
        .child(action_key(sink.clone(), modifiers, "PgDn", "Page Down", ToolKey::PageDown, false))
        // High-frequency shell punctuation buried behind symbol pages on mobile keyboards.
        .child(key_bar_divider())
        .child(action_key(sink.clone(), modifiers, "/", "app.terminal_keys.slash", ToolKey::Char('/'), true))
        .child(action_key(sink.clone(), modifiers, "-", "app.terminal_keys.hyphen", ToolKey::Char('-'), true))
        .child(action_key(sink.clone(), modifiers, "|", "app.terminal_keys.pipe", ToolKey::Char('|'), true))
        .child(action_key(sink.clone(), modifiers, "~", "app.terminal_keys.tilde", ToolKey::Char('~'), true));

    let wheel = direction_wheel(sink, modifiers);
    let leading = actions.map(|(actions, menu_open)| attach_menu_button(actions, menu_open));

    key_bar_frame_with_leading(target, leading, keys, wheel, hide_keyboard)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers { ctrl: false, shift: false, alt: false, cmd: false };
    const CTRL: Modifiers = Modifiers { ctrl: true, shift: false, alt: false, cmd: false };
    const SHIFT: Modifiers = Modifiers { ctrl: false, shift: true, alt: false, cmd: false };
    const ALT: Modifiers = Modifiers { ctrl: false, shift: false, alt: true, cmd: false };
    const CMD: Modifiers = Modifiers { ctrl: false, shift: false, alt: false, cmd: true };
    const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, shift: true, alt: false, cmd: false };
    const CTRL_ALT: Modifiers = Modifiers { ctrl: true, shift: false, alt: true, cmd: false };

    #[test]
    fn encodes_basic_and_application_cursor_keys() {
        assert_eq!(encode_key(ToolKey::Escape, NONE, false), "\x1b");
        assert_eq!(encode_key(ToolKey::Tab, NONE, false), "\t");
        assert_eq!(encode_key(ToolKey::Tab, SHIFT, false), "\x1b[Z");
        assert_eq!(encode_key(ToolKey::Tab, ALT, false), "\x1b\t");

        assert_eq!(encode_key(ToolKey::Up, NONE, false), "\x1b[A");
        assert_eq!(encode_key(ToolKey::Down, NONE, false), "\x1b[B");
        assert_eq!(encode_key(ToolKey::Right, NONE, false), "\x1b[C");
        assert_eq!(encode_key(ToolKey::Left, NONE, false), "\x1b[D");
        assert_eq!(encode_key(ToolKey::Home, NONE, false), "\x1b[H");
        assert_eq!(encode_key(ToolKey::End, NONE, false), "\x1b[F");

        assert_eq!(encode_key(ToolKey::Up, NONE, true), "\x1bOA");
        assert_eq!(encode_key(ToolKey::Down, NONE, true), "\x1bOB");
        assert_eq!(encode_key(ToolKey::Right, NONE, true), "\x1bOC");
        assert_eq!(encode_key(ToolKey::Left, NONE, true), "\x1bOD");
        assert_eq!(encode_key(ToolKey::Home, NONE, true), "\x1bOH");
        assert_eq!(encode_key(ToolKey::End, NONE, true), "\x1bOF");

        assert_eq!(encode_key(ToolKey::PageUp, NONE, false), "\x1b[5~");
        assert_eq!(encode_key(ToolKey::PageDown, NONE, false), "\x1b[6~");
    }

    #[test]
    fn encodes_modified_arrows_and_navigation_keys() {
        assert_eq!(encode_key(ToolKey::Up, SHIFT, true), "\x1b[1;2A");
        assert_eq!(encode_key(ToolKey::Left, CTRL, false), "\x1b[1;5D");
        assert_eq!(encode_key(ToolKey::Right, CTRL_SHIFT, true), "\x1b[1;6C");
        assert_eq!(encode_key(ToolKey::Left, ALT, false), "\x1bb");
        assert_eq!(encode_key(ToolKey::Right, ALT, false), "\x1bf");
        assert_eq!(encode_key(ToolKey::Up, ALT, false), "\x1b[1;3A");
        assert_eq!(encode_key(ToolKey::PageUp, CTRL, false), "\x1b[5;5~");
        assert_eq!(encode_key(ToolKey::Char('/'), CTRL, false), "\x1f");
        assert_eq!(encode_key(ToolKey::Char('-'), NONE, false), "-");
    }

    #[test]
    fn applies_sticky_modifiers_to_software_keyboard_input() {
        assert_eq!(apply_modifiers("c", CTRL), "\x03");
        assert_eq!(apply_modifiers("C", CTRL), "\x03");
        assert_eq!(apply_modifiers("d", CTRL), "\x04");
        assert_eq!(apply_modifiers("z", CTRL), "\x1a");
        assert_eq!(apply_modifiers(" ", CTRL), "\x00");
        assert_eq!(apply_modifiers("[", CTRL), "\x1b");
        assert_eq!(apply_modifiers("\\", CTRL), "\x1c");
        assert_eq!(apply_modifiers("]", CTRL), "\x1d");
        assert_eq!(apply_modifiers("c", CTRL_ALT), "\x1b\x03");

        assert_eq!(apply_modifiers("a", SHIFT), "A");
        assert_eq!(apply_modifiers("\r", SHIFT), "\x1b\r");
        assert_eq!(apply_modifiers("\r", ALT), "\x1b\r");
        assert_eq!(apply_modifiers("\t", SHIFT), "\x1b[Z");
        assert_eq!(apply_modifiers("\x7f", ALT), "\x1b\x7f");
        assert_eq!(apply_modifiers("\x7f", CTRL), "\x08");
        assert_eq!(apply_modifiers("\x7f", CTRL_ALT), "\x1b\x08");
        assert_eq!(apply_modifiers("\x1b[3~", ALT), "\x1bd");
        assert_eq!(apply_modifiers("\x1b[3~", CTRL), "\x1b[3;5~");
        assert_eq!(apply_modifiers("\x1b[2~", SHIFT), "\x1b[2;2~");
        assert_eq!(apply_modifiers("b", ALT), "\x1bb");
        assert_eq!(apply_modifiers("b", Modifiers { ctrl: false, shift: true, alt: true, cmd: false }), "\x1bB");

        // Command modifier: Apple line editing, Cmd+K clear, Cmd+V paste chord, and CSI u fallback.
        assert_eq!(encode_key(ToolKey::Left, CMD, false), "\x01");
        assert_eq!(encode_key(ToolKey::Right, CMD, false), "\x05");
        assert_eq!(apply_modifiers("\x7f", CMD), "\x15");
        assert_eq!(apply_modifiers("\x1b[3~", CMD), "\x0b");
        assert_eq!(apply_modifiers("k", CMD), "\x0c");
        assert_eq!(apply_modifiers("p", CMD), "\x1b[112;9u");
        assert!(is_paste_chord("v", CMD));
        assert!(is_paste_chord("V", CMD));
        assert!(!is_paste_chord("v", CTRL));

        // Multi-character pastes pass through unchanged.
        assert_eq!(apply_modifiers("git status", CTRL), "git status");
        // Hardware arrow combined with a touch modifier re-encodes with xterm modifiers.
        assert_eq!(apply_modifiers("\x1b[A", SHIFT), "\x1b[1;2A");
    }

    #[test]
    fn direction_wheel_respects_deadzone_clamps_travel_and_scales_repeat_speed() {
        // Inside engage deadzone: no direction emitted, thumb tracks 1:1.
        let rest = wheel_sample(6.0, -4.0);
        assert_eq!(rest.direction, None);
        assert_eq!((rest.thumb_x, rest.thumb_y), (6.0, -4.0));
        assert_eq!(rest.pull, 0.0);

        // Gentle left pull: Left direction at calm precision repeat cadence.
        let gentle = wheel_sample(-14.0, 2.0);
        assert_eq!(gentle.direction, Some(WheelDirection::Left));
        assert!(gentle.repeat_ms >= 250);

        // Normal wheel-edge pull stays deliberate rather than jumping straight to max speed.
        let mid = wheel_sample(-32.0, 0.0);
        assert_eq!(mid.direction, Some(WheelDirection::Left));
        assert!(mid.repeat_ms < gentle.repeat_ms && mid.repeat_ms > 200);

        // Full right pull: clamped to circular radius and reaches calm max cruising cadence.
        let hard = wheel_sample(70.0, 0.0);
        assert_eq!(hard.direction, Some(WheelDirection::Right));
        assert!((hard.thumb_x - WHEEL_MAX_TRAVEL).abs() < 0.01);
        assert_eq!(hard.repeat_ms, WHEEL_FAST_REPEAT_MS);
        assert_eq!(hard.pull, 1.0);

        // Vertical axis dominance picks Up/Down cleanly.
        assert_eq!(wheel_sample(4.0, -18.0).direction, Some(WheelDirection::Up));
        assert_eq!(wheel_sample(-3.0, 20.0).direction, Some(WheelDirection::Down));
    }

    #[test]
    fn direction_wheel_hysteresis_prevents_deadzone_and_diagonal_jitter() {
        // Once engaged Left, pulling back inside engage deadzone (7.5pt > 6.0pt release) stays Left.
        let held = wheel_sample_with_prev(-7.5, 0.0, Some(WheelDirection::Left));
        assert_eq!(held.direction, Some(WheelDirection::Left));
        assert_eq!(held.repeat_ms, WHEEL_SLOW_REPEAT_MS);

        // Pulling inside release deadzone (< 6.0pt) drops back to neutral.
        assert_eq!(wheel_sample_with_prev(-5.0, 0.0, Some(WheelDirection::Left)).direction, None);

        // Diagonal drift past 45 degrees stays locked to Left until vertical decisively dominates (> 1.55x).
        assert_eq!(
            wheel_sample_with_prev(-10.0, -15.0, Some(WheelDirection::Left)).direction,
            Some(WheelDirection::Left)
        );
        // Decisive vertical movement (> 1.55x horizontal) switches cleanly to Up.
        assert_eq!(
            wheel_sample_with_prev(-10.0, -17.0, Some(WheelDirection::Left)).direction,
            Some(WheelDirection::Up)
        );
        // Opposite reversal along the active horizontal axis switches immediately.
        assert_eq!(
            wheel_sample_with_prev(12.0, 0.0, Some(WheelDirection::Left)).direction,
            Some(WheelDirection::Right)
        );
    }

    #[test]
    fn direction_wheel_haptics_initial_delays_reengage_cooldown_and_tap_nudge() {
        assert_eq!(wheel_step_haptic(WheelStepKind::Engage), Haptic::Impact(HapticImpact::Light));
        assert_eq!(wheel_step_haptic(WheelStepKind::Repeat), Haptic::Selection);

        // Initial delay from neutral stays comfortable enough to avoid accidental double-fires on flicks.
        assert_eq!(wheel_initial_delay_ms(None, 0.0), WHEEL_INITIAL_REPEAT_MS);
        assert_eq!(wheel_initial_delay_ms(None, 1.0), WHEEL_INITIAL_REPEAT_MIN_MS);
        assert!(wheel_initial_delay_ms(Some(WheelDirection::Left), 0.5) < wheel_initial_delay_ms(None, 0.5));

        // Deadzone bounce into the same direction inside the cooldown suppresses duplicate immediate fire,
        // while a deliberate direction change or post-cooldown re-entry fires immediately.
        let t0 = Instant::now();
        assert!(wheel_should_emit_immediately(None, WheelDirection::Left, t0));
        assert!(!wheel_should_emit_immediately(
            Some((WheelDirection::Left, t0)),
            WheelDirection::Left,
            t0 + Duration::from_millis(WHEEL_REENGAGE_COOLDOWN_MS - 20),
        ));
        assert!(wheel_should_emit_immediately(
            Some((WheelDirection::Left, t0)),
            WheelDirection::Right,
            t0 + Duration::from_millis(20),
        ));
        assert!(wheel_should_emit_immediately(
            Some((WheelDirection::Left, t0)),
            WheelDirection::Left,
            t0 + Duration::from_millis(WHEEL_REENGAGE_COOLDOWN_MS),
        ));

        assert_eq!(wheel_tap_nudge(WheelDirection::Up), (0.0, -WHEEL_TAP_NUDGE));
        assert_eq!(wheel_tap_nudge(WheelDirection::Down), (0.0, WHEEL_TAP_NUDGE));
        assert_eq!(wheel_tap_nudge(WheelDirection::Left), (-WHEEL_TAP_NUDGE, 0.0));
        assert_eq!(wheel_tap_nudge(WheelDirection::Right), (WHEEL_TAP_NUDGE, 0.0));
    }

    #[test]
    fn direction_wheel_quadrant_tap_handles_center_and_edges() {
        assert_eq!(wheel_tap_direction(22.0, 22.0, 44.0), None);
        assert_eq!(wheel_tap_direction(6.0, 22.0, 44.0), Some(WheelDirection::Left));
        assert_eq!(wheel_tap_direction(38.0, 22.0, 44.0), Some(WheelDirection::Right));
        assert_eq!(wheel_tap_direction(22.0, 6.0, 44.0), Some(WheelDirection::Up));
        assert_eq!(wheel_tap_direction(22.0, 38.0, 44.0), Some(WheelDirection::Down));
    }

    #[test]
    fn direction_wheel_headless_layout_indicator_and_drag_emits_arrows() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{Arc, Mutex, OnceLock};

        use nsh_core::{geometry::Points, platform::Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{DragOptions, Headless};

        static SENT: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
        let sent = SENT.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        sent.lock().unwrap().clear();

        #[component]
        fn WheelBench() -> impl IntoElement {
            let log = SENT.get().unwrap().clone();
            let mods = signal(Modifiers::default());
            view().flex_1().justify_end().child(bar_for(
                move |bytes| log.lock().unwrap().push(bytes.to_owned()),
                || false,
                mods,
            ))
        }

        let mut config = EngineConfig::new(Root::of::<WheelBench>());
        config.environment.os = Os::Ios;
        config.environment.keyboard_height = Points(301.0);
        config.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:terminal-direction-wheel")?;

        let wheel =
            app.screen().layout("id:terminal-direction-wheel")?.ok_or("missing terminal-direction-wheel")?.bounds;
        assert!((wheel.size.width.0 - 44.0).abs() < 0.5, "wheel width should remain 44pt: {wheel:?}");
        assert!((wheel.size.height.0 - 44.0).abs() < 0.5, "wheel height should remain 44pt: {wheel:?}");

        let indicator = app
            .screen()
            .layout("id:terminal-direction-wheel-indicator")?
            .ok_or("missing above-thumb indicator")?
            .bounds;
        assert!(
            indicator.origin.y.0 + indicator.size.height.0 < wheel.origin.y.0,
            "floating directional indicator should sit cleanly above the wheel: indicator={indicator:?} wheel={wheel:?}"
        );

        app.drag(
            "id:terminal-direction-wheel",
            nsh_engine::Point::new(Points(0.0), Points(-24.0)),
            DragOptions::default(),
        )?;
        app.drag(
            "id:terminal-direction-wheel",
            nsh_engine::Point::new(Points(-24.0), Points(0.0)),
            DragOptions::default(),
        )?;
        app.drag(
            "id:terminal-direction-wheel",
            nsh_engine::Point::new(Points(24.0), Points(0.0)),
            DragOptions::default(),
        )?;
        app.drag(
            "id:terminal-direction-wheel",
            nsh_engine::Point::new(Points(0.0), Points(24.0)),
            DragOptions::default(),
        )?;

        let emitted = sent.lock().unwrap().clone();
        assert!(emitted.contains(&"\x1b[A".to_owned()), "expected Up arrow in {emitted:?}");
        assert!(emitted.contains(&"\x1b[D".to_owned()), "expected Left arrow in {emitted:?}");
        assert!(emitted.contains(&"\x1b[C".to_owned()), "expected Right arrow in {emitted:?}");
        assert!(emitted.contains(&"\x1b[B".to_owned()), "expected Down arrow in {emitted:?}");
        Ok(())
    }

    #[test]
    fn shared_ipad_key_bar_follows_focus_and_ignores_hardware_keyboard_assistant_strip()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{Arc, Mutex, OnceLock};

        use nsh_core::{geometry::Points, platform::Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::{
            PageBar, Top, frame, leave_room_underneath, provide_keyboard_accessory, stack, stacked, steps_aside,
        };

        static LEFT_SENT: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
        static RIGHT_SENT: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
        let left_sent = LEFT_SENT.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        let right_sent = RIGHT_SENT.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        left_sent.lock().unwrap().clear();
        right_sent.lock().unwrap().clear();

        #[component]
        fn SharedIpadKeyBarBench() -> impl IntoElement {
            leave_room_underneath();
            let hub = TerminalKeys::provide();
            provide_keyboard_accessory(move || hub.shared_bar());

            let left_log = LEFT_SENT.get().unwrap().clone();
            let right_log = RIGHT_SENT.get().unwrap().clone();

            let left_ref = element_ref();
            hub.bind(
                left_ref,
                TerminalKeyTarget::new(
                    || "Icebow \u{00b7} shell".into(),
                    move |bytes| left_log.lock().unwrap().push(bytes.to_owned()),
                    || false,
                    || true,
                    || {},
                ),
            );
            let right_ref = element_ref();
            hub.bind(
                right_ref,
                TerminalKeyTarget::new(
                    || "ROCKYPC \u{00b7} Icebow".into(),
                    move |bytes| right_log.lock().unwrap().push(bytes.to_owned()),
                    || false,
                    || true,
                    || {},
                ),
            );

            let left_pane = view()
                .element_ref(&left_ref)
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(nsh_base::terminal().test_id("left-term").flex_1().min_h(px(0.0)));
            let right_stage = view()
                .element_ref(&right_ref)
                .w(px(420.0))
                .flex_shrink_0()
                .min_h(px(0.0))
                .child(nsh_base::terminal().test_id("right-term").flex_1().min_h(px(0.0)));
            let sidebar = view().flex_1().child(nsh_base::input().test_id("sidebar-search").placeholder("Search"));

            let side = stacked("side", Some(PageBar::new(|| "Sessions".into())), || {}, sidebar);
            let pane = stacked("pane", Some(PageBar::new(|| "Icebow \u{00b7} shell".into())), || {}, left_pane);
            let foot = steps_aside(|| true, view().h(px(56.0)));
            frame(
                Top::<View>::System,
                stack(side, None::<View>),
                stack(pane, None::<View>),
                || true,
                right_stage,
                || false,
                None::<View>,
                foot,
                None::<View>,
            )
        }

        let mut config = EngineConfig::new(Root::of::<SharedIpadKeyBarBench>());
        config.environment.os = Os::Ios;
        config.environment.keyboard_height = Points(55.0);
        config.viewport = nsh_core::Size::new(Points(1376.0), Points(1032.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:left-term")?;
        app.wait_for("id:right-term")?;

        // Hardware keyboard input-assistant strip (~55pt < 120pt): key bar stays hidden even after focusing.
        app.press("id:left-term")?;
        assert!(
            app.screen().layout("id:terminal-key-bar")?.is_none(),
            "key bar must stay hidden when only the iPadOS hardware-keyboard strip is up"
        );

        // Full software keyboard (327pt): single shared key bar appears for the focused left terminal.
        app.set_environment("Show software keyboard", |env| env.keyboard_height = Points(327.0))?;
        app.wait_for("id:terminal-key-bar")?;
        let bar = app.screen().layout("id:terminal-key-bar")?.ok_or("missing shared key bar")?.bounds;
        assert!(
            bar.origin.y.0 + bar.size.height.0 <= 1032.0 - 327.0 + 0.5,
            "shared key bar must sit above software keyboard: {bar:?}"
        );
        let screen = app.screen();
        let target_texts = screen.texts();
        assert!(
            target_texts.iter().any(|t| t.contains("Icebow \u{00b7} shell")),
            "shared key bar should identify focused left terminal: {target_texts:?}"
        );

        app.press("Escape")?;
        assert_eq!(*left_sent.lock().unwrap(), vec!["\x1b"]);
        assert!(right_sent.lock().unwrap().is_empty());

        // Arm Ctrl, then switch focus to the right terminal: Ctrl clears and Tab goes to right terminal only.
        app.press("Control")?;
        app.press("id:right-term")?;
        let screen = app.screen();
        let target_texts = screen.texts();
        assert!(
            target_texts.iter().any(|t| t.contains("ROCKYPC \u{00b7} Icebow")),
            "shared key bar should switch target label to focused right terminal: {target_texts:?}"
        );
        app.press("Tab")?;
        assert_eq!(*left_sent.lock().unwrap(), vec!["\x1b"]);
        assert_eq!(*right_sent.lock().unwrap(), vec!["\t"]);

        // Focusing a non-terminal input (sidebar search) hides the shared key bar even with keyboard up.
        app.type_text("id:sidebar-search", "icebow")?;
        app.wait_for_gone("id:terminal-key-bar", std::time::Duration::from_secs(1))?;
        Ok(())
    }

    #[test]
    fn a_browsers_key_bar_outlasts_the_keyboard_its_own_menu_puts_away() -> Result<(), Box<dyn std::error::Error>> {
        use nsh_core::{
            geometry::Points,
            platform::{Idiom, Os},
        };
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn BrowserKeyBarBench() -> impl IntoElement {
            let hub = TerminalKeys::provide();
            let (pasted, refocused) = (signal(0), signal(0));
            let pane = element_ref();
            let nothing: Rc<dyn Fn()> = Rc::new(|| {});
            hub.bind(
                pane,
                TerminalKeyTarget::new(
                    || "shell".into(),
                    |_| {},
                    || false,
                    || true,
                    move || refocused.update(|n| *n += 1),
                )
                .with_actions(TerminalKeyActions {
                    paste: Rc::new(move || pasted.update(|n| *n += 1)),
                    upload_photo: nothing.clone(),
                    upload_files: nothing,
                    can_upload: Rc::new(|| true),
                    uploading: Rc::new(|| false),
                }),
            );
            view()
                .flex_1()
                .child(text(move || format!("pasted {}, focused {}", pasted.get(), refocused.get() > 0)))
                .child(view().element_ref(&pane).flex_1().child(nsh_base::terminal().test_id("term").flex_1()))
                .child(nsh_base::input().test_id("other"))
                .child(hub.shared_bar())
        }

        let mut config = EngineConfig::new(Root::of::<BrowserKeyBarBench>());
        config.environment.os = Os::Web;
        config.environment.idiom = Idiom::Phone;
        config.environment.keyboard_height = Points(301.0);
        config.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:term")?;
        app.press("id:term")?;
        app.wait_for("id:terminal-key-bar")?;

        app.press("label:Attach or paste")?;
        app.wait_for("Photo Library")?;
        app.set_environment("Hide the keyboard", |env| env.keyboard_height = Points(0.0))?;
        app.wait_for("Photo Library")?;
        app.press("Paste")?;
        app.wait_for("pasted 1, focused true")?;
        // The menu is gone and so is the keyboard: nothing keeps the bar any longer.
        app.wait_for_gone("id:terminal-key-bar", std::time::Duration::from_secs(5))?;
        Ok(())
    }

    #[test]
    fn optional_cmd_key_and_attach_menu_render_in_mobile_toolbar() -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{Arc, Mutex, OnceLock};

        use nsh_core::{geometry::Points, platform::Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{DragOptions, Headless};

        static SENT_CMD: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
        let sent = SENT_CMD.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        sent.lock().unwrap().clear();

        #[component]
        fn CmdAndAttachBench() -> impl IntoElement {
            let log = SENT_CMD.get().unwrap().clone();
            let mods = signal(Modifiers::default());
            let show_cmd = signal(false);
            let sink = KeySink {
                send: Rc::new(move |bytes| log.lock().unwrap().push(bytes.to_owned())),
                app_cursor: Rc::new(|| false),
            };
            let actions = TerminalKeyActions {
                paste: Rc::new(|| {}),
                upload_photo: Rc::new(|| {}),
                upload_files: Rc::new(|| {}),
                can_upload: Rc::new(|| true),
                uploading: Rc::new(|| false),
            };
            view()
                .flex_1()
                .justify_end()
                .child(
                    nsh_base::button()
                        .test_id("toggle-cmd-pref")
                        .on_press(move || {
                            let next = !show_cmd.get_untracked();
                            show_cmd.set(next);
                            crate::prefs::set_terminal_cmd_key_for_test(next);
                        })
                        .child(text("Toggle Cmd")),
                )
                .child(visible_bar_with_target(
                    sink,
                    mods,
                    None::<fn() -> SharedString>,
                    Some((actions, signal(false))),
                ))
        }

        let mut config = EngineConfig::new(Root::of::<CmdAndAttachBench>());
        config.environment.os = Os::Ios;
        config.environment.keyboard_height = Points(301.0);
        config.viewport = nsh_core::Size::new(Points(390.0), Points(844.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:terminal-key-bar-attach")?;

        // Cmd key is hidden by default until enabled in preferences.
        assert!(app.screen().layout("id:terminal-key-cmd")?.is_none(), "Cmd key should be off by default");

        // Enable optional Cmd key -> icon toggle appears, arms, and sends Ctrl-A on Cmd+Left.
        app.press("id:toggle-cmd-pref")?;
        app.wait_for("id:terminal-key-cmd")?;
        app.press("Command")?;
        app.drag(
            "id:terminal-direction-wheel",
            nsh_engine::Point::new(Points(-24.0), Points(0.0)),
            DragOptions::default(),
        )?;
        assert!(
            sent.lock().unwrap().contains(&"\x01".to_owned()),
            "Cmd+Left should emit line-start Ctrl-A: {:?}",
            sent.lock().unwrap()
        );

        // Disable optional Cmd key again -> cleanly disappears.
        app.press("id:toggle-cmd-pref")?;
        app.wait_for_gone("id:terminal-key-cmd", std::time::Duration::from_secs(1))?;
        Ok(())
    }
}
