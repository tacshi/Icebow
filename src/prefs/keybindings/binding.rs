//! Input trigger primitives: keyboard keystrokes and plugin-owned triggers
//! (`<namespace>:<trigger>`), canonical serialization, recorded keystroke conversion, and
//! platform-aware display labels.

use crate::i18n::tr_args_string;
use std::fmt;

use nsh_core::{
    keymap::{Key, Keystroke, apple_keys},
    platform::Os,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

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

/// A single bound input trigger: a keyboard keystroke or a plugin-owned trigger
/// (`<namespace>:<trigger>`, e.g. `"remote:ok"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Binding {
    /// Canonical NSH keystroke string (e.g. `"mod+n"`, `"alt+enter"`, `"y"`, `"f1"`, `"pagedown"`).
    Key(String),
    /// Trigger owned by an input plugin (e.g. `"remote:ok"`, `"remote:hold+ok"`).
    Plugin(String),
}

impl Binding {
    pub(crate) fn key(stroke: impl Into<String>) -> Self {
        Self::Key(stroke.into())
    }

    pub(crate) fn plugin(canonical: impl Into<String>) -> Self {
        Self::Plugin(canonical.into())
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

    /// Parses a plugin-namespaced `"<ns>:..."` trigger or a valid NSH keystroke string
    /// (preserving `"mod+"` where given).
    pub(crate) fn parse(raw: &str, os: Os) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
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
            Self::Plugin(_) => None,
        }
    }

    /// Canonical persistence string.
    pub(crate) fn canonical(&self) -> String {
        match self {
            Self::Key(raw) => raw.clone(),
            Self::Plugin(raw) => raw.clone(),
        }
    }

    /// Human-readable display badge, delegating plugin triggers to `format_plugin` when provided.
    pub(crate) fn display_with(&self, os: Os, format_plugin: impl Fn(&str) -> Option<String>) -> String {
        match self {
            Self::Key(raw) => {
                let apple = apple_keys(os, false);
                Keystroke::parse_with(raw, apple).map_or_else(|_| raw.clone(), |stroke| stroke.label(os, apple))
            }
            Self::Plugin(raw) => format_plugin(raw).unwrap_or_else(|| raw.clone()),
        }
    }

    /// Whether two bindings represent the same physical trigger on `os`.
    pub(crate) fn same_trigger(&self, other: &Self, os: Os) -> bool {
        match (self, other) {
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
        let lower = raw.trim().to_ascii_lowercase();
        if is_valid_plugin_binding(&lower) {
            return Ok(Self::Plugin(lower));
        }
        Keystroke::parse_with(&lower, false)
            .or_else(|_| Keystroke::parse_with(&lower, true))
            .map_err(serde::de::Error::custom)?;
        Ok(Self::Key(lower))
    }
}

/// Converts the keystroke text a `ShortcutInput` recorded into the binding Icebow keeps, with the
/// platform's primary modifier written as `mod`. An error for a keystroke the system keeps.
pub(crate) fn recorded_binding(recorded: &str, os: Os) -> Result<Binding, String> {
    let apple = apple_keys(os, false);
    let stroke = Keystroke::parse_with(recorded, apple).map_err(|err| err.to_string())?;
    if let Some(why) = stroke.reserved(os) {
        return Err(tr_args_string(
            "app.prefs_keybindings.key_is_reserved_by_the_system_why",
            &[("key", &stroke.label(os, apple)), ("why", &why)],
        ));
    }
    let mods = stroke.modifiers;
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
    parts.push(key_token(stroke.key));
    let text = parts.join("+");
    Keystroke::parse_with(&text, apple).map_err(|err| err.to_string())?;
    Ok(Binding::Key(text))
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn keeps_recorded_keystrokes_and_rejects_reserved_os_shortcuts() {
        assert_eq!(recorded_binding("cmd+n", Os::MacOs).unwrap(), Binding::key("mod+n"));
        assert_eq!(recorded_binding("ctrl+shift+y", Os::Windows).unwrap(), Binding::key("mod+shift+y"));
        assert!(recorded_binding("cmd+q", Os::MacOs).is_err());
        // Cmd+W is allowed (not OS-reserved) so focused panes/tabs can capture it while
        // letting unfocused windows fall through to the OS.
        assert_eq!(recorded_binding("cmd+w", Os::MacOs).unwrap(), Binding::key("mod+w"));
    }
}
