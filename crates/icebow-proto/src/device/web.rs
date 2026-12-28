use serde::{Deserialize, Serialize};

/// Where a host opens Icebow in browsers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebDoor {
    /// The port on the computer itself: nothing else on its network reaches it.
    pub port: u16,
    /// The `https://` address of a proxy of the person's that passes on to it, if one does.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
}

impl WebDoor {
    pub const PORT: u16 = 4720;
}

impl Default for WebDoor {
    fn default() -> Self {
        Self { port: Self::PORT, address: String::new() }
    }
}
