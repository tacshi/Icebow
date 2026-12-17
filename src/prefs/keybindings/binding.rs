//! Input trigger primitives: keyboard keystrokes, gamepad button chords, and plugin-owned
//! triggers (`<namespace>:<trigger>`), canonical serialization, key-event capture conversion, and
//! platform/controller-aware display labels.

use std::fmt;

use nsh_core::{
    KeyEvent,
    keymap::{Key, Keystroke, Modifiers, apple_keys},
    platform::Os,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Controller face-button legend style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GlyphStyle {
    #[default]
    Auto,
    Xbox,
    PlayStation,
    Nintendo,
}

impl GlyphStyle {
    pub(crate) const ALL: [Self; 4] = [Self::Auto, Self::Xbox, Self::PlayStation, Self::Nintendo];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Xbox => "xbox",
            Self::PlayStation => "playstation",
            Self::Nintendo => "nintendo",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.key() == key)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Xbox => "Xbox",
            Self::PlayStation => "PlayStation",
            Self::Nintendo => "Nintendo",
        }
    }

    /// Infers controller legend family from a connected device's vendor/product name.
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    pub(crate) fn detect(device_name: &str) -> Self {
        let lower = device_name.to_ascii_lowercase();
        if lower.contains("dualsense")
            || lower.contains("dualshock")
            || lower.contains("playstation")
            || lower.contains("sony")
            || lower.contains("ps4")
            || lower.contains("ps5")
        {
            Self::PlayStation
        } else if lower.contains("nintendo")
            || lower.contains("switch")
            || lower.contains("joy-con")
            || lower.contains("joycon")
            || lower.contains("pro controller")
        {
            Self::Nintendo
        } else {
            Self::Xbox
        }
    }

    /// Resolves `Auto` against a connected device's detected style (defaulting to Xbox).
    pub(crate) fn resolve(self, detected: Option<Self>) -> Self {
        match self {
            Self::Auto => match detected {
                Some(Self::PlayStation) => Self::PlayStation,
                Some(Self::Nintendo) => Self::Nintendo,
                _ => Self::Xbox,
            },
            explicit => explicit,
        }
    }
}

/// Standard gamepad buttons using layout-neutral positional names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PadButton {
    South,
    East,
    West,
    North,
    Lb,
    Rb,
    Lt,
    Rt,
    Select,
    Start,
    L3,
    R3,
    DpadUp,
    DpadDown,
    DpadLeft,
    DpadRight,
}

impl PadButton {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux", test))]
    pub(crate) const ALL: [Self; 16] = [
        Self::South,
        Self::East,
        Self::West,
        Self::North,
        Self::Lb,
        Self::Rb,
        Self::Lt,
        Self::Rt,
        Self::Select,
        Self::Start,
        Self::L3,
        Self::R3,
        Self::DpadUp,
        Self::DpadDown,
        Self::DpadLeft,
        Self::DpadRight,
    ];

    /// Shoulder and trigger buttons that can serve as chord modifiers (`LB+A`, `LT+DpadDown`).
    pub(crate) fn is_chord_modifier(self) -> bool {
        matches!(self, Self::Lb | Self::Rb | Self::Lt | Self::Rt)
    }

