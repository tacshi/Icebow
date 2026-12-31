use serde::{Deserialize, Serialize};

use crate::{
    files::HandedFile,
    git::{Branching, ForgeRemote, GitHubLink},
    id::{HostId, ProjectId, SessionId},
    session::Asker,
    settings::Chosen,
    terminal::Ran,
};

/// Words the person quoted from a session, and what they said about them
/// there and then. Without a reply it goes as the words alone, as quotes
/// always did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quote {
    pub words: String,
    pub reply: String,
}

impl From<&str> for Quote {
    fn from(words: &str) -> Self {
        Self { words: words.to_owned(), reply: String::new() }
    }
}

impl Quote {
    /// A quote of a picture: its words show it, by `name`, from `address` (a picture kept beside
    /// its session is pointed at by [`crate::HandedFile::in_words`]).
    pub fn picture(name: &str, address: &str) -> Self {
        let name: String = name.chars().filter(|c| !matches!(c, '[' | ']' | '\n' | '\r')).collect();
        Self::from(format!("![{}](<{address}>)", name.trim()).as_str())
    }

    /// A quote of a `@provider` (or legacy `@role`) sidecar's reply, attributed to `handle` so
    /// Main's composer and sent bubble show where it came from without changing the wire format.
    pub fn sidecar(handle: &str, body: &str) -> Self {
        let handle = handle.trim().trim_start_matches('@');
        Self::from(format!("From @{handle}:\n{}", body.trim()).as_str())
    }

    /// The sidecar handle and quoted body when this quote came from [`Self::sidecar`].
    pub fn quoted_sidecar(&self) -> Option<(&str, &str)> {
        let rest = self.words.strip_prefix("From @")?;
        let (handle, body) = rest.split_once(":\n")?;
        let valid = !handle.is_empty() && handle.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        let body = body.trim();
        (valid && !body.is_empty()).then_some((handle, body))
    }

    /// The name and address of the picture this quotes, when it quotes one.
    pub fn quoted_picture(&self) -> Option<(&str, &str)> {
        let inside = self.words.trim().strip_prefix("![")?.strip_suffix(')')?;
        let (name, address) = inside.split_once("](")?;
        let address = address.strip_prefix('<').and_then(|bare| bare.strip_suffix('>')).unwrap_or(address);
        let plain = |part: &str| !part.contains(['\n', '[', ']']);
        (plain(name) && plain(address) && !address.is_empty() && !address.contains(['<', '>']))
            .then_some((name, address))
    }

