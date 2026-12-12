use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_core::prelude::*;

use crate::{
    terminal::Shells,
    ui::{Icon, key_bar_divider, key_bar_frame, key_button, key_icon_button, key_toggle_button},
};

const REPEAT_INITIAL: Duration = Duration::from_millis(320);
const REPEAT_INTERVAL: Duration = Duration::from_millis(75);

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

fn schedule_repeat(
    token: u64,
    delay: Duration,
    alive: Rc<Cell<bool>>,
    hold: Rc<Cell<u64>>,
    repeated: Rc<Cell<bool>>,
    fire: Rc<dyn Fn()>,
) {
    set_timeout(delay, move || {
        if !alive.get() || hold.get() != token {
            return;
        }
        repeated.set(true);
        fire();
        schedule_repeat(token, REPEAT_INTERVAL, alive, hold, repeated, fire);
    });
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

fn arrow_key(
    sink: KeySink,
    modifiers: Signal<Modifiers>,
    key: ToolKey,
    glyph: Icon,
    name: &'static str,
) -> impl IntoElement {
    let alive = Rc::new(Cell::new(true));
    let hold = Rc::new(Cell::new(0_u64));
    let repeated = Rc::new(Cell::new(false));
    let fire: Rc<dyn Fn()> = Rc::new(move || send_tool_key(&sink, modifiers, key));

    let end_alive = alive.clone();
    let end_hold = hold.clone();
    cleanup(move || {
        end_alive.set(false);
        end_hold.set(end_hold.get().wrapping_add(1));
    });

    let down_alive = alive.clone();
    let down_hold = hold.clone();
    let down_repeated = repeated.clone();
    let down_fire = fire.clone();
    let up_hold = hold.clone();

    key_icon_button(move || glyph, move || name.into())
        .on_press_down(move || {
            let token = down_hold.get().wrapping_add(1);
            down_hold.set(token);
            down_repeated.set(false);
            schedule_repeat(
                token,
                REPEAT_INITIAL,
                down_alive.clone(),
                down_hold.clone(),
                down_repeated.clone(),
                down_fire.clone(),
            );
        })
        .on_press_up(move || {
            up_hold.set(up_hold.get().wrapping_add(1));
        })
        .on_press(move || {
            hold.set(hold.get().wrapping_add(1));
            if !repeated.replace(false) {
                fire();
            }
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
/// omit: Esc, Tab, sticky Ctrl/Shift/Alt modifiers, four-way arrows (with hold-to-repeat),
/// navigation keys, common shell symbols, and a keyboard hide/show toggle.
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
    let toggle_keyboard = key_icon_button(
        move || if keyboard_up() { Icon::ChevronDown } else { Icon::Keyboard },
        move || if keyboard_up() { "Hide keyboard".into() } else { "Show keyboard".into() },
    )
    .on_press(move || {
        if untracked(keyboard_up) {
            dismiss_keyboard();
        } else {
            refocus_kb();
        }
    });

    let ctrl = key_toggle_button("Ctrl", "Control", move || modifiers.get().ctrl)
        .on_press(move || modifiers.update(|m| m.ctrl = !m.ctrl));
    let shift = key_toggle_button("Shift", "Shift", move || modifiers.get().shift)
        .on_press(move || modifiers.update(|m| m.shift = !m.shift));
    let alt = key_toggle_button("Alt", "Alt", move || modifiers.get().alt)
        .on_press(move || modifiers.update(|m| m.alt = !m.alt));

    let keys = view()
        .flex_row()
        .items_center()
        .gap_1()
        // Core keys sized to stay visible without scrolling on narrow phones.
        .child(action_key(sink.clone(), modifiers, "Esc", "Escape", ToolKey::Escape, false))
        .child(action_key(sink.clone(), modifiers, "Tab", "Tab", ToolKey::Tab, false))
        .child(ctrl)
        .child(shift)
        .child(arrow_key(sink.clone(), modifiers, ToolKey::Left, Icon::ArrowLeft, "Left arrow"))
        .child(arrow_key(sink.clone(), modifiers, ToolKey::Up, Icon::ArrowUp, "Up arrow"))
        .child(arrow_key(sink.clone(), modifiers, ToolKey::Down, Icon::ArrowDown, "Down arrow"))
        .child(arrow_key(sink.clone(), modifiers, ToolKey::Right, Icon::ArrowRight, "Right arrow"))
        // Secondary modifiers and navigation keys reachable with a short horizontal swipe.
        .child(key_bar_divider())
        .child(alt)
        .child(action_key(sink.clone(), modifiers, "Home", "Home", ToolKey::Home, false))
        .child(action_key(sink.clone(), modifiers, "End", "End", ToolKey::End, false))
        .child(action_key(sink.clone(), modifiers, "PgUp", "Page Up", ToolKey::PageUp, false))
        .child(action_key(sink.clone(), modifiers, "PgDn", "Page Down", ToolKey::PageDown, false))
        // High-frequency shell punctuation buried behind symbol pages on mobile keyboards.
        .child(key_bar_divider())
        .child(action_key(sink.clone(), modifiers, "/", "Slash", ToolKey::Char('/'), true))
        .child(action_key(sink.clone(), modifiers, "-", "Hyphen", ToolKey::Char('-'), true))
        .child(action_key(sink.clone(), modifiers, "|", "Pipe", ToolKey::Char('|'), true))
        .child(action_key(sink, modifiers, "~", "Tilde", ToolKey::Char('~'), true));

    key_bar_frame(keys, toggle_keyboard)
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
}