    pub(crate) fn canonical(self) -> &'static str {
        match self {
            Self::South => "south",
            Self::East => "east",
            Self::West => "west",
            Self::North => "north",
            Self::Lb => "lb",
            Self::Rb => "rb",
            Self::Lt => "lt",
            Self::Rt => "rt",
            Self::Select => "select",
            Self::Start => "start",
            Self::L3 => "l3",
            Self::R3 => "r3",
            Self::DpadUp => "dpad_up",
            Self::DpadDown => "dpad_down",
            Self::DpadLeft => "dpad_left",
            Self::DpadRight => "dpad_right",
        }
    }

    pub(crate) fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "south" | "a" | "cross" => Some(Self::South),
            "east" | "b" | "circle" => Some(Self::East),
            "west" | "x" | "square" => Some(Self::West),
            "north" | "y" | "triangle" => Some(Self::North),
            "lb" | "l1" | "l" => Some(Self::Lb),
            "rb" | "r1" | "r" => Some(Self::Rb),
            "lt" | "l2" | "zl" => Some(Self::Lt),
            "rt" | "r2" | "zr" => Some(Self::Rt),
            "select" | "back" | "view" | "share" | "minus" => Some(Self::Select),
            "start" | "menu" | "options" | "plus" => Some(Self::Start),
            "l3" | "ls" => Some(Self::L3),
            "r3" | "rs" => Some(Self::R3),
            "dpad_up" | "up" => Some(Self::DpadUp),
            "dpad_down" | "down" => Some(Self::DpadDown),
            "dpad_left" | "left" => Some(Self::DpadLeft),
            "dpad_right" | "right" => Some(Self::DpadRight),
            _ => None,
        }
    }

    pub(crate) fn label(self, style: GlyphStyle) -> &'static str {
        let style = style.resolve(None);
        match (style, self) {
            (GlyphStyle::PlayStation, Self::South) => "\u{2715}",
            (GlyphStyle::PlayStation, Self::East) => "\u{25cb}",
            (GlyphStyle::PlayStation, Self::West) => "\u{25a1}",
            (GlyphStyle::PlayStation, Self::North) => "\u{25b3}",
            (GlyphStyle::PlayStation, Self::Lb) => "L1",
            (GlyphStyle::PlayStation, Self::Rb) => "R1",
            (GlyphStyle::PlayStation, Self::Lt) => "L2",
            (GlyphStyle::PlayStation, Self::Rt) => "R2",
            (GlyphStyle::PlayStation, Self::Select) => "Share",
            (GlyphStyle::PlayStation, Self::Start) => "Opt",

            (GlyphStyle::Nintendo, Self::South) => "B",
            (GlyphStyle::Nintendo, Self::East) => "A",
            (GlyphStyle::Nintendo, Self::West) => "Y",
            (GlyphStyle::Nintendo, Self::North) => "X",
            (GlyphStyle::Nintendo, Self::Lb) => "L",
            (GlyphStyle::Nintendo, Self::Rb) => "R",
            (GlyphStyle::Nintendo, Self::Lt) => "ZL",
            (GlyphStyle::Nintendo, Self::Rt) => "ZR",
            (GlyphStyle::Nintendo, Self::Select) => "\u{2212}",
            (GlyphStyle::Nintendo, Self::Start) => "+",

            (_, Self::South) => "A",
            (_, Self::East) => "B",
            (_, Self::West) => "X",
            (_, Self::North) => "Y",
            (_, Self::Lb) => "LB",
            (_, Self::Rb) => "RB",
            (_, Self::Lt) => "LT",
            (_, Self::Rt) => "RT",
            (_, Self::Select) => "View",
            (_, Self::Start) => "Menu",

            (_, Self::L3) => "L3",
            (_, Self::R3) => "R3",
            (_, Self::DpadUp) => "\u{25b2}",
            (_, Self::DpadDown) => "\u{25bc}",
            (_, Self::DpadLeft) => "\u{25c0}",
            (_, Self::DpadRight) => "\u{25b6}",
        }
    }
}

/// A gamepad trigger: either a single button (`pad:south`) or a shoulder/trigger chord (`pad:lb+south`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct PadChord {
    pub(crate) modifier: Option<PadButton>,
    pub(crate) button: PadButton,
}

impl PadChord {
    pub(crate) const fn single(button: PadButton) -> Self {
        Self { modifier: None, button }
    }

    pub(crate) const fn chord(modifier: PadButton, button: PadButton) -> Self {
        Self { modifier: Some(modifier), button }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let body = raw.trim().strip_prefix("pad:")?;
        match body.split_once('+') {
            Some((left, right)) => {
                let modifier = PadButton::parse(left)?;
                let button = PadButton::parse(right)?;
                if !modifier.is_chord_modifier() || modifier == button {
                    return None;
                }
                Some(Self::chord(modifier, button))
            }
            None => Some(Self::single(PadButton::parse(body)?)),
        }
    }

