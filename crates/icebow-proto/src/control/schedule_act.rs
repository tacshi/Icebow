//! What an agent does to the schedules of a computer.

use serde::{Deserialize, Serialize};

/// One thing done to a schedule. The person is asked before any of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ScheduleAct {
    Create(ScheduleWords),
    /// Changes what `words` says, and leaves the rest as it is.
    Update {
        id: String,
        #[serde(flatten)]
        words: ScheduleWords,
    },
    Remove {
        id: String,
    },
    /// Begins its session now, once more than its times say.
    Start {
        id: String,
    },
}

/// A schedule as an agent words it, for the computer it is on to make sense of. What is left out
/// is as it was, or as a new one has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleWords {
    /// Optional short display label. Empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// What the session is asked to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// `HH:MM` once a day, or `:MM` every hour (or every `every_hours`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
    /// One-shot host-local date and time, e.g. `"2026-12-30 02:00"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once: Option<String>,
    /// Hour interval (`2..=12`) for hourly schedules; `1` resets to every hour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_hours: Option<u8>,
    /// Active hours window for hourly/interval schedules, e.g. `"09:00-18:00"`. Empty clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub between: Option<String>,
    /// Names of days, as `mon`. Empty is every day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<Vec<String>>,
    /// A project's name, path or id. Empty is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// `new` for a worktree of each session's own, or `share`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// An agent's name or id. Empty is the computer's usual one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Model name or value for the chosen `agent`. Empty resets to default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Reasoning/effort name or value for the chosen `agent`. Empty resets to default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Pre-flight gate mode: `"always"`, `"new_commits"`, or `"command"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_if: Option<String>,
    /// Shell command for `only_if: "command"` (exit 0 runs, 1 skips, other fails).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_command: Option<String>,
    /// Skip when the host is running on battery power.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_ac_power: Option<bool>,
    /// Skip a missed run if more than this many minutes late; `0` runs on wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_if_late_mins: Option<u16>,
    /// Overlap handling: `"skip"` (default) or `"cancel_previous"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_overlap: Option<String>,
    /// Hard runtime/waiting cap in minutes for unattended runs; `0` clears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mins: Option<u16>,
    /// Stay quiet and archive automatically when the agent reports all clear.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_when_clear: Option<bool>,
    /// Context carried between runs: `"fresh"` (default) or `"last_summary"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}
