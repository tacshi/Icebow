use serde::{Deserialize, Serialize};

use crate::{
    git::{ForgeKind, GitHubLink, PrWatchState},
    id::{DeviceId, HostId, ProjectId, Seq, SessionId},
    settings::Chosen,
};

pub mod error;
pub mod moving;
pub mod notice;
pub mod plugin_message;
pub mod routing;
pub mod schedule_message;
pub mod sidecar;
pub mod team;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Running,
    Waiting,
    Done,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestDetail {
    pub label: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ErrandOffer {
    /// Target computer display name.
    #[serde(default)]
    pub computer: String,
    /// Whether the target is this computer.
    #[serde(default)]
    pub here: bool,
    /// Target folder display names (e.g. `["Icebow"]`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Resolved provider id (e.g. `"claude-agent-acp"`), when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    /// Resolved provider display name (e.g. `"Claude Code"`), when known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// Requested option overrides (model, reasoning effort, etc.).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<Chosen>,
    /// Display name of the model that will run (e.g. `"Opus 4.6"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_name: String,
    /// Display name of the reasoning/effort option, when set (e.g. `"High"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort_name: String,
    /// Host default model display name for this provider, when different from `model_name`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_model: String,
    /// Whether the agent requested a non-default model or option.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub non_default: bool,
    /// Optional quiet explanation of why this card paused even when auto-allow is on
    /// (e.g. low quota or non-default model under the "My defaults only" guardrail).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pause_reason: String,
    /// Enabled providers & cached options/quota on the target computer for inline swap before approval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<crate::AgentOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub what: Option<String>,
    /// In the order to offer them: the first that lets the agent go on is the one offered first.
    pub choices: Vec<Choice>,
    /// The plan, in Markdown, that the agent asks to have approved before it carries it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// What the agent asks the person to answer, by picking or in their own words: answered all at
    /// once, or skipped with the choice that declines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// Optional expandable detail sections (e.g. a proposed role's full system prompt), collapsed
    /// by default so the confirmation card stays scannable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<RequestDetail>,
    /// Optional structured errand launch proposal (provider, model, effort, quota, target agents)
    /// so the approval card can render an interactive spec strip with inline override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub errand: Option<ErrandOffer>,
    /// Optional external `http://` or `https://` URL (e.g. an MCP / Codex Apps URL-mode OAuth
    /// elicitation) that the person can open in their browser before continuing or declining.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// How the id of a request to unlock the computer begins. It goes by itself once that is unlocked.
pub const UNLOCK_REQUEST: &str = "unlock-";

impl Request {
    /// Whether it asks the person to unlock the computer the session is on.
    pub fn asks_to_unlock(&self) -> bool {
        self.id.starts_with(UNLOCK_REQUEST)
    }

    /// Whether its title says only that the agent asks, and not what for, as when the agent gave no
    /// reason: `what` then says more.
    pub fn is_titled_in_general(&self) -> bool {
        let title = self.title.trim();
        title.is_empty()
            || title == "It asks to be allowed this."
            || title == "It has a plan for you to approve."
            || title == "Please answer the following questions."
            || (title.starts_with("It asks you ") && title.ends_with(" things."))
    }
}

/// One thing the agent asks the person.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub text: String,
    /// A word or two that names it, as "Database".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    /// What can be picked; with none, the answer is written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<crate::OptionChoice>,
    /// Whether more than one option can be picked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub many: bool,
    /// Whether an answer of the person's own can be written beside or instead of a pick.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numeric: Option<Numeric>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Numeric {
    Integer,
    Number,
}

impl Question {
    /// The answer to it before anything is picked or written.
    pub fn unanswered(&self) -> QuestionAnswer {
        QuestionAnswer { question: self.id.clone(), ..QuestionAnswer::default() }
    }

    pub fn answer_error(&self, answer: Option<&QuestionAnswer>) -> Option<&'static str> {
        let words = answer.map_or("", |a| a.written.trim());
        let picks = answer.map_or(&[][..], |a| a.picked.as_slice());
        if self.required && picks.is_empty() && (words.is_empty() || (!self.own && !self.options.is_empty())) {
            return Some("An answer is required.");
        }
        if (!self.many && picks.len() > 1) || picks.iter().any(|v| !self.options.iter().any(|o| o.value == *v)) {
            return Some("Choose an offered option.");
        }
        if !words.is_empty() {
            if !self.own && !self.options.is_empty() {
                return Some("Choose an offered option.");
            }
            match self.numeric {
                Some(Numeric::Integer) if words.parse::<i64>().is_err() => return Some("Enter a whole number."),
                Some(Numeric::Number) if !words.parse::<f64>().is_ok_and(f64::is_finite) => {
                    return Some("Enter a finite number.");
                }
                _ => {}
            }
        }
        None
    }
}

