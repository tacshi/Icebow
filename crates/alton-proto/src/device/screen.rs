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
    /// Sessions currently running an active `agent-browser` instance on this host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_sessions: Vec<SessionId>,
}

impl HostActivity {
    pub fn is_active(&self) -> bool {
        self.computer || !self.browser_sessions.is_empty()
    }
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Prompt {
    pub display: usize,
    pub area: Area,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    Return,
    Escape,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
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
