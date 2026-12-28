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
