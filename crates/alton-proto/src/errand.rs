use serde::{Deserialize, Serialize};

use crate::{
    id::{HostId, SessionId},
    job::JobId,
    session::{Project, SessionSummary},
    settings::{AgentOption, AgentQuota, MachineInfo},
};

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
pub struct DescribedAgent {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub usual: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_in: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota: Option<AgentQuota>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<AgentOption>,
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
    #[serde(default, skip_serializing_if = "MachineInfo::is_empty")]
    pub machine: MachineInfo,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_details: Vec<DescribedAgent>,
    #[serde(default)]
    pub runs_jobs: bool,
    #[serde(default)]
    pub usual: Option<String>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub sessions: Vec<SessionSummary>,
}

/// Standing of a remote job errand orchestrated by the requesting host (`errands.run` / `errands.job_wait`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteJob {
    pub id: String,
    pub computer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<JobId>,
    pub state: ErrandState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub says: String,
    #[serde(default)]
    pub tail: String,
    #[serde(default)]
    pub cut: bool,
    #[serde(default)]
    pub files: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_job_round_trips_with_artifacts_and_exit_code() {
        let job = RemoteJob {
            id: "j1".into(),
            computer: "MacBook Pro".into(),
            job: Some(JobId("r7".into())),
            state: ErrandState::Done,
            exit_code: Some(0),
            says: "Finished with exit code 0".into(),
            tail: "Built Alton-1.0.dmg\n".into(),
            cut: false,
            files: vec!["C:\\Users\\me\\.alton\\received\\w1\\Alton-1.0.dmg".into()],
        };
        let wire = serde_json::to_value(&job).unwrap();
        assert_eq!(serde_json::from_value::<RemoteJob>(wire).unwrap(), job);
    }
}