    /// This quote with the address of the picture it quotes changed to what `change` says, or as
    /// it is when it quotes no picture or `change` says nothing.
    pub fn picture_at(&self, change: impl FnOnce(&str) -> Option<String>) -> Self {
        match self.quoted_picture().and_then(|(name, address)| Some((name, change(address)?))) {
            Some((name, address)) => Self { reply: self.reply.clone(), ..Self::picture(name, &address) },
            None => self.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Replied {
    words: String,
    reply: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum QuoteForm {
    Words(String),
    Replied(Replied),
}

impl Serialize for Quote {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self.reply.is_empty() {
            true => to.serialize_str(&self.words),
            false => Replied { words: self.words.clone(), reply: self.reply.clone() }.serialize(to),
        }
    }
}

impl<'de> Deserialize<'de> for Quote {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Ok(match QuoteForm::deserialize(from)? {
            QuoteForm::Words(words) => Self { words, reply: String::new() },
            QuoteForm::Replied(Replied { words, reply }) => Self { words, reply },
        })
    }
}

mod quotes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Quote;

    pub(super) fn serialize<S: Serializer>(quotes: &[Quote], to: S) -> Result<S::Ok, S::Error> {
        match quotes {
            [] => to.serialize_none(),
            [one] => one.serialize(to),
            many => many.serialize(to),
        }
    }

    /// A list is tried first: a quote's own form, read as a struct, would take a list of two.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Quoted {
        Many(Vec<Quote>),
        One(Quote),
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Quote>, D::Error> {
        Ok(match Option::<Quoted>::deserialize(from)? {
            None => Vec::new(),
            Some(Quoted::One(one)) => vec![one],
            Some(Quoted::Many(many)) => many,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saying {
    pub text: String,
    #[serde(default)]
    pub projects: Vec<ProjectId>,
    #[serde(default)]
    pub session: Option<SessionId>,
    #[serde(default, with = "quotes")]
    pub about: Vec<Quote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Host-local file or folder paths chosen directly on the host computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<SessionId>,
    /// `@provider` agent IDs/handles referenced mid-sentence in this message (injects latest
    /// sidecar reply when present, or hints Main to call `consult`).
    #[serde(default, skip_serializing_if = "Vec::is_empty", alias = "roles")]
    pub providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brought: Vec<Brought>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<Chosen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Unmaterialized connected-forge repositories to clone as host-managed projects on session start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<ForgeRemote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Asker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Ran>,
    /// Where a new session's work goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branching: Option<Branching>,
    /// Optional preferred starting branch name when `branching` is `Branching::New { from: Base::Trunk }`
    /// (used by cross-computer `start_session` with `worktree: "new"` so the target computer branches
    /// from the parent's branch if it exists there, falling back to trunk otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_base_branch: Option<String>,
    /// GitHub PRs or issues linked to a new session on creation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<GitHubLink>,
    /// A key the client makes for this one message, kept when it says it again after a connection
    /// drops, so a host that has `Feature::SaidOnce` takes it once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once: Option<String>,
    /// Team configuration when starting a new team session or promoting a solo session into a team.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<crate::TeamStart>,
    /// Agent that launched this standalone or new-team session, carried for attribution ("not
    /// directly by the person") and hop limits without making the new session a child.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<Asker>,
}

/// Request payload for `sessions.consult`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsultSidecar {
    /// Existing parent session, or `None` when invoked from a blank New Session composer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Provider handle, agent ID, or display name (e.g. `"codex"`, `"codex-acp"`, `"Codex"`).
    pub agent: String,
    /// Optional model override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning/effort override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Permission boundary enforced by Icebow's ACP guard (defaults to `ReadOnly`).
    #[serde(default)]
    pub access: crate::SidecarAccess,
    /// Context automatically packed from the parent session (defaults to `Auto`).
    #[serde(default)]
    pub context_mode: crate::SidecarContextMode,
    /// Prompt text to send to the sidecar.
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Host-local file or folder paths chosen directly on the host computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_files: Vec<String>,
    /// When true, resets any existing sidecar thread for `(session, agent)` before asking.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
    /// Optional wait duration in seconds (used by MCP `consult` to block until the sidecar finishes;
    /// `None` returns immediately after dispatching so the UI opens Right Stage live).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u64>,
    /// Target projects when `session` is `None` (blank New Session).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectId>,
    /// Explicit folders when `session` is `None`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Worktree/branching choice when `session` is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branching: Option<Branching>,
    /// Chosen main agent for the newly created draft session when `session` is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_agent: Option<String>,
    /// Optional peer host to run this sidecar on (when the provider is on another paired computer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_host: Option<HostId>,
    /// Parent session ID on `remote_parent_host` when this request is forwarded from a peer daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_parent: Option<SessionId>,
    /// Host ID of the parent session when forwarded across paired computers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_parent_host: Option<HostId>,
    /// Friendly name of the parent computer when forwarded across paired computers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_parent_computer: Option<String>,
    /// Existing child session ID on the target host for cross-host follow-up turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_child: Option<SessionId>,
    /// Pre-built context pack (or incremental delta) forwarded from the parent host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_context: Option<String>,
    /// Canonical git remote keys (`host/owner/repo`) of the parent session's folders so the remote
    /// host can attach matching read-only checkouts when available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_repos: Vec<String>,
    /// Git repository mirror bundles/patches uploaded from the parent host so the remote sidecar
    /// can inspect the parent worktree's exact live state locally.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_mirrors: Vec<SidecarMirror>,
    /// The parent's repositories not sent with this. `remote_context` tells the sidecar of them; its
    /// host tells the person, when it is asked a command and so is not told.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_missed: Vec<MissedMirror>,
    /// True when initiated autonomously by an agent (`consult` MCP tool or automated peer) rather
    /// than directly by the person typing `@provider`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_agent: bool,
    /// True when the person already approved this specific `Ask`-gated autonomous consult on the
    /// asking computer before forwarding it to a paired peer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approved_by_person: bool,
    /// When true, automatically brings this sidecar turn's reply back to the parent session if it
    /// finishes after `consult` returns (default true for MCP `consult`, false for manual `@provider`
    /// side chats).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub report: bool,
}

/// A repository of the parent's a cross-host sidecar has no current copy of, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissedMirror {
    pub name: String,
    pub why: String,
}

/// Git repository snapshot uploaded for a cross-host read-only sidecar mirror worktree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarMirror {
    /// Canonical repository key (`host/owner/repo`), or empty when the folder has no git remote.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo_key: String,
    /// Folder name of the repository (e.g. `"Icebow"`), made distinct among the parent's
    /// repositories. The peer finds the mirror to refresh by this name.
    #[serde(default)]
    pub name: String,
    /// Parent worktree's `HEAD` commit SHA.
    #[serde(default)]
    pub head: String,
    /// Session/branch diff base commit SHA on the parent host (when known), so the remote
    /// sidecar can run `git diff <base>` directly inside the mirror worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Uploaded `files.put` attachment ID of the git bundle (`None` when peer already has `head`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    /// Uploaded `files.put` attachment filename of the git bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bundle_name: Option<String>,
    /// Uploaded `files.put` attachment ID of the binary uncommitted/untracked patch (`None` when clean).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_id: Option<String>,
    /// Uploaded `files.put` attachment filename of the binary uncommitted/untracked patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brought {
    pub title: String,
    pub on: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

pub(super) fn is_false(flag: &bool) -> bool {
    !*flag
}

pub(super) fn default_canvas_producer() -> String {
    crate::CANVAS_PRODUCER_AGENT.to_owned()
}

fn is_step_done(status: &StepStatus) -> bool {
    *status == StepStatus::Done
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Done,
    Running,
    Failed,
    #[serde(other)]
    Unknown,
}

/// Semantic kind of an agent timeline step, used to pick a matching icon and working animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Think,
    Command,
    Search,
    Read,
    Edit,
    Web,
    Tool,
    Subagent,
    Plan,
    Guardian,
    Comment,
    Automation,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepFile {
    /// File path (absolute, `~/...`, or relative to the session's folders).
    pub path: String,
    /// Optional 1-based inclusive `(start, end)` line range (e.g. `(560, 630)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
}

impl StepFile {
    /// Address passed to `results.readFile` / `results.openFile`, preserving any line range.
    pub fn target(&self) -> String {
        match self.lines {
            Some((start, end)) if start == end => format!("{}#L{start}", self.path),
            Some((start, end)) => format!("{}#L{start}-L{end}", self.path),
            None => self.path.clone(),
        }
    }
}

/// Maximum number of observed sub-steps retained on a [`StepSubagent`] so persisted history stays
/// bounded while keeping the full parallel-run trail visible across reloads.
pub const MAX_SUBAGENT_STEPS: usize = 12;

/// One observed sub-step inside a delegated subagent or swarm worker run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SubagentStep {
    /// Concise activity text (e.g. `"Reading plugins.rs"`).
    pub text: String,
    /// Semantic step kind inferred from the activity, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StepKind>,
    /// Step lifecycle state (`Running`, `Done`, or `Failed`).
    #[serde(default, skip_serializing_if = "is_step_done")]
    pub status: StepStatus,
}

/// Structured metadata for a delegated subagent or swarm worker step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepSubagent {
    /// Human-readable role or delegated task title (e.g. `"Settings Overflow Auditor"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// Optional subagent type/preset when distinct from `role` (e.g. `"research"`, `"Explore"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Optional model override when non-default (e.g. `"pro"`, `"haiku"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional workspace isolation mode when non-default (e.g. `"branch"`, `"share"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Delegated prompt / brief given to the subagent (preserved when result arrives).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// Optional concise live activity note (e.g. `"Reading mod.rs"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// Optional provider subagent/task id (e.g. `conversationId`) for correlating live updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional worker count when spawning a homogeneous group (e.g. swarm `×3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// Bounded history of observed sub-steps reported while this subagent ran (oldest first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<SubagentStep>,
    /// Unix timestamp (ms) when this subagent launch was first observed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    /// Unix timestamp (ms) when this subagent completed or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
}

impl StepSubagent {
    /// Infers a semantic [`StepKind`] from a concise subagent activity line.
    pub fn infer_step_kind(activity: &str) -> Option<StepKind> {
        let lower = activity.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        if lower.starts_with("search")
            || lower.starts_with("find")
            || lower.starts_with("grep")
            || lower.starts_with("glob")
            || lower.starts_with("look up")
            || lower.starts_with("scanning")
        {
            Some(StepKind::Search)
        } else if lower.starts_with("read")
            || lower.starts_with("inspect")
            || lower.starts_with("analyz")
            || lower.starts_with("review")
            || lower.starts_with("check")
            || lower.starts_with("view")
            || lower.starts_with("open")
            || lower.starts_with("audit")
        {
            Some(StepKind::Read)
        } else if lower.starts_with("edit")
            || lower.starts_with("writ")
            || lower.starts_with("patch")
            || lower.starts_with("updat")
            || lower.starts_with("creat")
            || lower.starts_with("fix")
            || lower.starts_with("refactor")
        {
            Some(StepKind::Edit)
        } else if lower.starts_with("run")
            || lower.starts_with("exec")
            || lower.starts_with("test")
            || lower.starts_with("build")
            || lower.starts_with("compil")
            || lower.starts_with("cargo ")
            || lower.starts_with("npm ")
        {
            Some(StepKind::Command)
        } else if lower.starts_with("fetch")
            || lower.starts_with("brows")
            || lower.starts_with("http")
            || lower.starts_with("web")
        {
            Some(StepKind::Web)
        } else if lower.starts_with("think")
            || lower.starts_with("plan")
            || lower.starts_with("compar")
            || lower.starts_with("estimat")
            || lower.starts_with("extract")
        {
            Some(StepKind::Think)
        } else {
            Some(StepKind::Tool)
        }
    }

