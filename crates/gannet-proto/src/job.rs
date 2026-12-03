use serde::{Deserialize, Serialize};

use crate::{ErrandState, HandedFile};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub String);

/// Which shell executes a remote job command on the target host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobShell {
    /// Target host's default shell (`sh -c` on Unix, PowerShell on Windows).
    #[default]
    Default,
    Powershell,
    Cmd,
    Sh,
}

/// How source code is prepared on the target host before running a job.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobSync {
    /// Run in the target folder as-is without transferring source code.
    #[default]
    None,
    /// Unpack an uploaded `git bundle` (and optional binary `git diff` patch) into
    /// a fresh clone or warm detached worktree on the target host.
    GitBundle {
        bundle_id: String,
        bundle_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch_name: Option<String>,
        head: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Done,
    Failed,
    Stopped,
    #[serde(other)]
    Unknown,
}

/// Status of an agentless job running on a target host (`jobs.status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobStatus {
    pub id: JobId,
    pub state: JobState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub tail: String,
    #[serde(default)]
    pub cut: bool,
    #[serde(default)]
    pub files: Vec<HandedFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
    fn job_sync_round_trips_none_and_git_bundle() {
        let none = JobSync::None;
        let wire = serde_json::to_value(&none).unwrap();
        assert_eq!(wire["kind"], "none");
        assert_eq!(serde_json::from_value::<JobSync>(wire).unwrap(), none);

        let bundle = JobSync::GitBundle {
            bundle_id: "0123456789abcdef".into(),
            bundle_name: "repo.bundle".into(),
            patch_id: Some("fedcba9876543210".into()),
            patch_name: Some("changes.patch".into()),
            head: "abc1234".into(),
        };
        let wire = serde_json::to_value(&bundle).unwrap();
        assert_eq!(wire["kind"], "git_bundle");
        assert_eq!(wire["bundle_id"], "0123456789abcdef");
        assert_eq!(serde_json::from_value::<JobSync>(wire).unwrap(), bundle);
    }

    #[test]
    fn job_status_reads_minimal_and_unknown_state_cleanly() {
        let minimal = r#"{"id":"j1","state":"future_state"}"#;
        let status: JobStatus = serde_json::from_str(minimal).unwrap();
        assert_eq!(status.id, JobId("j1".into()));
        assert_eq!(status.state, JobState::Unknown);
        assert_eq!(status.exit_code, None);
        assert!(status.files.is_empty());
    }

    #[test]
    fn remote_job_round_trips_with_artifacts_and_exit_code() {
        let job = RemoteJob {
            id: "j1".into(),
            computer: "MacBook Pro".into(),
            job: Some(JobId("r7".into())),
            state: ErrandState::Done,
            exit_code: Some(0),
            says: "Finished with exit code 0".into(),
            tail: "Built Gannet-1.0.dmg\n".into(),
            cut: false,
            files: vec!["C:\\Users\\me\\.gannet\\received\\w1\\Gannet-1.0.dmg".into()],
        };
        let wire = serde_json::to_value(&job).unwrap();
        assert_eq!(serde_json::from_value::<RemoteJob>(wire).unwrap(), job);
    }
}
