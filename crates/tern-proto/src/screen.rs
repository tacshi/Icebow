use serde::{Deserialize, Serialize};

use crate::Bytes;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Area {
    pub fn holds(&self, x: f64, y: f64) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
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

    #[test]
    fn an_area_holds_its_top_left_and_not_its_far_edges() {
        let area = Area { x: 10.0, y: 20.0, width: 100.0, height: 50.0 };
        assert!(area.holds(10.0, 20.0) && area.holds(109.5, 69.5));
        assert!(!area.holds(110.0, 30.0) && !area.holds(50.0, 70.0) && !area.holds(9.0, 30.0));
    }
}
