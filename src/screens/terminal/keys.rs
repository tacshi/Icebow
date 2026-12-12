use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_core::prelude::*;

use crate::{
    terminal::Shells,
    ui::{Icon, key_bar_divider, key_bar_frame, key_button, key_circle_button, key_direction_wheel, key_toggle_button},
};

const WHEEL_DEADZONE: f32 = 7.0;
const WHEEL_MAX_TRAVEL: f32 = 12.0;
const WHEEL_FULL_PULL: f32 = 24.0;
const WHEEL_TAP_INNER: f32 = 5.0;
const WHEEL_INITIAL_REPEAT_MS: u64 = 210;
const WHEEL_SLOW_REPEAT_MS: u64 = 155;
const WHEEL_FAST_REPEAT_MS: u64 = 55;

/// Sticky one-shot modifiers armed from the mobile terminal key bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Modifiers {
    pub(crate) fn is_empty(self) -> bool {
        !self.ctrl && !self.shift && !self.alt
    }

    /// xterm modifier parameter (`1 + shift(1) + alt(2) + ctrl(4)`), or `None` when unmodified.
    fn xterm_param(self) -> Option<u8> {
        let mask = u8::from(self.shift) | (u8::from(self.alt) << 1) | (u8::from(self.ctrl) << 2);
        (mask != 0).then_some(mask + 1)
    }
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

/// Cardinal directions produced by dragging or tapping the circular direction wheel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WheelDir {
    Up,
    Down,
    Left,
    Right,
}

impl WheelDir {
    fn tool_key(self) -> ToolKey {
        match self {
            Self::Up => ToolKey::Up,
            Self::Down => ToolKey::Down,
            Self::Left => ToolKey::Left,
            Self::Right => ToolKey::Right,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Up => Icon::ArrowUp,
            Self::Down => Icon::ArrowDown,
            Self::Left => Icon::ArrowLeft,
            Self::Right => Icon::ArrowRight,
        }
    }
}

/// Result of sampling a touch drag `(dx, dy)` relative to the direction wheel's touch-down point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct WheelSample {
    pub thumb_x: f32,
    pub thumb_y: f32,
    pub direction: Option<WheelDir>,
    pub repeat_ms: u64,
}

/// Computes circularly clamped puck translation, active cardinal direction, and deflection-scaled
/// repeat cadence from a drag delta `(dx, dy)` in points.
pub(super) fn wheel_sample(dx: f32, dy: f32) -> WheelSample {
    let dist = dx.hypot(dy);
    let (thumb_x, thumb_y) = if dist > WHEEL_MAX_TRAVEL {
        let scale = WHEEL_MAX_TRAVEL / dist;
        (dx * scale, dy * scale)
    } else {
        (dx, dy)
    };
    if dist < WHEEL_DEADZONE {
        return WheelSample { thumb_x, thumb_y, direction: None, repeat_ms: WHEEL_SLOW_REPEAT_MS };
    }
    let direction = if dx.abs() >= dy.abs() {
        if dx < 0.0 { WheelDir::Left } else { WheelDir::Right }
    } else if dy < 0.0 {
        WheelDir::Up
    } else {
        WheelDir::Down
    };
    let pull = ((dist - WHEEL_DEADZONE) / (WHEEL_FULL_PULL - WHEEL_DEADZONE)).clamp(0.0, 1.0);
    let span = (WHEEL_SLOW_REPEAT_MS - WHEEL_FAST_REPEAT_MS) as f32;
    let repeat_ms = WHEEL_SLOW_REPEAT_MS - (span * pull).round() as u64;
    WheelSample { thumb_x, thumb_y, direction: Some(direction), repeat_ms }
}

/// Resolves a quick tap inside the direction wheel (without dragging past the deadzone) into a
/// single cardinal arrow step when tapped outside the center hub.
pub(super) fn wheel_tap_direction(loc_x: f32, loc_y: f32, side: f32) -> Option<WheelDir> {
    let center = side * 0.5;
    let dx = loc_x - center;
    let dy = loc_y - center;
    if dx.hypot(dy) < WHEEL_TAP_INNER {
        return None;
    }
    Some(if dx.abs() >= dy.abs() {
        if dx < 0.0 { WheelDir::Left } else { WheelDir::Right }
    } else if dy < 0.0 {
        WheelDir::Up
    } else {
        WheelDir::Down
    })
}

