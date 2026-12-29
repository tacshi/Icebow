use serde::{Deserialize, Serialize};

use crate::{Seq, SessionId};

/// Where words were found in what was said in a session: the latest message that has them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMatch {
    pub session: SessionId,
    /// Its place in the conversation: 0 for what the session was asked first, which is before them all.
    pub seq: Seq,
    pub at_ms: u64,
    /// The person said it, rather than an agent.
    #[serde(default)]
    pub by_person: bool,
    /// The message around the words, on one line.
    pub excerpt: String,
}

/// What an agent looks for in earlier sessions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "look", rename_all = "snake_case")]
pub enum PastLook {
    /// The sessions something is found in, of the asking session's own projects unless another is named.
    Find {
        seek: PastSeek,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<String>,
        /// Only what was from this day on, as `YYYY-MM-DD`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    /// What was said in the session `of` around the place `at`, or last in it.
    Read {
        of: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
}

/// What earlier sessions are looked through for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PastSeek {
    /// Words said in one message.
    Said(String),
    /// Words in a step that failed; none for any failure.
    Failed(String),
    /// A file that was changed, by its path in the repository or in full.
    Changed(String),
}