/// The person's answer to one question: what they picked, and what they wrote.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QuestionAnswer {
    pub question: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub written: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub kind: ChoiceKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    #[serde(other)]
    Other,
}

fn default_report_true() -> bool {
    true
}

fn is_true(flag: &bool) -> bool {
    *flag
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asker {
    pub session: SessionId,
    pub title: String,
    pub on: String,
    #[serde(default)]
    pub hops: u32,
    /// Root session of the team (`None` means `session` itself is the team root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_root: Option<SessionId>,
    /// Root computer's `HostId` when the child runs on a different computer than the team root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_host: Option<HostId>,
    /// Root computer's display name when `team_host` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_computer: Option<String>,
    /// When true (default), the host posts an automatic turn summary to the team board mentioning
    /// `session` when this child completes a turn without posting directly.
    #[serde(default = "default_report_true", skip_serializing_if = "is_true")]
    pub report: bool,
}

impl Asker {
    /// Returns the root session ID of the team this child belongs to.
    pub fn effective_team_root(&self) -> &SessionId {
        self.team_root.as_ref().unwrap_or(&self.session)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    /// Canonical checkout root paths (`COALESCE(origin, path)`) for each entry in `session_projects`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_paths: Vec<String>,
    pub state: SessionState,
    pub says: String,
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub settled: bool,
    #[serde(default)]
    pub next: Option<String>,
    #[serde(default)]
    pub request: Option<Request>,
    #[serde(default)]
    pub changes: Option<Changes>,
    #[serde(default)]
    pub handed: Option<Handed>,
    #[serde(default)]
    pub attached: Option<Handed>,
    #[serde(default)]
    pub chosen: Vec<Chosen>,
    #[serde(default)]
    pub held: Vec<Held>,
    #[serde(default)]
    pub agent: String,
    /// Agents that have worked on this session, oldest first and ending with the current agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    #[serde(default)]
    pub since_ms: u64,
    #[serde(default)]
    pub turns: u64,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub created_ms: u64,
    #[serde(default)]
    pub tasks: Vec<Task>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci: Option<Ci>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forks: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<Claim>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<GitHubLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_links: Vec<crate::PluginLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_watch: Option<PrWatchState>,
    /// Its agent could not work, as it said when its turn stopped: the session goes on by itself
    /// once the agent can work again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<Paused>,
    /// The session whose agent started this session, when created via `start_session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Asker>,
    /// Bound provider sidecar metadata when this session runs as an `@provider` child of another session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<SessionSidecar>,
    /// Team rollup on a root session that has started other sessions, or team binding on a child
    /// session (used for single-row Inbox grouping and the automatic Team panel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<team::SessionTeam>,
    /// Pinned above Working in the session list.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Latest context window utilization and optional cumulative cost reported by the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
    /// Unsent composer draft text synced across devices for this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<SessionDraft>,
    /// Icebow's retries of a turn that stopped by itself, from the first such stop until a turn
    /// ends well or the person takes over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<Recovery>,
    /// Quiet-turn warning while a running turn has made no progress for a while, before automatic
    /// stall recovery fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_warning: Option<StallWarning>,
    /// Preparation error when fetching a managed repository or creating its initial worktree failed,
    /// allowing inline retry or forge reconnect without losing the session's first prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepare_failure: Option<PrepareFailure>,
    /// Unshipped git work observed in the session's repositories when a turn ended.
    /// `None` when the session has no git repository or all tracked work is clean and pushed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_work: Option<GitWork>,
    /// Structured provenance when this session was started by a schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<schedule_message::SessionSchedule>,
    /// Its move to or from another computer: the last one, or the one it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving: Option<moving::SessionMove>,
}

impl SessionSummary {
    /// Whether the session is stopped only until Icebow retries its turn.
    pub fn retrying(&self) -> bool {
        self.state == SessionState::Stopped && self.recovery.as_ref().is_some_and(Recovery::waits)
    }

    /// Whether its agent can still be writing: a turn is under way, asks something, or is retried.
    pub fn in_a_turn(&self) -> bool {
        matches!(self.state, SessionState::Running | SessionState::Waiting) || self.retrying()
    }

    /// Whether Icebow retried this session's turn as often as it does and left it stopped.
    pub fn gave_up(&self) -> bool {
        self.state == SessionState::Stopped
            && !self.settled
            && !self.archived
            && self.recovery.as_ref().is_some_and(|recovery| recovery.given_up)
    }

    /// Whether Icebow still retries or hands over this session's turn: a retry waits, runs, or just
    /// stopped before its next retry or handover is decided. Returns `false` while waiting on a user
    /// prompt (`SessionState::Waiting`) or once finished (`SessionState::Done`).
    pub fn recovering(&self) -> bool {
        matches!(self.state, SessionState::Running | SessionState::Stopped)
            && self.recovery.as_ref().is_some_and(|recovery| !recovery.given_up)
    }

    /// Active quiet-turn stall warning, if the session is currently running and unarchived/unsettled.
    pub fn active_stall_warning(&self) -> Option<&StallWarning> {
        (self.state == SessionState::Running && !self.settled && !self.archived)
            .then_some(self.stall_warning.as_ref())
            .flatten()
    }
}

/// Why initial session preparation (fetching a managed repository or creating its worktree) failed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrepareFailureKind {
    Auth,
    Network,
    EmptyRepo,
    Interrupted,
    #[default]
    #[serde(other)]
    Other,
}

/// Structured preparation error persisted on a stopped session so the UI can show inline `Retry`
/// and (on authentication errors) `Reconnect <Forge>` actions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrepareFailure {
    pub message: String,
    #[serde(default)]
    pub kind: PrepareFailureKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<ForgeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_host: Option<String>,
    #[serde(default)]
    pub retryable: bool,
}

