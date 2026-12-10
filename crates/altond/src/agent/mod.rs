mod acp;
mod always;
mod browser;
mod catalog;
mod desktop;
mod dialect;
mod form;
mod guardian;
mod out;
mod ran;
mod shape;
mod stand_in;
mod tasks;
mod tool;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use alton_proto::{
    AgentCommand, AgentOption, CompactMode, CompactionStatus, CompactionTrigger, ContextUsage, Point, Request,
};
use tokio::sync::mpsc::UnboundedReceiver;

pub(crate) use acp::{Probed, TerminalLogin};
pub(crate) use browser::Browser;
pub(crate) use catalog::{Account, AgentPrefs, Agents, Login, command_line, own_login, parse_rfc3339_ms};
pub use catalog::{KnownAgent, Listing, profiles};
pub(crate) use desktop::Desktop;
pub(crate) use dialect::Dialect;
pub(crate) use guardian::{
    AmbiguousClassifier, ClassifierFuture, PluginClassifier, Verdict as GuardianVerdict, is_safe_dev_server_command,
};
pub(crate) use out::Out;
pub(crate) use shape::{ALLOW_WHILE_PLANNING, opening};
pub(crate) use tasks::{Listed, live, printed};
pub use tool::serve_tools;
pub(crate) use tool::{GITHUB_TOOLS, REMOTE_JOB_TOOLS, sync_plugin_tool_policies};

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

pub(crate) async fn fork(
    command: &[String],
    folder: &std::path::Path,
    session: &str,
    cursor: Option<&str>,
) -> anyhow::Result<String> {
    acp::fork(command, folder, session, cursor).await
}

/// Whether the agent can work now: what keeps it from working when something does.
pub(crate) async fn works(command: &[String], folder: &std::path::Path) -> anyhow::Result<Option<(Out, String)>> {
    acp::works(command, folder).await
}

pub(crate) async fn probe(command: &[String], folder: &std::path::Path) -> anyhow::Result<Probed> {
    acp::probe(command, folder).await
}

/// What came before in a session, for an agent that opens a session of its own afresh in it:
/// the prior conversation in words, and any files attached to those prior turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Before {
    pub text: String,
    pub files: Vec<PathBuf>,
}

/// Words the agent has streamed in its current turn and not yet committed as a note or answer.
/// Shared with the session host so a mid-turn message can commit those words before itself.
#[derive(Debug, Clone, Default)]
pub(crate) struct Words(Arc<Mutex<String>>);

impl Words {
    pub(crate) fn push(&self, text: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push_str(text);
    }

    pub(crate) fn take(&self) -> Option<String> {
        let said = std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner()));
        let trimmed = said.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    pub(crate) fn snapshot(&self) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let trimmed = guard.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    pub(crate) fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Start {
    pub folders: Vec<PathBuf>,
    pub agent_session: Option<String>,
    pub outbox: PathBuf,
    pub inbox: PathBuf,
    pub attached: PathBuf,
    pub tool: Option<Vec<String>>,
    /// What the person let the agent run without asking, for the rest of the session: the words
    /// each such command starts with.
    pub allowed: Vec<Vec<String>>,
    /// The session's own browsers, when agent-browser is installed: the agent is started with what
    /// keeps them its own, and told it has them.
    pub browser: Option<Browser>,
    /// The session's `agent-desktop` scope, when `agent-desktop` is installed: the agent is
    /// started with a session-isolated snapshot namespace and told to prioritise it.
    pub desktop: Option<Desktop>,
    /// What Alton tells the agent after its own system prompt.
    pub told: String,
    /// What came before in the session, for an agent that opens a session of its own afresh in it:
    /// told before what the person says first.
    pub before: Option<Before>,
    /// Whether Guardian auto-review approves low-risk local commands and workspace edits.
    pub guardian: bool,
    /// When true, Alton deterministically enforces read-only mode at the ACP permission layer.
    pub read_only: bool,
    /// Extra environment variables injected into the agent process (e.g. from an Agent Profile).
    pub env: BTreeMap<String, String>,
    /// Alton MCP tool names hidden and blocked for this session (e.g. from an Agent Profile).
    pub disabled_tools: Vec<String>,
    /// Optional plugin-backed classifier for Guardian Layer 3 (`Ambiguous`) tool calls.
    pub classifier: Option<PluginClassifier>,
    /// Shared buffer of the agent's uncommitted words in the current turn.
    pub words: Words,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    Turn {
        turn: u64,
        of: Option<u64>,
        text: String,
        files: Vec<PathBuf>,
        chosen: Vec<(String, String)>,
        origin_plugin: Option<String>,
    },
    Choose(Vec<(String, String)>),
    Steer {
        turn: u64,
        text: String,
        files: Vec<PathBuf>,
    },
    Stop,
    Answer {
        request: String,
        choice: String,
    },
    /// The person's answers to the questions the agent asked as `request`.
    Reply {
        request: String,
        answers: Vec<alton_proto::QuestionAnswer>,
    },
    StopTask(String),
    Rewind {
        turn: u64,
        operation: u64,
        cursor: String,
    },
    Compact {
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        mode: CompactMode,
        chosen: Vec<(String, String)>,
    },
    Ours {
        call: String,
        busy: String,
    },
}

