//! What one computer's agent asks of another (`docs/across-hosts.md`, "Errands"): the
//! computers a host can ask, and where something it asked of one stands.

use serde::{Deserialize, Serialize};

use crate::id::HostId;

/// Another computer a host is paired with, which its agents can ask to do work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    /// Who it is on the link.
    pub id: HostId,
    /// What its owner calls it.
    pub name: String,
    /// Whether this host's agents ask it with no word to the person first: their owner said
    /// so, and can take it back.
    #[serde(default)]
    pub unasked: bool,
    /// Where it was last reached, for a device of this host to be introduced to it
    /// (`hosts.introduce`) and to reach it then.
    #[serde(default)]
    pub reach: Vec<String>,
}

/// Where an errand stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrandState {
    /// The person is being asked whether the other computer may be asked. Nothing was sent.
    Asking,
    /// The other computer is being reached.
    Reaching,
    /// Its agent is working on it.
    Working,
    /// Its agent waits for a person to allow something there.
    NeedsYou,
    /// It finished.
    Done,
    /// The person said no, or the session that asked ended before they answered. Nothing was sent.
    Refused,
    /// It came to nothing: the computer was not reached, or its session stopped.
    Failed,
    /// A state this build does not know.
    #[serde(other)]
    Unknown,
}

impl ErrandState {
    /// Whether nothing more will come of the errand.
    pub fn is_over(self) -> bool {
        matches!(self, ErrandState::Done | ErrandState::Refused | ErrandState::Failed)
    }
}

/// Something a session's agent asked another computer to do, as it stands now: the answer to
/// `errands.ask` and `errands.wait`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Errand {
    /// What it is waited for by.
    pub id: String,
    /// The computer that was asked, by its name.
    pub computer: String,
    pub state: ErrandState,
    /// One sentence: what that computer's session says now, or why this came to nothing.
    #[serde(default)]
    pub says: String,
    /// What that computer's agent said when it finished, in full.
    #[serde(default)]
    pub answer: Option<String>,
    /// The files it handed over, where they now are on the computer that asked.
    #[serde(default)]
    pub files: Vec<String>,
}