    /// Appends a newly observed live activity to `self.steps`, deduplicating consecutive identical
    /// labels, settling previous running entries, and capping the trail at [`MAX_SUBAGENT_STEPS`].
    pub fn record_activity(&mut self, activity: &str) {
        let trimmed = activity.trim();
        if trimmed.is_empty() {
            return;
        }
        let lower = trimmed.to_ascii_lowercase();
        let bare = lower.trim_end_matches(['.', '!', '\u{2026}']);
        let is_transient_error = (bare.contains("rate limit")
            || bare.starts_with("failed")
            || bare.ends_with(" failed")
            || bare.contains(" failed:")
            || bare.starts_with("timed out")
            || bare.ends_with(" timed out")
            || bare.contains(" timed out:")
            || bare.starts_with("error"))
            && !bare.contains("retried")
            && !bare.contains("recovered");
        let next_status = if is_transient_error { StepStatus::Failed } else { StepStatus::Running };
        if let Some(last) = self.steps.last_mut()
            && last.text.eq_ignore_ascii_case(trimmed)
        {
            last.status = next_status;
            return;
        }
        for step in &mut self.steps {
            if step.status == StepStatus::Running {
                step.status = StepStatus::Done;
            }
        }
        self.steps.push(SubagentStep {
            text: trimmed.to_owned(),
            kind: Self::infer_step_kind(trimmed),
            status: next_status,
        });
        if self.steps.len() > MAX_SUBAGENT_STEPS {
            let drop_n = self.steps.len() - MAX_SUBAGENT_STEPS;
            self.steps.drain(..drop_n);
        }
    }

