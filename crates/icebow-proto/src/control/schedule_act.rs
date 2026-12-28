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
    /// What the session is asked to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// `HH:MM` once a day, or `:MM` every hour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}