    pub(crate) fn canonical(self) -> String {
        match self.modifier {
            Some(modifier) => format!("pad:{}+{}", modifier.canonical(), self.button.canonical()),
            None => format!("pad:{}", self.button.canonical()),
        }
    }

    pub(crate) fn label(self, style: GlyphStyle) -> String {
        match self.modifier {
            Some(modifier) => format!("{}+{}", modifier.label(style), self.button.label(style)),
            None => self.button.label(style).to_owned(),
        }
    }
}

fn is_valid_plugin_binding(raw: &str) -> bool {
    let Some((ns, body)) = raw.split_once(':') else {
        return false;
    };
    !ns.is_empty()
        && ns != "pad"
        && ns.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !body.is_empty()
        && !body.chars().any(char::is_whitespace)
}

/// A single bound input trigger: a keyboard keystroke, a native gamepad button/chord, or a
/// plugin-owned trigger (`<namespace>:<trigger>`, e.g. `"remote:ok"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Binding {
    /// Canonical NSH keystroke string (e.g. `"mod+n"`, `"alt+enter"`, `"y"`, `"f1"`, `"pagedown"`).
    Key(String),
    /// Native gamepad button or chord.
    Gamepad(PadChord),
    /// Trigger owned by an input plugin (e.g. `"remote:ok"`, `"remote:hold+ok"`).
    Plugin(String),
}

impl Binding {
    pub(crate) fn key(stroke: impl Into<String>) -> Self {
        Self::Key(stroke.into())
    }

    pub(crate) const fn pad(button: PadButton) -> Self {
        Self::Gamepad(PadChord::single(button))
    }

    pub(crate) const fn pad_chord(modifier: PadButton, button: PadButton) -> Self {
        Self::Gamepad(PadChord::chord(modifier, button))
    }

    pub(crate) fn plugin(canonical: impl Into<String>) -> Self {
        Self::Plugin(canonical.into())
    }

    pub(crate) fn is_gamepad(&self) -> bool {
        matches!(self, Self::Gamepad(_))
    }

    pub(crate) fn is_plugin(&self) -> bool {
        matches!(self, Self::Plugin(_))
    }

    pub(crate) fn is_plugin_namespace(&self, namespace: &str) -> bool {
        self.plugin_namespace() == Some(namespace)
    }

    pub(crate) fn plugin_namespace(&self) -> Option<&str> {
        match self {
            Self::Plugin(raw) => raw.split_once(':').map(|(ns, _)| ns),
            _ => None,
        }
    }

    pub(crate) fn is_key(&self) -> bool {
        matches!(self, Self::Key(_))
    }

    /// Parses `"pad:..."`, a plugin-namespaced `"<ns>:..."` trigger, or a valid NSH keystroke
    /// string (preserving `"mod+"` where given).
    pub(crate) fn parse(raw: &str, os: Os) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with("pad:") {
            return PadChord::parse(trimmed).map(Self::Gamepad);
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_valid_plugin_binding(&lower) {
            return Some(Self::Plugin(lower));
        }
        Keystroke::parse(&lower, os).ok()?;
        Some(Self::Key(lower))
    }

    /// Resolves a keyboard binding into a parsed NSH `Keystroke` on `os`.
    pub(crate) fn keystroke(&self, os: Os) -> Option<Keystroke> {
        match self {
            Self::Key(raw) => Keystroke::parse(raw, os).ok(),
            Self::Gamepad(_) | Self::Plugin(_) => None,
        }
    }

    /// Canonical persistence string.
    pub(crate) fn canonical(&self) -> String {
        match self {
            Self::Key(raw) => raw.clone(),
            Self::Gamepad(chord) => chord.canonical(),
            Self::Plugin(raw) => raw.clone(),
        }
    }