/// Disk usage and unsaved-work summary for a host-managed repository clone (`projects.managedStatus`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagedProjectStatus {
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub active_sessions: u32,
    #[serde(default)]
    pub archived_sessions: u32,
    #[serde(default)]
    pub worktrees: u32,
    #[serde(default)]
    pub dirty_worktrees: u32,
    #[serde(default)]
    pub unpushed_commits: u32,
    #[serde(default)]
    pub stashes: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpushed_branches: Vec<String>,
}

impl ManagedProjectStatus {
    /// Whether removing this managed repository would discard linked worktrees, uncommitted files,
    /// stashes, or unpushed commits.
    pub fn has_unsaved_work(&self) -> bool {
        self.worktrees > 0 || self.dirty_worktrees > 0 || self.unpushed_commits > 0 || self.stashes > 0
    }
}

/// Quiet-turn warning shown while a running turn has made no progress for a while, asking the
/// person whether to keep waiting, check in with the agent, restart, or stop.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StallWarning {
    /// Epoch milliseconds when the quiet stretch began (last heard activity or user steer).
    pub since_ms: u64,
    /// Deprecated auto-retry deadline (always `0` now that Icebow asks instead of auto-restarting
    /// live quiet turns). Kept for backward-compatible deserialization.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retry_at_ms: u64,
    /// Label of the active step that went quiet, if any (e.g. `"Run single hung CI test"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub step: String,
    /// True when the person sent a mid-turn message that the agent has not responded to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steered: bool,
    /// True when the person already asked the agent for a status update and got no reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub checked_in: bool,
    /// True when the active runner accepts mid-turn steers so the UI can offer "Ask agent".
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_nudge: bool,
}

