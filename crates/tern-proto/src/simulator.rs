use serde::{Deserialize, Serialize};

use crate::Bytes;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SimulatorId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum System {
    Ios,
    Android,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Simulator {
    pub id: SimulatorId,
    pub name: String,
    pub system: System,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SimulatorButton {
    Home,
    Back,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Touch {
    Tap { at: Spot },
    Swipe { from: Spot, to: Spot },
    Button { button: SimulatorButton },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimulatorPicture {
    pub simulator: SimulatorId,
    pub jpeg: Bytes,
    pub width: u32,
    pub height: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_touch_names_its_kind_beside_where_it_lands() {
        let tap = Touch::Tap { at: Spot { x: 0.5, y: 0.25 } };
        let wire = serde_json::to_value(tap).unwrap();
        assert_eq!(wire, serde_json::json!({ "kind": "tap", "at": { "x": 0.5, "y": 0.25 } }));
        assert_eq!(serde_json::from_value::<Touch>(wire).unwrap(), tap);
        let back = Touch::Button { button: SimulatorButton::Back };
        assert_eq!(serde_json::to_value(back).unwrap(), serde_json::json!({ "kind": "button", "button": "back" }));
    }
}