    /// Marks all still-running entries in `self.steps` as finished (`Done` or `Failed`).
    pub fn settle_steps(&mut self, terminal_status: StepStatus) {
        let final_status = if terminal_status == StepStatus::Failed { StepStatus::Failed } else { StepStatus::Done };
        for step in &mut self.steps {
            if step.status == StepStatus::Running {
                step.status = final_status;
            }
        }
    }
}

/// Maximum single-line inline prompt length before a resolved card exposes an expandable drawer
/// so the full untruncated prompt or answer remains readable.
pub const STEP_PROMPT_INLINE_CHARS: usize = 120;

/// One question and the person's recorded answer from a resolved question card.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepPromptAnswer {
    /// Short label for the question when provided (e.g. `"Database"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    /// Full question text shown on the card.
    pub question: String,
    /// Formatted answer (picked option names and/or written text), empty when skipped/unanswered.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
}

/// Structured context from a resolved approval, permission, or question card, stored on a moment
/// step so the timeline shows what was asked inline and expands longer details on demand.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepPrompt {
    /// Prompt or subject of the card (omitted for plan cards where the plan tile sits directly
    /// above the moment).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Additional card context (command, script preview, folder, explanation) when distinct from
    /// `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// The choice label the person picked (e.g. `"Allow"`, `"Decline"`), or `None` for question
    /// forms and expired prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Question/answer pairs for a resolved or skipped question-form card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<StepPromptAnswer>,
    /// Whether the card expired before the person answered.
    #[serde(default, skip_serializing_if = "is_false")]
    pub expired: bool,
}

