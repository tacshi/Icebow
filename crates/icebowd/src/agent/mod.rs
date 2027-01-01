mod acp;
mod browser;
mod catalog;
mod desktop;
mod dialect;
mod form;
mod out;
mod permits;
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

use icebow_proto::{AgentCommand, AgentOption, CompactMode, CompactionStatus, CompactionTrigger, Point, Request};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub(crate) use acp::{Probed, TerminalLogin, agent_peer_session, is_agent_peer_pid};
pub(crate) use browser::Browser;
pub(crate) use catalog::{
    Account, AgentPrefs, Agents, Login, QuotaOutcome, command_line, own_login, pins_release, routing, sdk_release,
};
pub use catalog::{KnownAgent, Listing, profiles};
pub(crate) use desktop::Desktop;
pub(crate) use dialect::{Dialect, memory};
pub(crate) use out::Out;
pub(crate) use permits::{
    always::Grant,
    guardian::{AmbiguousClassifier, ClassifierFuture, PluginClassifier, Verdict as GuardianVerdict},
};
pub(crate) use shape::{ALLOW_WHILE_PLANNING, DirectivePiece, UsageReport, cap_step_output, opening, split_directives};
pub(crate) use tasks::{Listed, live, printed};
pub use tool::serve_tools;
pub(crate) use tool::{
    ANON_CALL_PREFIX, FORGE_TOOLS, GITHUB_TOOLS, LONGEST_WAIT, READ_PLUGIN_SKILL, REMOTE_JOB_TOOLS, REX_TOOLS,
    SIDECAR_ONLY_TOOLS, WatchKind, format_elapsed, load_now, sync_plugin_tool_policies, told_dev_server_started,
    waits_for,
};

/// How long an agent told to stop has to end its turn by itself.
pub(crate) const CANCEL_GRACE: Duration = Duration::from_secs(10);

/// Whether `asked` begins with a `/` command, which an agent runs only when nothing comes before it.
/// A path (`/usr/bin`) is not one.
pub(crate) fn is_command(asked: &str) -> bool {
    let Some(typed) = asked.trim_start().strip_prefix('/') else { return false };
    let name = typed.split(char::is_whitespace).next().unwrap_or_default();
    name.starts_with(|first: char| first.is_ascii_alphabetic())
        && name.chars().all(|letter| letter.is_alphanumeric() || matches!(letter, '-' | '_' | ':' | '.'))
}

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
    env: &BTreeMap<String, String>,
    session: &str,
    cursor: Option<&str>,
) -> anyhow::Result<String> {
    acp::fork(command, folder, env, session, cursor).await
}

/// Whether the agent can work now: what keeps it from working when something does.
pub(crate) async fn works(
    command: &[String],
    folder: &std::path::Path,
    env: &BTreeMap<String, String>,
) -> anyhow::Result<Option<(Out, String)>> {
    acp::works(command, folder, env).await
}

pub(crate) async fn probe(
    command: &[String],
    folder: &std::path::Path,
    env: &BTreeMap<String, String>,
) -> anyhow::Result<Probed> {
    acp::probe(command, folder, env).await
}

/// What came before in a session, for an agent that opens a session of its own afresh in it:
/// the prior conversation in words, and any files attached to those prior turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Before {
    pub text: String,
    pub files: Vec<PathBuf>,
    /// Whether the agent's session, though not opened afresh now, was never told it.
    pub waits: bool,
}

/// The projects of a session, each by its folder, and those its agent knows of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Projects {
    pub now: Vec<PathBuf>,
    /// Those the agent's session was last told of, when it is taken up again.
    pub told: Vec<PathBuf>,
    /// What an agent is told while there are none; empty when that is nothing.
    pub without: String,
}

#[derive(Debug, Default)]
struct WordsInner {
    text: String,
    /// Candidate inline directive prefix held across chunks so it never flashes in live prose,
    /// yet is always flushed back into `text` if the turn is interrupted, steered, or ended.
    pending: String,
    generation: u64,
}

/// Words the agent has streamed in its current turn and not yet committed as a note or answer.
/// Shared with the session host so a mid-turn message can commit those words before itself.
#[derive(Debug, Clone, Default)]
pub(crate) struct Words(Arc<Mutex<WordsInner>>);

