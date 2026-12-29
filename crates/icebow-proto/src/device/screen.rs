use serde::{Deserialize, Serialize};

use crate::{id::SessionId, wire::Bytes};

/// Live computer (screen/input) and browser activity on a host.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostActivity {
    /// Whether this computer's screen, mouse, or keyboard is actively being driven.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub computer: bool,
    /// Session currently driving the computer, when known (for example via a screen claim).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_session: Option<SessionId>,
    /// Paired device currently viewing or driving this computer's screen, when known.
    /// Remote screen activity is purely informational and does not claim the screen resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_device: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_sessions: Vec<SessionId>,
}

fn f64_bits(v: f64) -> u64 {
    if v.is_nan() { f64::NAN.to_bits() } else { (v + 0.0).to_bits() }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl PartialEq for Area {
    fn eq(&self, other: &Self) -> bool {
        f64_bits(self.x) == f64_bits(other.x)
            && f64_bits(self.y) == f64_bits(other.y)
            && f64_bits(self.width) == f64_bits(other.width)
            && f64_bits(self.height) == f64_bits(other.height)
    }
}

impl Eq for Area {}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Display {
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub main: bool,
}

impl PartialEq for Display {
    fn eq(&self, other: &Self) -> bool {
        f64_bits(self.width) == f64_bits(other.width)
            && f64_bits(self.height) == f64_bits(other.height)
            && self.main == other.main
    }
}

impl Eq for Display {}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Picture {
    pub displays: Vec<Display>,
    pub display: usize,
    pub view: Area,
    pub jpeg: Bytes,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub prompt: Option<Prompt>,
    /// Fast content hash of the captured pixels so subsequent `screen.look` calls can skip
    /// re-encoding and re-sending unchanged frames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<u64>,
    /// Monotonic host clipboard change counter so the viewer detects remote copies without
    /// polling clipboard contents on every frame.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard_seq: Option<u64>,
    /// Remote host operating system (`"macos"` or `"windows"`) for OS-aware shortcut labels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// Which edge of the screen the taskbar or Dock is on, when the host tells.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<Edge>,
}

/// An edge of a display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    #[default]
    Bottom,
    Left,
    Right,
    Top,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Prompt {
    pub display: usize,
    pub area: Area,
    /// The window that asks, when the host tells: one dialog can take the place of another just
    /// like it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

impl Prompt {
    /// Whether this is the dialog `before` was, which may have moved or grown since.
    pub fn continues(&self, before: &Self) -> bool {
        if self.window.is_some() && before.window.is_some() { self.window == before.window } else { self == before }
    }
}

/// A system dialog that waits for the password of the computer's own person, as the one `sudo`
/// brings up on a Mac for Touch ID does. `Call::GivePassword` and `Call::CancelPrompt` answer it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordAsk {
    pub window: u64,
    /// What it says it is for, in the computer's own language.
    pub says: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    pub fn is_left(&self) -> bool {
        *self == Self::Left
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerPhase {
    Move,
    Down,
    Drag,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeyModifiers {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shift: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ctrl: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub alt: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub meta: bool,
    /// Cross-OS shortcut modifier: Command on macOS hosts, Control on Windows hosts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
}

impl KeyModifiers {
    pub fn is_empty(&self) -> bool {
        !self.shift && !self.ctrl && !self.alt && !self.meta && !self.primary
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClipboardContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Return,
    Escape,
    Delete,
    ForwardDelete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Space,
    Meta,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_from_an_older_host_says_nothing_is_locked_or_asking() {
        let wire = r#"{"displays":[{"width":1512,"height":982}],"display":0,
            "view":{"x":0,"y":0,"width":1512,"height":982},"jpeg":"/9j/","width":1280,"height":831,"later":1}"#;
        let picture: Picture = serde_json::from_str(wire).unwrap();
        assert_eq!(picture.jpeg.0, vec![0xff, 0xd8, 0xff]);
        assert!(!picture.locked && picture.prompt.is_none() && !picture.displays[0].main);
        assert_eq!(picture.hash, None);
        assert_eq!(picture.clipboard_seq, None);
        assert_eq!(picture.bar, None);
    }

    #[test]
    fn a_dialog_goes_by_its_window_and_without_one_by_its_place() {
        let area = Area { x: 10.0, y: 10.0, width: 400.0, height: 300.0 };
        let first = Prompt { display: 0, area, window: Some(7) };
        let moved = Prompt { area: Area { x: 50.0, ..area }, ..first };
        assert!(moved.continues(&first));
        assert!(!Prompt { window: Some(8), ..first }.continues(&first));
        let older = |prompt: Prompt| Prompt { window: None, ..prompt };
        assert!(older(first).continues(&older(first)));
        assert!(!older(moved).continues(&older(first)));
    }

    #[test]
    fn activity_from_an_older_host_defaults_computer_device_to_none() {
        let wire = r#"{"computer":true}"#;
        let activity: HostActivity = serde_json::from_str(wire).unwrap();
        assert!(activity.computer);
        assert_eq!(activity.computer_session, None);
        assert_eq!(activity.computer_device, None);
        assert!(activity.browser_sessions.is_empty());
    }
}