impl StepPrompt {
    pub fn is_expandable(&self) -> bool {
        if self.what.as_deref().is_some_and(|w| !w.trim().is_empty()) {
            return true;
        }
        if self.answers.len() > 1 {
            return true;
        }
        if let [only] = self.answers.as_slice() {
            return only.question.contains('\n')
                || only.question.chars().count() > STEP_PROMPT_INLINE_CHARS
                || only.answer.contains('\n')
                || only.answer.chars().count() > STEP_PROMPT_INLINE_CHARS;
        }
        self.title.contains('\n') || self.title.chars().count() > STEP_PROMPT_INLINE_CHARS
    }
}

/// Structured metadata for an MCP or host-plugin tool call shown at the top of an expanded step
/// drawer (without a shell `$` prompt).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepTool {
    /// MCP server or connector name when known (e.g. `"icebow"`, `"codex_apps"`, `"linear"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Canonical tool identifier (e.g. `"list_computers"`, `"github.create_pull_request"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Optional sanitized, bounded representation of the tool arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
}

impl StepTool {
    pub fn is_empty(&self) -> bool {
        self.name.trim().is_empty()
            && self.server.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.input.as_deref().is_none_or(|i| i.trim().is_empty())
    }

    /// Concise monospace header label for the tool call (e.g. `"icebow · list_computers"`).
    pub fn display_name(&self) -> String {
        let server = self.server.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let name = self.name.trim();
        match (server, name) {
            (Some(s), "") => s.to_owned(),
            (Some(s), n) => format!("{s} \u{00b7} {n}"),
            (None, n) => n.to_owned(),
        }
    }
}

/// Optional structured details attached to an agent timeline step (command/output drawer and/or
/// clickable file reference).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepDetail {
    /// Stable tool call id so later updates fold onto the same step in-place.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "is_step_done")]
    pub status: StepStatus,
    /// Semantic kind of this step (command, read, edit, search, think, tool, web, subagent, plan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StepKind>,
    /// Paired computer name when this step ran remotely (rendered as an inline host chip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    /// Shell command or tool query shown at the top of an expanded step drawer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Working directory where `command` ran, formatted compactly (`~/...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Bounded, ANSI-stripped command/tool output or diff preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Whether `output` was truncated to fit the storage budget.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
    /// Exit code reported for a command step, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// File referenced by this step (clickable to open in Icebow's file viewer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<StepFile>,
    /// Subagent or swarm delegation metadata when this step launched a subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Box<StepSubagent>>,
    /// Resolved approval, permission, or question card metadata for a moment step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Box<StepPrompt>>,
    /// Structured MCP / host-plugin tool metadata shown at the top of an expanded step drawer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<Box<StepTool>>,
    /// Unix timestamp (ms) when this step began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    /// Unix timestamp (ms) when this step completed or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
}

impl StepDetail {
    /// How long this step took, or has taken by `now_ms` while it runs.
    pub fn took_ms(&self, now_ms: u64) -> Option<u64> {
        let end = if self.status == StepStatus::Running { now_ms } else { self.finished_ms? };
        Some(end.saturating_sub(self.started_ms?))
    }

    pub fn is_expandable(&self) -> bool {
        self.command.as_deref().is_some_and(|text| !text.trim().is_empty())
            || self.output.as_deref().is_some_and(|text| !text.trim().is_empty())
            || self.exit_code.is_some()
            || self.tool.as_ref().is_some_and(|t| !t.is_empty())
            || self.subagent.as_ref().is_some_and(|s| s.brief.as_deref().is_some_and(|b| !b.trim().is_empty()))
            || self.prompt.as_ref().is_some_and(|p| p.is_expandable())
    }