/// Icebow's retries of a turn that stopped by itself: its agent went, failed, or made no progress,
/// or the host stopped while it ran.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Recovery {
    /// The turn that first stopped by itself. Retries go on in the turns after it.
    pub turn: u64,
    /// Retries begun so far.
    #[serde(default)]
    pub attempts: u32,
    /// Retries Icebow makes before it leaves the session to the person.
    #[serde(default)]
    pub limit: u32,
    /// Why the turn stopped, the last time it did.
    pub why: String,
    /// When the next retry begins, while one waits: 0 while a retry runs, or once Icebow stopped
    /// retrying.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retry_ms: u64,
    /// Icebow stopped retrying and left the session to the person.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub given_up: bool,
}

impl Recovery {
    /// Whether a retry waits to begin.
    pub fn waits(&self) -> bool {
        self.retry_ms > 0
    }
}

/// Maximum UTF-8 byte length accepted for a synced session draft.
pub const MAX_DRAFT_BYTES: usize = 32 * 1024;

/// Unsent composer draft text synced across devices for an existing session.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SessionDraft {
    /// Draft text from the composer Line.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Monotonic host revision bumped on every draft change or clear.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rev: u64,
    /// Epoch milliseconds when this draft was last updated on the host.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub updated_ms: u64,
    /// Origin identifier of the client that wrote this draft (empty on host-side clears).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub origin: String,
}

/// Real-time context window utilization and optional cumulative cost reported by an agent.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContextUsage {
    /// Tokens currently occupying the active context window.
    pub used: u64,
    /// Maximum token capacity of the active context window (`0` when unknown).
    #[serde(default)]
    pub size: u64,
    /// Cumulative session cost in micro-units (1 USD = `1_000_000`), when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_micro: Option<u64>,
    /// ISO currency code for `cost_micro` (e.g. `"USD"`), when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Tokens the session went through so far, its subagents' among them, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// Timestamp in epoch milliseconds when `used` was reported.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub updated_ms: u64,
}

impl ContextUsage {
    /// Rounded occupancy percentage (`0..=100`), or `None` when `size` is unknown.
    pub fn percent(&self) -> Option<u8> {
        if self.size == 0 {
            return None;
        }
        let pct = ((self.used as u128 * 100) + (self.size as u128 / 2)) / self.size as u128;
        Some(pct.min(100) as u8)
    }

    /// Formats a token count compactly for timeline labels and meters (`850`, `42k`, `1.2M`).
    pub fn format_tokens(tokens: u64) -> String {
        if tokens >= 1_000_000 {
            let tenths = (tokens + 50_000) / 100_000;
            if tenths.is_multiple_of(10) {
                format!("{}M", tenths / 10)
            } else {
                format!("{}.{}M", tenths / 10, tenths % 10)
            }
        } else if tokens >= 1_000 {
            let rounded = (tokens + 500) / 1_000;
            format!("{rounded}k")
        } else {
            tokens.to_string()
        }
    }
}

/// Lifecycle state of a session compaction event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStatus {
    #[default]
    InProgress,
    Completed,
    Failed,
    Cancelled,
    #[serde(other)]
    Unknown,
}

/// How a session compaction was initiated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrigger {
    #[default]
    Auto,
    Manual,
    HostHandoff,
    #[serde(other)]
    Unknown,
}

