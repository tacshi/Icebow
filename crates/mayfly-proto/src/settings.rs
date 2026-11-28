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

/// Something an agent lets its owner choose for it, in the agent's own words: its model, how
/// much it asks before it acts, how hard it thinks. A host learns these from the agent when a
/// session opens, so there are none until its first Work has started.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AgentOption {
    /// What the agent knows it by.
    pub id: String,
    /// What the agent calls it, and what it says of it.
    pub name: String,
    #[serde(default)]
    pub about: String,
    /// What it can be set to.
    #[serde(default)]
    pub choices: Vec<OptionChoice>,
    /// What the agent was at when it last said: one of `choices`, by its value.
    #[serde(default)]
    pub current: String,
    /// What the host's owner chose for it, or empty where they left it to the agent. It is
    /// set at the start of each turn, in every Work.
    #[serde(default)]
    pub chosen: String,
}

/// One thing an agent's option can be set to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OptionChoice {
    pub value: String,
    pub name: String,
    #[serde(default)]
    pub about: String,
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
    /// What the agent that takes the turns lets its owner choose, as far as the host has
    /// heard from it.
    #[serde(default)]
    pub options: Vec<AgentOption>,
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

/// One file of a Work's, for a person to see or save on the device in their hand: one it
/// handed over, or one that was attached to what was said in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedFile {
    pub name: String,
    #[serde(default)]
    pub bytes: u64,
    /// What stands before its name in its address, after what the host said the addresses
    /// begin with: nothing for a file handed over, and for an attached one the folder the
    /// host keeps it in, since two attached files may share a name.
    #[serde(default)]
    pub at: String,
    /// Where it is on the host, for a folder that was attached where it is. The host keeps no
    /// copy of such a one, so it is listed and cannot be fetched.
    #[serde(default)]
    pub place: String,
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
