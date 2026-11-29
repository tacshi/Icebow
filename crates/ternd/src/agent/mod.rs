//! What the host asks of whatever works on a session, and what that reports back
//! (`docs/agent-adapter.md`). An agent knows nothing of the host: it says what it did, a thing
//! at a time, and the host decides what that becomes.
//!
//! Everything of an agent's is in here, behind that: the agents a host can start by name
//! (`known`) and the copies of them it installs itself (`install`), one reached over ACP
//! (`acp`) and how what it reports reads as steps (`shape`), the stand-in for a host that
//! has none (`stand_in`), and Tern's own tools, which an agent is given to call (`tool`).

mod acp;
mod install;
mod known;
mod shape;
mod stand_in;
mod tool;

use std::{path::PathBuf, time::Duration};

use tern_proto::{AgentCommand, AgentOption, Request};
use tokio::sync::mpsc::UnboundedReceiver;

pub(crate) use known::Agents;
pub(crate) use known::command_line;
pub use known::{KnownAgent, Listing};
pub(crate) use shape::opening;
pub use tool::serve_tools;

/// Takes a session's turns for as long as there is something to ask: the agent `command` starts,
/// which speaks ACP, or with no command a stand-in that takes `pace` over each step and does
/// nothing. It is told what the person says through `asks`, and reports through `did`, each
/// thing with the turn it is about.
pub(crate) async fn run(
    command: Option<Vec<String>>,
    pace: Duration,
    start: Start,
    asks: UnboundedReceiver<Ask>,
    did: impl Fn(u64, Did),
) {
    match command {
        Some(command) => acp::run(command, start, asks, did).await,
        None => stand_in::run(pace, asks, did).await,
    }
}

/// What the agent `command` starts lets its owner choose, and the commands it takes, as it says
/// when an agent session opens: it is started in `folder` for that alone, and stopped.
pub(crate) async fn probe(
    command: &[String],
    folder: &std::path::Path,
) -> anyhow::Result<(Vec<AgentOption>, Vec<AgentCommand>)> {
    acp::probe(command, folder).await
}

/// Where an agent works, and what it can pick up again.
#[derive(Debug, Clone)]
pub(crate) struct Start {
    /// The folders it may work in. It starts in the first.
    pub folders: Vec<PathBuf>,
    /// What an earlier agent of this session gave to continue the agent's own session by, if
    /// any.
    pub agent_session: Option<String>,
    /// The folder a file goes in to be handed to the person: the host offers what is there to
    /// every device of theirs.
    pub outbox: PathBuf,
    /// The folder where what another computer handed back arrives.
    pub inbox: PathBuf,
    /// The folder where the files a person attaches are kept.
    pub attached: PathBuf,
    /// The command that starts Tern's own tools for this agent, if it is given any: a
    /// program that speaks MCP on its standard input and output.
    pub tool: Option<Vec<String>>,
}

/// What the host asks of a session's agent, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Something the person said, and the files they attached to it, where each is on this
    /// host. `chosen` is what the host's owner chose for the agent's own options, each by its
    /// id and the value it is to be at for this turn. `turn` comes back with everything
    /// reported about it.
    Turn { turn: u64, text: String, files: Vec<PathBuf>, chosen: Vec<(String, String)> },
    /// Stop the turn that is running. The agent's session stays, for the next one.
    Stop,
    /// The person answered what the agent asked to be allowed, with one of its own choices.
    Answer { request: String, choice: String },
}

/// One thing an agent reports about a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    /// A step, as a sentence a person can read.
    Step(String),
    /// What it said on its way, before it went on working: its own words, in full.
    Said(String),
    /// What this agent's own session can be continued by, should this process go.
    AgentSession(String),
    /// The turn ended, and this is what the agent said last, in full.
    Finished(String),
    /// What it lets its owner choose for it, as it stands: said when the agent's session opens, and
    /// again whenever one of them changes.
    Offers(Vec<AgentOption>),
    /// The commands it takes, typed after a `/`: said when the agent's session opens, and again when
    /// they change.
    Commands(Vec<AgentCommand>),
    /// It asks to be allowed something, and waits. An `Ask::Answer` lets it go on.
    Asked(Request),
    /// After a turn ended: what the agent predicts the person will say next, in their words,
    /// or `None` to take back what it predicted.
    Next(Option<String>),
    /// What it is saying now, so far, as it writes: words it has not finished. A `Said` or
    /// `Finished` with the whole of them follows.
    Saying(String),
    /// The turn ended because it was stopped.
    Stopped,
    /// The agent cannot go on, and why, in words a person can act on. Nothing follows.
    Failed(String),
}