/// Structured compaction lifecycle update emitted by an ACP agent or host-driven handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompactionEvent {
    pub id: String,
    pub status: CompactionStatus,
    pub trigger: CompactionTrigger,
    pub summary: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picture {
    pub kind: String,
    pub bytes: Vec<u8>,
    pub read: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    Step {
        text: String,
        detail: Option<alton_proto::StepDetail>,
        /// True when this updates an already-emitted step (e.g. command finished with output).
        update: bool,
    },
    Moment(String),
    Said(String),
    Picture(Picture),
    Todos(Vec<alton_proto::Todo>),
    /// A plan the agent wrote for the person to review, kept in the conversation as written.
    Proposal(String),
    /// The agent's turn ended on a plan it asked, in words only, to have approved while it planned:
    /// the person is asked as an agent that asks would ask them. A yes is a value of `option`, the
    /// agent's mode, to set before it is told to go ahead.
    Planned {
        request: alton_proto::Request,
        option: String,
    },
    AgentSession(String),
    Named(String),
    Finished(String),
    Offers(Vec<AgentOption>),
    /// The agent changed one of its options itself, as Claude leaves plan mode for the mode the
    /// person approved its plan with: the session has that value from now on.
    Switched {
        option: String,
        value: String,
    },
    Commands(Vec<AgentCommand>),
    /// Latest context window utilization reported via ACP `usage_update`.
    ContextUsage(ContextUsage),
    /// Structured compaction lifecycle transition (`in_progress`, `completed`, `failed`, `cancelled`).
    Compaction(CompactionEvent),
    /// A `sessions.compact` request finished; when `handoff` is true, the host clears `agent_session`
    /// so the next turn opens a fresh ACP session seeded with the summary.
    CompactionDone {
        handoff: bool,
    },
    Asked(Request),
    /// The person let the agent run more without asking, for the rest of the session: all it may
    /// run so now, by the words each such command starts with.
    Allowed(Vec<Vec<String>>),
    /// The person approved a `preview_act` `eval` request at the ACP permission prompt.
    ApprovedPreviewEval,
    Next(Option<String>),
    Saying(String),
    Busy(Option<String>),
    Steers(bool),
    Tasks(Vec<Listed>),
    Woke(String),
    Ran(String),
    Point {
        of: u64,
        point: Point,
    },
    Replayed(Vec<(String, Point)>),
    Forks(bool),
    Rewound {
        operation: u64,
        outcome: Result<(), String>,
    },
    Stopped,
    /// The agent cannot work on this computer, as it said in `said`: the session waits for it.
    Out {
        out: Out,
        said: String,
    },
    Failed(String),
}
