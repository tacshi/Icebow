use serde::{Deserialize, Serialize};

use crate::{Project, SessionId, SessionSummary, id::HostId};

pub const THIS_COMPUTER: &str = "here";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub id: HostId,
    pub name: String,
    #[serde(default)]
    pub unasked: bool,
    #[serde(default)]
    pub reach: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrandState {
    Asking,
    Reaching,
    Working,
    NeedsYou,
    Done,
    Refused,
    Failed,
    #[serde(other)]
    Unknown,
}

impl ErrandState {
    pub fn is_over(self) -> bool {
        matches!(self, ErrandState::Done | ErrandState::Refused | ErrandState::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Errand {
    pub id: String,
    pub computer: String,
    #[serde(default)]
    pub session: Option<SessionId>,
    pub state: ErrandState,
    #[serde(default)]
    pub says: String,
    #[serde(default)]
    pub answer: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Described {
    pub name: String,
    #[serde(default)]
    pub here: bool,
    #[serde(default)]
    pub unreached: Option<String>,
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub usual: Option<String>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub sessions: Vec<SessionSummary>,
}