    /// Human-readable display badge, delegating plugin triggers to `format_plugin` when provided.
    pub(crate) fn display_with(
        &self,
        os: Os,
        pad_style: GlyphStyle,
        format_plugin: impl Fn(&str) -> Option<String>,
    ) -> String {
        match self {
            Self::Key(raw) => {
                let apple = apple_keys(os, false);
                Keystroke::parse_with(raw, apple).map_or_else(|_| raw.clone(), |stroke| stroke.label(os, apple))
            }
            Self::Gamepad(chord) => chord.label(pad_style),
            Self::Plugin(raw) => format_plugin(raw).unwrap_or_else(|| raw.clone()),
        }
    }

    /// Human-readable display badge without plugin formatters.
    #[cfg(test)]
    pub(crate) fn display(&self, os: Os, pad_style: GlyphStyle) -> String {
        self.display_with(os, pad_style, |_| None)
    }

    /// Whether two bindings represent the same physical trigger on `os`.
    pub(crate) fn same_trigger(&self, other: &Self, os: Os) -> bool {
        match (self, other) {
            (Self::Gamepad(a), Self::Gamepad(b)) => a == b,
            (Self::Plugin(a), Self::Plugin(b)) => a == b,
            (Self::Key(_), Self::Key(_)) => self.keystroke(os) == other.keystroke(os),
            _ => false,
        }
    }
}

impl fmt::Display for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical())
    }
}

impl Serialize for Binding {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.canonical())
    }
}

impl<'de> Deserialize<'de> for Binding {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        let trimmed = raw.trim();
        if let Some(chord) = PadChord::parse(trimmed) {
            return Ok(Self::Gamepad(chord));
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_valid_plugin_binding(&lower) {
            return Ok(Self::Plugin(lower));
        }
        Keystroke::parse_with(&lower, false)
            .or_else(|_| Keystroke::parse_with(&lower, true))
            .map_err(serde::de::Error::custom)?;
        Ok(Self::Key(lower))
    }
}

/// Converts a raw NSH [`KeyEvent`] (e.g. from a `KeyCapture::All` live recorder) into a canonical
/// NSH keystroke string. Returns `None` for bare modifier presses or unrecognized keys.
pub(crate) fn key_event_to_binding(event: &KeyEvent, os: Os) -> Result<Option<Binding>, String> {
    let Some(key) = key_from_event(event) else {
        return Ok(None);
    };
    let apple = apple_keys(os, false);
    let mods = event.modifiers;
    let stroke = Keystroke {
        modifiers: Modifiers { ctrl: mods.ctrl, alt: mods.alt, shift: mods.shift, cmd: mods.cmd, alt_graph: false },
        key,
    };
    if let Some(why) = stroke.reserved(os) {
        return Err(format!("{} is reserved by the system ({why}).", stroke.label(os, apple)));
    }
    let mut parts: Vec<String> = Vec::new();
    let primary_alone = if apple { mods.cmd && !mods.ctrl } else { mods.ctrl && !mods.cmd };
    if primary_alone {
        parts.push("mod".to_owned());
    } else {
        if mods.ctrl {
            parts.push("ctrl".to_owned());
        }
        if mods.cmd {
            parts.push("cmd".to_owned());
        }
    }
    if mods.alt {
        parts.push("alt".to_owned());
    }
    if mods.shift {
        parts.push("shift".to_owned());
    }
    parts.push(key_token(key));
    let text = parts.join("+");
    Keystroke::parse_with(&text, apple).map_err(|err| err.to_string())?;
    Ok(Some(Binding::Key(text)))
}

fn key_token(key: Key) -> String {
    match key {
        Key::Char(' ') => "space".to_owned(),
        Key::Char('=') => "=".to_owned(),
        Key::Char(c) => c.to_string(),
        Key::Enter => "enter".to_owned(),
        Key::Escape => "escape".to_owned(),
        Key::Tab => "tab".to_owned(),
        Key::Backspace => "backspace".to_owned(),
        Key::Delete => "delete".to_owned(),
        Key::Insert => "insert".to_owned(),
        Key::Up => "up".to_owned(),
        Key::Down => "down".to_owned(),
        Key::Left => "left".to_owned(),
        Key::Right => "right".to_owned(),
        Key::Home => "home".to_owned(),
        Key::End => "end".to_owned(),
        Key::PageUp => "pageup".to_owned(),
        Key::PageDown => "pagedown".to_owned(),
        Key::F(n) => format!("f{n}"),
    }
}

