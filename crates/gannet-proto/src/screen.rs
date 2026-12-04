use serde::{Deserialize, Serialize};

use crate::{Bytes, SessionId};

/// Live computer (screen/input) and browser activity on a host.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostActivity {
    /// Whether this computer's screen, mouse, or keyboard is actively being driven.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub computer: bool,
    /// Session currently driving the computer, when known (for example via a screen claim).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer_session: Option<SessionId>,
    /// Sessions currently running an active `agent-browser` instance on this host.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_sessions: Vec<SessionId>,
}

impl HostActivity {
    pub fn is_active(&self) -> bool {
        self.computer || !self.browser_sessions.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Display {
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub main: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Prompt {
    pub display: usize,
    pub area: Area,
}

impl Eq for Area {}
impl Eq for Display {}
impl Eq for Prompt {}
impl Eq for Picture {}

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
}