impl Words {
    pub(crate) fn push(&self, text: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).text.push_str(text);
    }

    /// Takes the currently buffered partial directive prefix along with `(generation, ends_non_ws)`
    /// so the streaming scanner stays synchronized even if the host externally took or cleared `Words`.
    pub(crate) fn begin_chunk(&self) -> (String, u64, bool) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = std::mem::take(&mut guard.pending);
        let ends_non_ws = guard.text.chars().next_back().is_some_and(|c| !c.is_whitespace());
        (pending, guard.generation, ends_non_ws)
    }

    pub(crate) fn set_pending(&self, pending: String) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pending = pending;
    }

    pub(crate) fn pending_starts_with(&self, prefix: &str) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).pending.starts_with(prefix)
    }

    /// Commits and clears only the confirmed prose before an inline directive step, preserving any
    /// remaining candidate prefix state in the caller.
    pub(crate) fn take_committed(&self) -> Option<String> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let said = std::mem::take(&mut guard.text);
        let trimmed = said.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Flushes any pending candidate prefix back into the committed prose and takes the whole
    /// message, ensuring no text is ever dropped on a tool call, mid-turn steer, or turn end.
    pub(crate) fn take(&self) -> Option<String> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pending = std::mem::take(&mut guard.pending);
        let mut said = std::mem::take(&mut guard.text);
        said.push_str(&pending);
        guard.generation = guard.generation.wrapping_add(1);
        let trimmed = said.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Confirmed prose for live streaming (`Did::Saying`), excluding any incomplete directive prefix.
    pub(crate) fn snapshot(&self) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let trimmed = guard.text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    /// Whether [`Self::snapshot`] gives any, without a copy of them all.
    pub(crate) fn has_prose(&self) -> bool {
        !self.0.lock().unwrap_or_else(|e| e.into_inner()).text.trim_start().is_empty()
    }

    /// Full accumulated text including any pending incomplete prefix (for end-of-turn checks).
    pub(crate) fn snapshot_all(&self) -> Option<String> {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if guard.pending.is_empty() {
            let trimmed = guard.text.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
        let mut all = String::with_capacity(guard.text.len() + guard.pending.len());
        all.push_str(&guard.text);
        all.push_str(&guard.pending);
        let trimmed = all.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    pub(crate) fn clear(&self) {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.text.clear();
        guard.pending.clear();
        guard.generation = guard.generation.wrapping_add(1);
    }
}

/// Whether another session is working in any of these folders.
type FoldersInUse = dyn Fn(&[PathBuf]) -> bool + Send + Sync;

/// Checks whether another local session (such as a local sidecar's parent) is currently running in
/// an overlapping workspace folder, so mutating actions escalate to an explicit approval prompt
/// instead of auto-approving silently.
#[derive(Clone)]
pub(crate) struct WorkspaceConflictCheck(pub Arc<FoldersInUse>);

impl std::fmt::Debug for WorkspaceConflictCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkspaceConflictCheck(..)")
    }
}

#[derive(Clone)]
pub(crate) struct InstructionSource(pub Arc<dyn Fn() -> icebow_proto::ProviderInstructions + Send + Sync>);

impl InstructionSource {
    pub fn read(&self) -> icebow_proto::ProviderInstructions {
        (self.0)()
    }
}

impl std::fmt::Debug for InstructionSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("InstructionSource(..)")
    }
}

#[cfg(test)]
impl Default for InstructionSource {
    fn default() -> Self {
        Self(Arc::new(Default::default))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Start {
    /// Owning Icebow session ID (used to authenticate local MCP calls from this agent's process tree).
    pub session: Option<icebow_proto::SessionId>,
    pub folders: Vec<PathBuf>,
    pub agent_session: Option<String>,
    pub outbox: PathBuf,
    pub inbox: PathBuf,
    pub attached: PathBuf,
    pub tool: Option<Vec<String>>,
    /// What the person let the agent run without asking, for the rest of the session: the words
    /// each such command starts with.
    pub allowed: Vec<Vec<String>>,
    pub browser: Option<Browser>,
    /// The session's `agent-desktop` scope, when `agent-desktop` is installed: the agent is
    /// started with a session-isolated snapshot namespace and told to prioritise it.
    pub desktop: Option<Desktop>,
    /// What Icebow tells the agent after its own system prompt.
    pub told: String,
    /// The session's projects as the agent started, which `told` goes by.
    pub projects: Projects,
    pub instructions: InstructionSource,
    /// What came before in the session, for an agent that opens a session of its own afresh in it:
    /// told before what the person says first.
    pub before: Option<Before>,
    /// Whether Guardian auto-review approves low-risk local commands and workspace edits.
    pub guardian: bool,
    /// When true, Icebow deterministically enforces read-only mode at the ACP permission layer.
    pub read_only: bool,
    /// Extra environment variables injected into the agent process (e.g. from an Agent Profile).
    pub env: BTreeMap<String, String>,
    /// Icebow MCP tool names hidden and blocked for this session (e.g. from an Agent Profile).
    pub disabled_tools: Vec<String>,
    /// Optional plugin-backed classifier for Guardian Layer 3 (`Ambiguous`) tool calls.
    pub classifier: Option<PluginClassifier>,
    /// Optional conflict check for local sidecars sharing a workspace with their parent session.
    pub workspace_conflict: Option<WorkspaceConflictCheck>,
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
        origin_meta: Option<Box<serde_json::Value>>,
    },
    Choose(Vec<(String, String)>),
    Steer {
        turn: u64,
        text: String,
        files: Vec<PathBuf>,
    },
    Stop,
    /// Updates the session's workspace folders (e.g., adding or removing an extra in-place context
    /// repository during an open session).
    Folders {
        folders: Vec<PathBuf>,
        /// Those of them that are projects.
        projects: Vec<PathBuf>,
    },
    /// Updates whether Icebow enforces deterministic read-only mode at the ACP permission layer.
    SetReadOnly(bool),
    Answer {
        request: String,
        choice: String,
    },
    /// The person's answers to the questions the agent asked as `request`.
    Reply {
        request: String,
        answers: Vec<icebow_proto::QuestionAnswer>,
    },
    StopTask(String),
    /// Whether a command Icebow is to run for the agent runs without a word from the person.
    Review(HostCommand, ReviewTo),
    /// The person let the agent run more without asking, on a card of Icebow's own.
    Allow(Grant),
    Rewind {
        turn: u64,
        operation: u64,
        cursor: String,
        /// The projects the agent had been told of by then, when that is known.
        told: Option<Vec<PathBuf>>,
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

/// A command Icebow runs itself for an agent, as a background watch or a dev server. The agent only
/// calls a tool of Icebow's then, which it need not ask about, so its runner is asked instead what
/// holds for the command: the same as for one the agent would run in a shell of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HostCommand {
    pub line: String,
    /// Where it runs, which is inside the session's workspace.
    pub folder: PathBuf,
    /// Whether it is a dev server, which may be run where the same line in a shell is asked about.
    pub serves: bool,
}

/// What holds for a [`HostCommand`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reviewed {
    /// It runs without a word from the person.
    Runs,
    /// The person's reviewer turned it down, for this reason.
    Refused(String),
    /// The person is asked, and may allow this from then on, when there is something to allow.
    Asks(Option<Grant>),
}

/// Where a runner's word on a [`HostCommand`] goes.
#[derive(Debug, Clone)]
pub(crate) struct ReviewTo(UnboundedSender<Reviewed>);

impl PartialEq for ReviewTo {
    fn eq(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }
}

impl Eq for ReviewTo {}

impl ReviewTo {
    pub(crate) fn new() -> (Self, UnboundedReceiver<Reviewed>) {
        let (to, said) = unbounded_channel();
        (Self(to), said)
    }