    pub fn is_empty(&self) -> bool {
        self.id.is_empty()
            && self.status == StepStatus::Done
            && self.kind.is_none()
            && self.computer.is_none()
            && !self.is_expandable()
            && self.file.is_none()
            && self.subagent.is_none()
            && self.prompt.is_none()
            && self.tool.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum Item {
    CompletionReview {
        answer: u64,
        accepted: bool,
    },
    Step {
        text: String,
        #[serde(default, skip_serializing_if = "is_false")]
        moment: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<StepDetail>,
    },
    Withdrawn {
        held: String,
    },
    Said {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Delivery>,
        text: String,
        #[serde(default, with = "quotes")]
        about: Vec<Quote>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<HandedFile>,
    },
    Mentions {
        sessions: Vec<Mention>,
    },
    Message {
        text: String,
        #[serde(default)]
        turn: u64,
    },
    Note {
        text: String,
    },
    Visual {
        title: String,
        svg: String,
    },
    Canvas {
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        title: String,
        #[serde(default)]
        rev: u64,
    },
    /// Schema-validated native timeline card posted by a plugin (`sessions.post_card`).
    PluginCard {
        plugin: String,
        card_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        subtitle: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        body: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<crate::PluginCardBlock>,
        #[serde(default)]
        tone: crate::PluginCardTone,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<crate::PluginCardAction>,
    },
    /// Compact inline card linking to a bound `@provider` sidecar session in the Right Stage.
    Role {
        handle: String,
        label: String,
        #[serde(default)]
        agent: String,
        child: SessionId,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        asked: String,
        /// Peer host hosting this sidecar when it runs on another paired computer.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<HostId>,
        /// Display name of the peer computer hosting this sidecar.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computer: Option<String>,
    },
    /// Compact inline card in a parent session linking to a child session started via `start_session`.
    Spawned {
        child: SessionId,
        #[serde(default)]
        computer: String,
        #[serde(default)]
        here: bool,
        #[serde(default)]
        agent: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        model: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        effort: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        swapped_from: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        asked: String,
    },
    /// A picture the agent looked at, or a tool gave it, kept as it was then.
    Picture {
        file: HandedFile,
        /// The step that looked at it, by [`StepDetail::id`]; absent in older conversations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<String>,
    },
    /// The agent's to-do list, as it stands. Its tag stays "plan", the name kept conversations and
    /// older apps know it by.
    #[serde(rename = "plan")]
    Todos {
        items: Vec<Todo>,
    },
    /// A plan the agent put to the person to approve, kept in the conversation: where they answered
    /// it, or where the agent wrote it, for one that then asks only in words.
    Proposal {
        text: String,
    },
    Point {
        of: u64,
        #[serde(flatten)]
        point: Point,
    },
    Rewound {
        to: u64,
    },
    /// A context compaction event in the session timeline, folded in-place by `id`.
    Compacted {
        id: String,
        #[serde(default)]
        status: crate::CompactionStatus,
        #[serde(default)]
        trigger: crate::CompactionTrigger,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub held: String,
    pub turn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub cursor: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rewind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Listed", into = "Listed")]
pub struct Todo {
    pub text: String,
    pub state: TodoState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoState {
    Going,
    Done,
    /// Over without being done: the agent passed it by.
    Skipped,
    /// Over without being done: the agent could not do it.
    Failed,
    /// Not begun, and so any state added later that this Icebow does not know.
    #[default]
    #[serde(other)]
    Waiting,
}

/// A to-do as it goes to apps and is kept. One skipped or failed goes as done, with how it ended
/// beside it, so apps that know only waiting, going and done show it as over.
#[derive(Serialize, Deserialize)]
struct Listed {
    text: String,
    #[serde(default)]
    state: TodoState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<TodoState>,
}

impl From<Listed> for Todo {
    fn from(Listed { text, state, ended }: Listed) -> Self {
        let state = match (state, ended) {
            (TodoState::Done, Some(ended @ (TodoState::Skipped | TodoState::Failed))) => ended,
            _ => state,
        };
        Todo { text, state }
    }
}

impl From<Todo> for Listed {
    fn from(Todo { text, state }: Todo) -> Self {
        match state {
            TodoState::Skipped | TodoState::Failed => Listed { text, state: TodoState::Done, ended: Some(state) },
            _ => Listed { text, state, ended: None },
        }
    }
}