/// Execution strategy requested by `sessions.compact`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactMode {
    /// Prefer native ACP RPC or `/compact`, falling back to host-driven fresh handoff.
    #[default]
    Auto,
    /// Require native provider compaction only.
    Native,
    /// Force host-driven structured summary and fresh agent session handoff.
    FreshHandoff,
}

/// Why a session waits for its agent, and until when if the agent said.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Paused {
    /// The agent's id, as Settings knows it: `claude-agent-acp`.
    pub agent: String,
    /// Its name: Claude Code.
    pub name: String,
    pub why: String,
    #[serde(default)]
    pub since_ms: u64,
    /// When the agent said it can work again, for a limit that resets: 0 when it did not say.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub until_ms: u64,
}

fn is_zero(ms: &u64) -> bool {
    *ms == 0
}

/// Something only one session on a computer uses at a time, held by a session while its turn
/// goes on: the simulator, the screen, a build's target folder, a push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    pub what: String,
    /// User-friendly display name resolved by the host when `what` identifies a device by ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub since_ms: u64,
}

impl Claim {
    /// The host-resolved display label, trimmed, when non-empty.
    pub fn resolved_label(&self) -> Option<&str> {
        self.label.as_deref().map(str::trim).filter(|label| !label.is_empty())
    }

    /// How this claim is shown to a person: its resolved display label when present, else `what`.
    pub fn display(&self) -> &str {
        self.resolved_label().unwrap_or(&self.what)
    }

    /// How this claim is shown to a person, preferring its resolved `label`, then resolving
    /// device IDs in `what` against live `simulators`, and finally falling back to `what`.
    pub fn display_with_simulators(&self, simulators: &[crate::Simulator]) -> std::borrow::Cow<'_, str> {
        if let Some(label) = self.resolved_label() {
            return std::borrow::Cow::Borrowed(label);
        }
        if let Some(resolved) = crate::format_claim_with_simulators(&self.what, simulators) {
            return std::borrow::Cow::Owned(resolved);
        }
        std::borrow::Cow::Borrowed(&self.what)
    }
}

/// What follows a push a turn made: an offer waiting for the person, or its checks followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    /// Offered to watch the CI of a push to the trunk.
    Offered,
    /// Offered to open a pull request for a branch pushed with none open.
    PrOffered,
    /// The agent was asked to open that pull request; its checks are followed once it is there.
    PrOpening,
    Running,
    Passed,
    Failed,
    /// The pull request whose checks these are was merged: they are followed no more, and nothing
    /// they say after it changes the session.
    Merged,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ci {
    pub state: CiState,
    pub branch: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub since_ms: u64,
    /// The pull request whose checks these are, when the push went to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<PullRequest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    pub state: TaskState,
    #[serde(default)]
    pub says: String,
    #[serde(default)]
    pub since_ms: u64,
    #[serde(default)]
    pub ended_ms: u64,
    #[serde(default)]
    pub can_stop: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Paused,
    Completed,
    Failed,
    Stopped,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handed {
    /// Last turn in which the host observed a change in the session file totals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_turn: Option<u64>,
    pub files: u32,
    #[serde(default)]
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub turn: u64,
    pub files: u32,
    #[serde(default)]
    pub projects: Vec<String>,
}

/// Unshipped git work observed in a session's repositories when a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GitWork {
    /// Working tree has uncommitted tracked or untracked changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dirty: bool,
    /// Current branch has local commits not yet pushed to its remote.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unpushed: bool,
    /// Active repository is checked out on its default branch (`main`, `master`, `trunk`, …).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_trunk: bool,
    /// Active repository has a configured git remote (pushing is possible).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_remote: bool,
    /// Active repository's remote points to a recognized forge where pull/merge requests exist.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_forge: bool,
}

impl GitWork {
    /// Whether there is any local git work waiting to be committed or pushed.
    pub fn has_unshipped(&self) -> bool {
        self.dirty || self.unpushed
    }

