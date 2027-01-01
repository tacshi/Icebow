mod job;

use serde::{Deserialize, Serialize};

pub use job::{JobId, JobShell, JobState, JobStatus, JobSummary, JobSync};

use crate::{
    id::{HostId, SessionId},
    session::{Project, SessionSummary},
    settings::{AgentOption, AgentQuota, AgentTeamAccess, KeepAwake, MachineInfo},
};

pub const THIS_COMPUTER: &str = "here";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    pub id: HostId,
    pub name: String,
    #[serde(default)]
    pub unasked: bool,
    /// Whether leads move teammates there without asking the person first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moves_unasked: bool,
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartMode {
    /// Joins this session's team, reports back on the board, and returns its reply.
    #[default]
    Teammate,
    /// Its own top-level session, not in this team; returns once started.
    Standalone,
    /// Its own top-level session leading a new team; returns once started.
    NewTeam,
}

impl StartMode {
    pub fn is_detached(self) -> bool {
        !matches!(self, Self::Teammate)
    }

    pub fn is_new_team(self) -> bool {
        matches!(self, Self::NewTeam)
    }

    pub fn is_default(&self) -> bool {
        matches!(self, Self::Teammate)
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
    #[serde(default, skip_serializing_if = "StartMode::is_default")]
    pub mode: StartMode,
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
    #[serde(default, skip_serializing_if = "AgentTeamAccess::is_default")]
    pub team_access: AgentTeamAccess,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

/// Delegation-relevant operational configuration reported for a computer by `list_computers`.
/// Intentionally omits network identifiers, proxies, credentials, and user instruction text.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DescribedConfig {
    /// Whether agents on the asking computer can start sessions or run commands on this computer
    /// without prompting the person first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_allow: bool,
    /// When `auto_allow` is on, whether non-default model/option requests still pause for review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errand_defaults_only: bool,
    /// When `auto_allow` is on, whether each new session still waits for the person to pick its
    /// provider and model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub errand_pick: bool,
    /// Host keep-awake policy (`off`, `while_busy`, `always`).
    #[serde(default)]
    pub keep_awake: KeepAwake,
    /// Whether paired devices may tunnel localhost ports (e.g. dev servers) on this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_tunnels: bool,
    /// Whether Guardian auto-review is enabled on this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guardian: bool,
    /// Whether paused sessions automatically fail over to another healthy agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_failover: bool,
    /// Whether new sessions use automatic resource-aware agent routing (`AGENT_AUTO`) rather than a
    /// pinned default provider.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_agent: bool,
    /// Enabled host plugin names installed on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
}

/// Coarse OS-reported memory pressure tier, when the OS exposes one directly (e.g. macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPressure {
    Normal,
    Warn,
    Critical,
    #[serde(other)]
    Unknown,
}

/// Live utilization snapshot for one discrete GPU.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GpuUtilization {
    /// Core compute utilization percentage (0..=100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub util_pct: Option<u8>,
    /// Free device memory in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_free_mb: Option<u64>,
    /// Total device memory in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_total_mb: Option<u64>,
}

/// Point-in-time aggregate host resource utilization reported on [`Described`] (never persisted in
/// `HostSettings` or cached for offline peers). Intentionally excludes process lists, PIDs, paths,
/// and network identifiers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MachineResources {
    /// Unix timestamp (ms) when this snapshot was sampled.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub sampled_ms: u64,
    /// Aggregate host CPU utilization percentage (0..=100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_used_pct: Option<u8>,
    /// 1-minute OS load average scaled by 100 (e.g. `240` = `2.40`), on Unix hosts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_avg_1m_x100: Option<u32>,
    /// Available (free + reclaimable) physical RAM in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_avail_mb: Option<u64>,
    /// Coarse OS memory pressure level, when natively reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_pressure: Option<MemoryPressure>,
    /// Free disk space in MiB on the host's primary volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_avail_mb: Option<u64>,
    /// Live utilization for detected discrete GPUs (when available, e.g. CUDA).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpus: Vec<GpuUtilization>,
    /// Whether the machine is currently running on battery power.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_battery: Option<bool>,
    /// Current battery charge percentage (0..=100), when equipped with a battery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_pct: Option<u8>,
}

impl MachineResources {
    pub fn is_empty(&self) -> bool {
        self.cpu_used_pct.is_none()
            && self.load_avg_1m_x100.is_none()
            && self.memory_avail_mb.is_none()
            && self.memory_pressure.is_none()
            && self.disk_avail_mb.is_none()
            && self.gpus.is_empty()
            && self.on_battery.is_none()
            && self.battery_pct.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Described {
    pub name: String,
    #[serde(default)]
    pub here: bool,
    #[serde(default)]
    pub unreached: Option<String>,
    /// Unix timestamp (ms) when an unreachable peer was last successfully surveyed, when cached.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_seen_ms: u64,
    #[serde(default)]
    pub system: String,
    #[serde(default, skip_serializing_if = "MachineInfo::is_empty")]
    pub machine: MachineInfo,
    /// Point-in-time live host resource snapshot (omitted for offline or older peers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<MachineResources>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<DescribedConfig>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_details: Vec<DescribedAgent>,
    #[serde(default)]
    pub runs_jobs: bool,
    /// Whether this computer advertises `Feature::Board` (Team boards and automatic reports).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_board: bool,
    #[serde(default)]
    pub usual: Option<String>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub sessions: Vec<SessionSummary>,
    /// Active agentless remote jobs (`run_on_computer`) currently running on this computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<JobSummary>,
    /// Enabled Rex servers configured on this computer (connected or reconnecting over built-in Tailscale).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rex_hosts: Vec<crate::RexHostStatus>,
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
    fn machine_resources_round_trip_and_backwards_compat() {
        let described = Described {
            name: "Studio".into(),
            here: true,
            resources: Some(MachineResources {
                sampled_ms: 1_700_000_000_000,
                cpu_used_pct: Some(37),
                load_avg_1m_x100: Some(245),
                memory_avail_mb: Some(48_000),
                memory_pressure: Some(MemoryPressure::Normal),
                disk_avail_mb: Some(250_000),
                gpus: vec![GpuUtilization {
                    util_pct: Some(64),
                    vram_free_mb: Some(14_000),
                    vram_total_mb: Some(24_576),
                }],
                on_battery: Some(false),
                battery_pct: Some(100),
            }),
            ..Described::default()
        };
        let wire = serde_json::to_value(&described).unwrap();
        assert_eq!(serde_json::from_value::<Described>(wire).unwrap(), described);

        // Older peers omitting `resources` deserialize cleanly as `None`.
        let legacy = serde_json::json!({ "name": "OldMac", "system": "macOS" });
        let parsed: Described = serde_json::from_value(legacy).unwrap();
        assert_eq!(parsed.resources, None);

        // Unknown future pressure level falls back gracefully.
        let future: MemoryPressure = serde_json::from_str("\"extreme\"").unwrap();
        assert_eq!(future, MemoryPressure::Unknown);
    }
}
