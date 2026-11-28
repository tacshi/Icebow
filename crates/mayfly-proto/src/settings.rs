//! What a host says of itself and of what its owner chose for it (`docs/protocol.md`,
//! "Settings"): the answer to `host.settings`, for a device's Settings to show.

use serde::{Deserialize, Serialize};

/// The choice of agent that leaves it to the host: the first it finds installed.
pub const AGENT_AUTO: &str = "auto";
/// The choice of agent that is a command its owner wrote.
pub const AGENT_CUSTOM: &str = "custom";

/// An agent the host knows how to start, and whether it is installed there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentOffer {
    /// What the host knows it by: the name of its program.
    pub id: String,
    /// What a person calls it.
    pub name: String,
    /// Whether its program is on the host now.
    #[serde(default)]
    pub found: bool,
}

/// A host's settings as they stand.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HostSettings {
    /// What the host calls itself to its devices.
    #[serde(default)]
    pub name: String,
    /// The agents it knows, in the order it prefers them.
    #[serde(default)]
    pub agents: Vec<AgentOffer>,
    /// Which takes its Works' turns: [`AGENT_AUTO`], one of `agents` by its id, or
    /// [`AGENT_CUSTOM`].
    #[serde(default)]
    pub agent: String,
    /// The command its owner wrote for [`AGENT_CUSTOM`], as they wrote it.
    #[serde(default)]
    pub command: String,
    /// What that comes to now, for a person to read: an agent's name, or a command. `None`
    /// when no agent would start, and a stand-in takes the turns.
    #[serde(default)]
    pub taking: Option<String>,
    /// The relays it is reached through across networks: `public`, `off`, or an address.
    #[serde(default)]
    pub relays: String,
    /// Its build, and the system it runs on, as a person names them.
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub system: String,
    /// Where it keeps its files, on its own machine.
    #[serde(default)]
    pub home: String,
}

/// One file a Work handed over, for a person to save on the device in their hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedFile {
    pub name: String,
    #[serde(default)]
    pub bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_an_older_host_read_with_what_it_did_not_say_left_empty() {
        let older: HostSettings = serde_json::from_str(r#"{"name":"Ada's Mac","later":true}"#).unwrap();
        assert_eq!(older.name, "Ada's Mac");
        assert!(older.agents.is_empty() && older.taking.is_none());
    }
}