fn key_from_event(event: &KeyEvent) -> Option<Key> {
    match event.key.as_str() {
        "Shift" | "Control" | "Alt" | "Meta" | "Super" | "AltGraph" | "CapsLock" | "NumLock" | "ScrollLock" => {
            return None;
        }
        _ => {}
    }

    if let Some(key) = key_from_dom_code(event.code.as_str()) {
        return Some(key);
    }

    key_from_dom_key(event.key.as_str())
}

fn key_from_dom_code(code: &str) -> Option<Key> {
    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
    {
        let c = letter.chars().next()?.to_ascii_lowercase();
        if c.is_ascii_lowercase() {
            return Some(Key::Char(c));
        }
    }
    if let Some(digit) = code.strip_prefix("Digit")
        && digit.len() == 1
    {
        let c = digit.chars().next()?;
        if c.is_ascii_digit() {
            return Some(Key::Char(c));
        }
    }
    if let Some(num) = code.strip_prefix("Numpad") {
        if num.len() == 1 {
            let c = num.chars().next()?;
            if c.is_ascii_digit() {
                return Some(Key::Char(c));
            }
        }
        return match num {
            "Enter" => Some(Key::Enter),
            "Add" => Some(Key::Char('=')),
            "Subtract" => Some(Key::Char('-')),
            "Decimal" => Some(Key::Char('.')),
            "Divide" => Some(Key::Char('/')),
            _ => None,
        };
    }
    if let Some(f) = code.strip_prefix('F')
        && !f.starts_with('0')
        && let Ok(n) = f.parse::<u8>()
        && (1..=24).contains(&n)
    {
        return Some(Key::F(n));
    }
    match code {
        "Enter" => Some(Key::Enter),
        "Escape" => Some(Key::Escape),
        "Tab" => Some(Key::Tab),
        "Space" => Some(Key::Char(' ')),
        "Backspace" => Some(Key::Backspace),
        "Delete" => Some(Key::Delete),
        "Insert" => Some(Key::Insert),
        "ArrowUp" => Some(Key::Up),
        "ArrowDown" => Some(Key::Down),
        "ArrowLeft" => Some(Key::Left),
        "ArrowRight" => Some(Key::Right),
        "Home" => Some(Key::Home),
        "End" => Some(Key::End),
        "PageUp" => Some(Key::PageUp),
        "PageDown" => Some(Key::PageDown),
        "Minus" => Some(Key::Char('-')),
        "Equal" => Some(Key::Char('=')),
        "BracketLeft" => Some(Key::Char('[')),
        "BracketRight" => Some(Key::Char(']')),
        "Backslash" => Some(Key::Char('\\')),
        "Semicolon" => Some(Key::Char(';')),
        "Quote" => Some(Key::Char('\'')),
        "Backquote" => Some(Key::Char('`')),
        "Comma" => Some(Key::Char(',')),
        "Period" => Some(Key::Char('.')),
        "Slash" => Some(Key::Char('/')),
        _ => None,
    }
}