    /// The work of a session's `repositories` as one: that of those with any waiting. What is only
    /// possible in some of them is not possible for it.
    pub fn together(repositories: &[Self]) -> Option<Self> {
        let waiting = || repositories.iter().filter(|work| work.has_unshipped());
        waiting().next()?;
        Some(Self {
            dirty: waiting().any(|work| work.dirty),
            unpushed: waiting().any(|work| work.unpushed),
            on_trunk: waiting().any(|work| work.on_trunk),
            has_remote: waiting().all(|work| work.has_remote),
            has_forge: waiting().all(|work| work.has_forge),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: DeviceId,
    pub name: String,
    #[serde(default)]
    pub added_ms: u64,
    #[serde(default)]
    pub here: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opener {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub repository: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub github: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<ForgeKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge_repo: Option<String>,
    /// When its host added it: 0 for one added before hosts kept that.
    #[serde(default)]
    pub added_ms: u64,
    /// The picture its own files give it, an app's icon or a logo, as a `data:` URL of a small PNG.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<String>,
    /// Whether Icebow manages this repository's local partial clone under `<ICEBOW_HOME>/repos/`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub managed: bool,
}

impl Project {
    /// Older hosts only set `github`. Newer hosts can set it for any forge remote.
    pub fn can_browse_forge(&self, github_available: bool) -> bool {
        self.repository
            && match self.forge {
                Some(ForgeKind::Unknown) => false,
                Some(ForgeKind::GitHub) => github_available,
                Some(_) => true,
                None => self.github && github_available,
            }
    }

    /// Extracts the canonical `(host, owner/repo)` remote identity when this project has a known
    /// git forge remote. Returns `None` for local folders or hostless/unknown forges so unrelated
    /// local folders that happen to share a name are never merged automatically.
    pub fn canonical_repo(&self) -> Option<(String, String)> {
        let raw_repo = self
            .forge_repo
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| self.github_repo.as_deref().map(str::trim).filter(|s| !s.is_empty()))?;
        let lowered = raw_repo.trim_matches('/').to_ascii_lowercase();
        let repo = lowered.strip_suffix(".git").unwrap_or(&lowered).trim_end_matches('/').to_owned();
        if repo.is_empty() {
            return None;
        }
        let raw_host = self.forge_host.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let host = if let Some(host) = raw_host {
            host.to_ascii_lowercase()
        } else if self.forge.is_none_or(|kind| kind.is_github())
            && (self.github || self.github_repo.is_some() || self.forge == Some(ForgeKind::GitHub))
        {
            "github.com".to_owned()
        } else {
            match self.forge {
                Some(ForgeKind::GitHub) => "github.com".to_owned(),
                Some(ForgeKind::GitLab) => "gitlab.com".to_owned(),
                Some(ForgeKind::Bitbucket) => "bitbucket.org".to_owned(),
                Some(ForgeKind::Codeberg) => "codeberg.org".to_owned(),
                Some(ForgeKind::Gitea | ForgeKind::Plugin | ForgeKind::Unknown) | None => return None,
            }
        };
        Some((host, repo))
    }

    /// Canonical `host/owner/repo` string key matching [`Self::canonical_repo`].
    pub fn canonical_repo_key(&self) -> Option<String> {
        let (host, repo) = self.canonical_repo()?;
        Some(format!("{host}/{repo}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Snapshot {
        seq: Seq,
        sessions: Vec<SessionSummary>,
        #[serde(default)]
        projects: Vec<Project>,
    },
    Session {
        seq: Seq,
        session: Box<SessionSummary>,
    },
    Gone {
        seq: Seq,
        id: SessionId,
    },
    Projects {
        seq: Seq,
        projects: Vec<Project>,
    },
    Devices {
        seq: Seq,
        devices: Vec<Device>,
    },
}

impl Event {
    pub fn seq(&self) -> Seq {
        match self {
            Event::Snapshot { seq, .. }
            | Event::Session { seq, .. }
            | Event::Gone { seq, .. }
            | Event::Projects { seq, .. }
            | Event::Devices { seq, .. } => *seq,
        }
    }
}

/// Metadata attached to a bound provider sidecar session on `SessionSummary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSidecar {
    /// Provider/agent ID backing this sidecar (e.g. `"codex-acp"`). Empty for legacy role rows.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    pub handle: String,
    pub label: String,
    pub parent: SessionId,
    /// Host ID of `parent` when this sidecar runs on a different computer than its parent session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_host: Option<HostId>,
    #[serde(default)]
    pub access: sidecar::SidecarAccess,
    /// Active model override name/ID when set on this sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Active reasoning/effort override name when set on this sidecar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patched {
    pub session: SessionId,
    pub turn: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all_turns: bool,
    #[serde(default)]
    pub turns: Vec<PatchedTurn>,
    #[serde(default)]
    pub projects: Vec<PatchedProject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PatchedTurn {
    pub turn: u64,
    #[serde(default)]
    pub said: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeKind {
    Added,
    #[default]
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PatchedFile {
    pub path: String,
    #[serde(default)]
    pub kind: FileChangeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PatchedProject {
    pub at: u32,
    pub name: String,
    pub text: String,
    #[serde(default)]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PatchedFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_work_of_several_repositories_is_told_as_one() {
        assert_eq!(GitWork::together(&[]), None);
        assert_eq!(GitWork::together(&[GitWork::default()]), None);

        let dirty_feature =
            GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: true };
        let unpushed_trunk =
            GitWork { dirty: false, unpushed: true, on_trunk: true, has_remote: true, has_forge: false };
        let clean = GitWork { dirty: false, unpushed: false, on_trunk: false, has_remote: false, has_forge: false };

        // Clean repos are ignored; active repos union dirty/unpushed/on_trunk and intersect remote/forge.
        assert_eq!(
            GitWork::together(&[dirty_feature, clean, unpushed_trunk]),
            Some(GitWork { dirty: true, unpushed: true, on_trunk: true, has_remote: true, has_forge: false })
        );

        let local_only = GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: false, has_forge: false };
        assert_eq!(
            GitWork::together(&[dirty_feature, local_only]),
            Some(GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: false, has_forge: false })
        );
    }

    #[test]
    fn forge_browsing_only_requires_github_for_github_projects() {
        let mut project: Project =
            serde_json::from_str(r#"{"id":"p1","name":"repo","path":"/repo","repository":true}"#).unwrap();
        assert!(!project.can_browse_forge(true));
        project.github = true;
        assert!(project.can_browse_forge(true));
        assert!(!project.can_browse_forge(false));
        project.forge = Some(ForgeKind::GitHub);
        assert!(!project.can_browse_forge(false));
        for kind in [ForgeKind::GitLab, ForgeKind::Codeberg] {
            project.forge = Some(kind);
            for legacy in [true, false] {
                project.github = legacy;
                assert!(project.can_browse_forge(false));
            }
        }
        project.forge = Some(ForgeKind::Unknown);
        assert!(!project.can_browse_forge(true));
    }

    #[test]
    fn a_summary_reads_with_fields_it_does_not_know() {
        let wire = r#"{"id":"w1","title":"Fix the test","state":"waiting","says":"Waiting for you","later":1}"#;
        let session: SessionSummary = serde_json::from_str(wire).unwrap();
        assert_eq!(session.state, SessionState::Waiting);
        assert!(session.projects.is_empty());
    }

    #[test]
    fn an_event_says_what_kind_it_is() {
        let event = Event::Gone { seq: Seq(7), id: SessionId("w1".into()) };
        let wire = serde_json::to_string(&event).unwrap();
        assert_eq!(wire, r#"{"kind":"gone","seq":7,"id":"w1"}"#);
        assert_eq!(serde_json::from_str::<Event>(&wire).unwrap().seq(), Seq(7));
    }

    #[test]
    fn context_usage_formats_tokens_and_computes_percent() {
        let usage = ContextUsage {
            used: 168_400,
            size: 200_000,
            cost_micro: Some(12_500),
            currency: Some("USD".into()),
            tokens: Some(1_240_000),
            updated_ms: 42,
        };
        assert_eq!(usage.percent(), Some(84));
        assert_eq!(ContextUsage::format_tokens(850), "850");
        assert_eq!(ContextUsage::format_tokens(31_400), "31k");
        assert_eq!(ContextUsage::format_tokens(1_000_000), "1M");
        assert_eq!(ContextUsage::format_tokens(1_240_000), "1.2M");
        assert_eq!(ContextUsage { used: 500, size: 0, ..ContextUsage::default() }.percent(), None);
        assert_eq!(ContextUsage { used: 250_000, size: 200_000, ..ContextUsage::default() }.percent(), Some(100));
        let wire = serde_json::to_string(&usage).unwrap();
        assert_eq!(serde_json::from_str::<ContextUsage>(&wire).unwrap(), usage);
    }

    #[test]
    fn session_draft_round_trips_and_omits_empty_fields() {
        let draft = SessionDraft { text: "commit".into(), rev: 3, updated_ms: 99, origin: "mac-1".into() };
        let wire = serde_json::to_string(&draft).unwrap();
        assert_eq!(serde_json::from_str::<SessionDraft>(&wire).unwrap(), draft);

        let cleared = SessionDraft { text: String::new(), rev: 4, updated_ms: 100, origin: String::new() };
        let cleared_wire = serde_json::to_string(&cleared).unwrap();
        assert!(!cleared_wire.contains("text"));
        assert!(!cleared_wire.contains("origin"));
        assert_eq!(serde_json::from_str::<SessionDraft>(&cleared_wire).unwrap(), cleared);
    }

    #[test]
    fn claim_display_prefers_label_then_live_simulators_then_raw_what() {
        let ipad_udid = "73933C58-B955-4A60-8B13-33B846943398";
        let ipad_name = "iPad Pro 11-inch (M5)";
        let sims = vec![
            crate::Simulator {
                id: crate::SimulatorId(format!("ios:{ipad_udid}")),
                name: ipad_name.into(),
                system: crate::System::Ios,
            },
            crate::Simulator {
                id: crate::SimulatorId("android:emulator-5554".into()),
                name: "Pixel 8 API 35".into(),
                system: crate::System::Android,
            },
        ];

        let labeled = Claim {
            what: format!("simulator {ipad_udid}"),
            label: Some("Custom iPad".into()),
            why: String::new(),
            since_ms: 0,
        };
        assert_eq!(labeled.display_with_simulators(&sims), "Custom iPad");

        let from_sim = Claim { what: format!("simulator {ipad_udid}"), label: None, why: String::new(), since_ms: 0 };
        assert_eq!(from_sim.display_with_simulators(&sims), ipad_name);

        let from_android =
            Claim { what: "simulator emulator-5554".into(), label: None, why: String::new(), since_ms: 0 };
        assert_eq!(from_android.display_with_simulators(&sims), "Pixel 8 API 35");

        let plain = Claim { what: "the screen".into(), label: None, why: "check UI".into(), since_ms: 42 };
        assert_eq!(plain.display_with_simulators(&sims), "the screen");
        let wire = serde_json::to_value(&plain).unwrap();
        assert_eq!(wire, serde_json::json!({ "what": "the screen", "why": "check UI", "since_ms": 42 }));
        assert_eq!(serde_json::from_value::<Claim>(wire).unwrap(), plain);

        let with_label = Claim {
            what: format!("simulator {ipad_udid}"),
            label: Some(ipad_name.into()),
            why: "UI".into(),
            since_ms: 99,
        };
        let wire = serde_json::to_value(&with_label).unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "what": format!("simulator {ipad_udid}"),
                "label": ipad_name,
                "why": "UI",
                "since_ms": 99
            })
        );
        assert_eq!(serde_json::from_value::<Claim>(wire).unwrap(), with_label);
    }
}
