//! What the host asks of whatever works on a Work, and what that reports back
//! (`docs/agent-adapter.md`). An agent knows nothing of the host: it says what it did, a thing
//! at a time, and the host decides what that becomes.

use std::path::PathBuf;

use mayfly_proto::Request;

/// Where an agent works, and what it can pick up again.
#[derive(Debug, Clone)]
pub(crate) struct Start {
    /// The folders it may work in. It starts in the first.
    pub folders: Vec<PathBuf>,
    /// What an earlier agent of this Work gave to continue its session by, if any.
    pub session: Option<String>,
}

/// What the host asks of a Work's agent, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Something the person said. `turn` comes back with everything reported about it.
    Turn { turn: u64, text: String },
    /// Stop the turn that is running. The session stays, for the next one.
    Stop,
    /// The person answered what the agent asked to be allowed, with one of its own choices.
    Answer { request: String, choice: String },
}

/// One thing an agent reports about a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    /// A step, as a sentence a person can read.
    Step(String),
    /// What this agent's session can be continued by, should this process go.
    Session(String),
    /// The turn ended, and this is what the agent said last, in full.
    Finished(String),
    /// It asks to be allowed something, and waits. An `Ask::Answer` lets it go on.
    Asked(Request),
    /// After a turn ended: what the agent predicts the person will say next, in their words,
    /// or `None` to take back what it predicted.
    Next(Option<String>),
    /// The turn ended because it was stopped.
    Stopped,
    /// The agent cannot go on, and why, in words a person can act on. Nothing follows.
    Failed(String),
}