fn key_from_dom_key(key: &str) -> Option<Key> {
    match key {
        "Enter" => return Some(Key::Enter),
        "Escape" | "Esc" => return Some(Key::Escape),
        "Tab" => return Some(Key::Tab),
        " " | "Spacebar" | "Space" => return Some(Key::Char(' ')),
        "Backspace" => return Some(Key::Backspace),
        "Delete" | "Del" => return Some(Key::Delete),
        "Insert" => return Some(Key::Insert),
        "ArrowUp" | "Up" => return Some(Key::Up),
        "ArrowDown" | "Down" => return Some(Key::Down),
        "ArrowLeft" | "Left" => return Some(Key::Left),
        "ArrowRight" | "Right" => return Some(Key::Right),
        "Home" => return Some(Key::Home),
        "End" => return Some(Key::End),
        "PageUp" => return Some(Key::PageUp),
        "PageDown" => return Some(Key::PageDown),
        _ => {}
    }
    if let Some(f) = key.strip_prefix('F').or_else(|| key.strip_prefix('f'))
        && !f.starts_with('0')
        && let Ok(n) = f.parse::<u8>()
        && (1..=24).contains(&n)
    {
        return Some(Key::F(n));
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    let unshifted = match c {
        '~' => '`',
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        other => other.to_ascii_lowercase(),
    };
    unshifted.is_ascii_graphic().then_some(Key::Char(unshifted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_displays_gamepad_chords_across_styles() {
        let single = Binding::parse("pad:south", Os::Windows).unwrap();
        assert_eq!(single.display(Os::Windows, GlyphStyle::Xbox), "A");
        assert_eq!(single.display(Os::Windows, GlyphStyle::PlayStation), "\u{2715}");
        assert_eq!(single.display(Os::Windows, GlyphStyle::Nintendo), "B");

        let chord = Binding::parse("pad:lb+north", Os::MacOs).unwrap();
        assert_eq!(chord.canonical(), "pad:lb+north");
        assert_eq!(chord.display(Os::MacOs, GlyphStyle::Xbox), "LB+Y");
        assert_eq!(chord.display(Os::MacOs, GlyphStyle::PlayStation), "L1+\u{25b3}");
        assert_eq!(chord.display(Os::MacOs, GlyphStyle::Nintendo), "L+X");

        assert!(PadChord::parse("pad:south+north").is_none(), "only shoulders/triggers may be chord modifiers");
        assert!(PadChord::parse("pad:lb+lb").is_none());
    }

    #[test]
    fn preserves_plugin_namespaced_bindings_through_serde() {
        let ok = Binding::parse("remote:ok", Os::MacOs).unwrap();
        assert!(ok.is_plugin());
        assert_eq!(ok.plugin_namespace(), Some("remote"));
        assert_eq!(ok.canonical(), "remote:ok");

        let hold_ok = Binding::parse("remote:hold+ok", Os::MacOs).unwrap();
        assert!(!ok.same_trigger(&hold_ok, Os::MacOs));

        let json = serde_json::to_string(&hold_ok).unwrap();
        assert_eq!(json, "\"remote:hold+ok\"");
        let back: Binding = serde_json::from_str(&json).unwrap();
        assert_eq!(back, hold_ok);
    }

    #[test]
    fn captures_keyboard_events_and_rejects_reserved_os_shortcuts() {
        let mut event = KeyEvent::default();
        event.key = "n".into();
        event.code = "KeyN".into();
        event.modifiers.cmd = true;
        assert_eq!(key_event_to_binding(&event, Os::MacOs).unwrap(), Some(Binding::key("mod+n")));

        let mut reserved = KeyEvent::default();
        reserved.key = "q".into();
        reserved.code = "KeyQ".into();
        reserved.modifiers.cmd = true;
        assert!(key_event_to_binding(&reserved, Os::MacOs).is_err());

        let mut bare_shift = KeyEvent::default();
        bare_shift.key = "Shift".into();
        bare_shift.code = "ShiftLeft".into();
        bare_shift.modifiers.shift = true;
        assert_eq!(key_event_to_binding(&bare_shift, Os::Windows).unwrap(), None);

        // Cmd+W is allowed (not OS-reserved) so focused panes/tabs can capture it while
        // letting unfocused windows fall through to the OS.
        let mut cmd_w = KeyEvent::default();
        cmd_w.key = "w".into();
        cmd_w.code = "KeyW".into();
        cmd_w.modifiers.cmd = true;
        assert_eq!(key_event_to_binding(&cmd_w, Os::MacOs).unwrap(), Some(Binding::key("mod+w")));
    }
}