    pub(crate) fn say(&self, reviewed: Reviewed) {
        let _ = self.0.send(reviewed);
    }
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
    /// The tool call that gave it.
    pub of: Option<String>,
    /// The host read it from a linked file the call did not open itself, so it is kept only when
    /// that file is in one of the session's folders.
    pub confined: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    Step {
        text: String,
        detail: Option<icebow_proto::StepDetail>,
        /// True when this updates an already-emitted step (e.g. command finished with output).
        update: bool,
    },
    Moment(String),
    Said(String),
    Picture(Picture),
    Todos(Vec<icebow_proto::Todo>),
    /// A plan the agent wrote for the person to review, kept in the conversation as written.
    Proposal(String),
    /// The agent's turn ended on a plan it asked, in words only, to have approved while it planned:
    /// the person is asked as an agent that asks would ask them. A yes is a value of `option`, the
    /// agent's mode, to set before it is told to go ahead.
    Planned {
        request: icebow_proto::Request,
        option: String,
    },
    AgentSession(String),
    /// Whether the agent's session is still to be told what came before.
    BeforeWaits(bool),
    /// The agent now knows of these projects, by their folders: from the start of its session when it
    /// opened that `afresh`, or else from the words it was just sent.
    ToldProjects {
        folders: Vec<PathBuf>,
        afresh: bool,
    },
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
    /// What it reported of its context window, its cost and its tokens.
    Used(UsageReport),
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
    /// The person opted into permanently auto-allowing an Icebow plugin MCP tool across sessions.
    AllowPluginTool {
        plugin: String,
        tool: String,
    },
    /// The agent heard that the person allows all it asks while it plans, so it asks none of that from
    /// here on. What it asked just before may still wait for the person.
    AllowedWhilePlanning,
    /// The person approved a `preview_act` `eval` request at the ACP permission prompt.
    ApprovedPreviewEval,
    Next(Option<String>),
    Saying(String),
    Busy(Option<String>),
    /// Throttled liveness signal emitted while an active turn receives substantive ACP updates
    /// (such as streaming tool output or thought chunks) that do not otherwise emit a `Did`.
    Heartbeat,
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
    Failed {
        why: String,
        retryable: bool,
    },
}

impl Did {
    /// Whether the agent is at work as it says this, so that the files may have changed. Much of the
    /// rest comes once its turn is over, as what it offers to be asked next does: the files may be
    /// the person's to change by then.
    pub(crate) fn is_work(&self) -> bool {
        !matches!(
            self,
            Self::Saying(_)
                | Self::AgentSession(_)
                | Self::BeforeWaits(_)
                | Self::ToldProjects { .. }
                | Self::Named(_)
                | Self::Offers(_)
                | Self::Switched { .. }
                | Self::Commands(_)
                | Self::Used(_)
                | Self::Compaction(_)
                | Self::Allowed(_)
                | Self::AllowPluginTool { .. }
                | Self::ApprovedPreviewEval
                | Self::Next(_)
                | Self::Steers(_)
                | Self::Point { .. }
                | Self::Replayed(_)
                | Self::Forks(_)
                | Self::Rewound { .. }
        )
    }
}