fn encode_cursor(code: char, mods: Modifiers, application_cursor: bool) -> String {
    // Alt+Left / Alt+Right send readline's backward-word / forward-word sequences, matching
    // `nsh_base::Terminal`'s hardware key bindings.
    if mods.alt && !mods.ctrl && !mods.shift {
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

    // Re-encode bare arrow/home/end escape sequences if a touch modifier was armed alongside a
    // hardware keyboard press (e.g. on iPad).
    if let Some(code) = data
        .strip_prefix("\x1b[")
        .or_else(|| data.strip_prefix("\x1bO"))
        .filter(|rest| rest.len() == 1)
        .and_then(|rest| rest.chars().next())
        .filter(|c| matches!(c, 'A' | 'B' | 'C' | 'D' | 'H' | 'F'))
    {
        return encode_cursor(code, mods, false);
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
            if (mods.shift || mods.alt) && !mods.ctrl {
                "\x1b\r".to_owned()
            } else {
                "\r".to_owned()
            }
        }
        '\x7f' => {
            if mods.alt && !mods.ctrl {
                "\x1b\x7f".to_owned()
            } else if mods.ctrl {
                "\x08".to_owned()
            } else {
                "\x7f".to_owned()
            }
        }
        '\t' => encode_key(ToolKey::Tab, mods, false),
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
    refocus: Rc<dyn Fn()>,
}

fn send_tool_key(sink: &KeySink, modifiers: Signal<Modifiers>, key: ToolKey) {
    let mods = modifiers.get_untracked();
    if !mods.is_empty() {
        modifiers.set(Modifiers::default());
    }
    let encoded = encode_key(key, mods, (sink.app_cursor)());
    (sink.send)(&encoded);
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
/// circular thumbstick, fires cursor arrows immediately on drag or quadrant tap, accelerates
/// repeat cadence with pull distance, and springs cleanly back to center on release.
fn direction_wheel(sink: KeySink, modifiers: Signal<Modifiers>) -> View {
    let thumb_x = animated_value(0.0);
    let thumb_y = animated_value(0.0);
    let active_dir = signal(Option::<WheelDir>::None);
    let engaged = signal(false);

    let alive = Rc::new(Cell::new(true));
    let hold_token = Rc::new(Cell::new(0_u64));
    let repeat_ms = Rc::new(Cell::new(WHEEL_SLOW_REPEAT_MS));
    let moved_past_deadzone = Rc::new(Cell::new(false));
    let grant_loc = Rc::new(Cell::new(Point { x: Points(0.0), y: Points(0.0) }));
    let wheel_side = Rc::new(Cell::new(44.0_f32));

    let cleanup_alive = alive.clone();
    let cleanup_hold = hold_token.clone();
    cleanup(move || {
        cleanup_alive.set(false);
        cleanup_hold.set(cleanup_hold.get().wrapping_add(1));
    });

    let spring_home = move || {
        if reduce_motion() {
            thumb_x.set(0.0);
            thumb_y.set(0.0);
        } else {
            let _ = thumb_x.spring(0.0, Spring::default());
            let _ = thumb_y.spring(0.0, Spring::default());
        }
    };

    let grant_moved = moved_past_deadzone.clone();
    let grant_point = grant_loc.clone();
    let grant_hold = hold_token.clone();

    let move_tx = thumb_x;
    let move_ty = thumb_y;
    let move_alive = alive.clone();
    let move_hold = hold_token.clone();
    let move_ms = repeat_ms.clone();
    let move_past = moved_past_deadzone.clone();
    let move_sink = sink.clone();

    let release_hold = hold_token.clone();
    let release_past = moved_past_deadzone.clone();
    let release_point = grant_loc.clone();
    let release_side = wheel_side.clone();
    let release_home = spring_home;
    let release_sink = sink;

    let cancel_hold = hold_token.clone();
    let cancel_home = spring_home;

    let layout_side = wheel_side;

    key_direction_wheel(
        move || active_dir.get().map(WheelDir::icon),
        move || engaged.get() || active_dir.with(Option::is_some),
        &thumb_x,
        &thumb_y,
    )
    .on_layout(move |bounds: &Bounds<Points>| {
        if bounds.size.width.0 > 0.0 {
            layout_side.set(bounds.size.width.0);
        }
    })
    .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
    .keep_touches(true)
    .on_responder_grant(move |event: &ResponderEvent| {
        grant_hold.set(grant_hold.get().wrapping_add(1));
        grant_moved.set(false);
        grant_point.set(event.location);
        engaged.set(true);
    })
    .on_responder_move(move |event: &ResponderEvent| {
        let sample = wheel_sample(event.gesture.delta.x.0, event.gesture.delta.y.0);
        move_tx.set(sample.thumb_x);
        move_ty.set(sample.thumb_y);
        move_ms.set(sample.repeat_ms);

        let prev = active_dir.get_untracked();
        if sample.direction != prev {
            active_dir.set(sample.direction);
            let next_token = move_hold.get().wrapping_add(1);
            move_hold.set(next_token);
            if let Some(dir) = sample.direction {
                move_past.set(true);
                let fire_sink = move_sink.clone();
                let fire: Rc<dyn Fn()> = Rc::new(move || send_tool_key(&fire_sink, modifiers, dir.tool_key()));
                fire();
                let initial = Duration::from_millis(WHEEL_INITIAL_REPEAT_MS.min(sample.repeat_ms.saturating_mul(2)));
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
        engaged.set(false);
        active_dir.set(None);
        if !release_past.replace(false) {
            let loc = release_point.get();
            if let Some(dir) = wheel_tap_direction(loc.x.0, loc.y.0, release_side.get()) {
                send_tool_key(&release_sink, modifiers, dir.tool_key());
            }
        }
        release_home();
    })
    .on_responder_terminate(move |_: &ResponderEvent| {
        cancel_hold.set(cancel_hold.get().wrapping_add(1));
        engaged.set(false);
        active_dir.set(None);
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

/// Mobile terminal accessory bar sitting above the software keyboard with keys mobile keyboards
/// omit: floating glass pill (`Esc`, `Tab`, sticky `Ctrl`/`Alt`/`Shift`, navigation, shell
/// symbols), Rex-style circular Direction Wheel, and floating keyboard hide/show toggle.
pub(super) fn bar(shells: Shells, modifiers: Signal<Modifiers>) -> impl IntoElement {
    bar_for(
        move |bytes| shells.send_to_focused(bytes),
        move || shells.focused_application_cursor(),
        move || shells.refocus(),
        modifiers,
    )
}

/// Generic mobile terminal accessory bar reusable by any interactive terminal surface.
pub(crate) fn bar_for(
    send: impl Fn(&str) + 'static,
    app_cursor: impl Fn() -> bool + 'static,
    refocus: impl Fn() + 'static,
    modifiers: Signal<Modifiers>,
) -> impl IntoElement {
    let sink = KeySink { send: Rc::new(send), app_cursor: Rc::new(app_cursor), refocus: Rc::new(refocus) };
    let keyboard_up = move || keyboard_height().0 > 0.0;
    let refocus_kb = sink.refocus.clone();
    let toggle_keyboard = key_circle_button(
        move || if keyboard_up() { Icon::ChevronDown } else { Icon::Keyboard },
        move || if keyboard_up() { "Hide keyboard".into() } else { "Show keyboard".into() },
        move || {
            if untracked(keyboard_up) {
                dismiss_keyboard();
            } else {
                refocus_kb();
            }
        },
    );

    let ctrl = key_toggle_button("Ctrl", "Control", move || modifiers.get().ctrl)
        .on_press(move || modifiers.update(|m| m.ctrl = !m.ctrl));
    let alt = key_toggle_button("Alt", "Alt", move || modifiers.get().alt)
        .on_press(move || modifiers.update(|m| m.alt = !m.alt));
    let shift = key_toggle_button("Shift", "Shift", move || modifiers.get().shift)
        .on_press(move || modifiers.update(|m| m.shift = !m.shift));

    let keys = view()
        .flex_row()
        .items_center()
        .gap_0p5()
        // Core terminal keys immediately visible in the pill without scrolling.
        .child(action_key(sink.clone(), modifiers, "Esc", "Escape", ToolKey::Escape, false))
        .child(action_key(sink.clone(), modifiers, "Tab", "Tab", ToolKey::Tab, false))
        .child(ctrl)
        .child(alt)
        .child(shift)
        // Navigation keys reachable with a short swipe inside the pill.
        .child(key_bar_divider())
        .child(action_key(sink.clone(), modifiers, "Home", "Home", ToolKey::Home, false))
        .child(action_key(sink.clone(), modifiers, "End", "End", ToolKey::End, false))
        .child(action_key(sink.clone(), modifiers, "PgUp", "Page Up", ToolKey::PageUp, false))
        .child(action_key(sink.clone(), modifiers, "PgDn", "Page Down", ToolKey::PageDown, false))
        // High-frequency shell punctuation buried behind symbol pages on mobile keyboards.
        .child(key_bar_divider())
        .child(action_key(sink.clone(), modifiers, "/", "Slash", ToolKey::Char('/'), true))
        .child(action_key(sink.clone(), modifiers, "-", "Hyphen", ToolKey::Char('-'), true))
        .child(action_key(sink.clone(), modifiers, "|", "Pipe", ToolKey::Char('|'), true))
        .child(action_key(sink.clone(), modifiers, "~", "Tilde", ToolKey::Char('~'), true));

    let wheel = direction_wheel(sink, modifiers);

    key_bar_frame(keys, wheel, toggle_keyboard)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Modifiers = Modifiers { ctrl: false, shift: false, alt: false };
    const CTRL: Modifiers = Modifiers { ctrl: true, shift: false, alt: false };
    const SHIFT: Modifiers = Modifiers { ctrl: false, shift: true, alt: false };
    const ALT: Modifiers = Modifiers { ctrl: false, shift: false, alt: true };
    const CTRL_SHIFT: Modifiers = Modifiers { ctrl: true, shift: true, alt: false };
    const CTRL_ALT: Modifiers = Modifiers { ctrl: true, shift: false, alt: true };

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
        assert_eq!(apply_modifiers("b", ALT), "\x1bb");
        assert_eq!(apply_modifiers("b", Modifiers { ctrl: false, shift: true, alt: true }), "\x1bB");

        // Multi-character pastes pass through unchanged.
        assert_eq!(apply_modifiers("git status", CTRL), "git status");
        // Hardware arrow combined with a touch modifier re-encodes with xterm modifiers.
        assert_eq!(apply_modifiers("\x1b[A", SHIFT), "\x1b[1;2A");
    }

    #[test]
    fn direction_wheel_respects_deadzone_clamps_travel_and_scales_repeat_speed() {
        // Inside deadzone: no direction emitted, thumb tracks 1:1.
        let rest = wheel_sample(3.0, -2.0);
        assert_eq!(rest.direction, None);
        assert_eq!((rest.thumb_x, rest.thumb_y), (3.0, -2.0));

        // Gentle left pull: Left direction at slower repeat cadence.
        let gentle = wheel_sample(-9.0, 2.0);
        assert_eq!(gentle.direction, Some(WheelDir::Left));
        assert!(gentle.repeat_ms > 120);

        // Full right pull: clamped to circular radius and hits fastest repeat cadence.
        let hard = wheel_sample(40.0, 0.0);
        assert_eq!(hard.direction, Some(WheelDir::Right));
        assert!((hard.thumb_x - WHEEL_MAX_TRAVEL).abs() < 0.01);
        assert_eq!(hard.repeat_ms, WHEEL_FAST_REPEAT_MS);

        // Vertical axis dominance picks Up/Down cleanly.
        assert_eq!(wheel_sample(4.0, -18.0).direction, Some(WheelDir::Up));
        assert_eq!(wheel_sample(-3.0, 20.0).direction, Some(WheelDir::Down));
    }

    #[test]
    fn direction_wheel_quadrant_tap_handles_center_and_edges() {
        assert_eq!(wheel_tap_direction(22.0, 22.0, 44.0), None);
        assert_eq!(wheel_tap_direction(6.0, 22.0, 44.0), Some(WheelDir::Left));
        assert_eq!(wheel_tap_direction(38.0, 22.0, 44.0), Some(WheelDir::Right));
        assert_eq!(wheel_tap_direction(22.0, 6.0, 44.0), Some(WheelDir::Up));
        assert_eq!(wheel_tap_direction(22.0, 38.0, 44.0), Some(WheelDir::Down));
    }
}
