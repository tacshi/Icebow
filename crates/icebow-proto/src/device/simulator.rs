use serde::{Deserialize, Serialize};

use crate::wire::Bytes;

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
    /// Shows the apps that are open. Like those below, for a host with
    /// [`Feature::SimulatorTools`](crate::Feature::SimulatorTools).
    AppSwitcher,
    /// Locks the device, or wakes it while it is locked.
    Lock,
    /// Turns the device a quarter: on its side, or upright again.
    Rotate,
    /// Goes from the light appearance to the dark one, or back.
    Appearance,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Touch {
    Tap { at: Spot },
    Hold { at: Spot, duration_ms: u32 },
    Swipe { from: Spot, to: Spot },
    Drag { from: Spot, to: Spot, hold_ms: u32 },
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
        let hold = Touch::Hold { at: Spot { x: 0.5, y: 0.25 }, duration_ms: 900 };
        let wire = serde_json::to_value(hold).unwrap();
        assert_eq!(wire, serde_json::json!({ "kind": "hold", "at": { "x": 0.5, "y": 0.25 }, "duration_ms": 900 }));
        assert_eq!(serde_json::from_value::<Touch>(wire).unwrap(), hold);
        let drag = Touch::Drag { from: Spot { x: 0.25, y: 0.5 }, to: Spot { x: 0.75, y: 0.5 }, hold_ms: 600 };
        let wire = serde_json::to_value(drag).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "kind": "drag",
                "from": { "x": 0.25, "y": 0.5 },
                "to": { "x": 0.75, "y": 0.5 },
                "hold_ms": 600
            })
        );
        assert_eq!(serde_json::from_value::<Touch>(wire).unwrap(), drag);
        let back = Touch::Button { button: SimulatorButton::Back };
        assert_eq!(serde_json::to_value(back).unwrap(), serde_json::json!({ "kind": "button", "button": "back" }));
        let switcher = Touch::Button { button: SimulatorButton::AppSwitcher };
        let wire = serde_json::to_value(switcher).unwrap();
        assert_eq!(wire, serde_json::json!({ "kind": "button", "button": "app_switcher" }));
    }
}
