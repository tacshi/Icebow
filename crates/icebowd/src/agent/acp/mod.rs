//! Running an ACP agent session: coordinating turns, options, steering, rewind, background tasks,
//! and wiring permissions, compaction, and next-prompt predictions over the stdio JSON-RPC wire.

mod compact;
mod guess;
mod permissions;
mod session;
mod transcript;
mod wire;

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::{AgentCommand, AgentOption, CompactMode, CompactionStatus, CompactionTrigger};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

pub(super) use self::session::fork;
use self::{
    compact::CompactKind,
    guess::Guess,
    permissions::{Pending, ToolCalls},
    session::{apply_mode_update, open, reconnect},
    wire::{HELLO, Heard, Refused, Wire, refusal, unable},
};
pub(crate) use self::{
    session::{Probed, TerminalLogin, probe, works},
    wire::is_agent_peer_pid,
};
use super::{
    Ask, Before, Did, Start,
    always::Allowed,
    dialect::Steering,
    ran::Ran,
    shape,
    tasks::{Noticed, Tasks},
};

const SAYING: Duration = Duration::from_millis(100);
const WROTE: Duration = Duration::from_secs(2);
const THOUGHT: Duration = Duration::from_secs(5);
const HEARTBEAT: Duration = Duration::from_secs(15);

const IDLE: Duration = Duration::from_secs(15 * 60);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(15);
const CANCEL_GRACE: Duration = Duration::from_secs(10);
const AGY_TRANSCRIPT_POLL: Duration = Duration::from_millis(500);

const PICTURE: u64 = 4 * 1024 * 1024;
const STEER: &str = "_session/steering";
const REWIND: &str = "_session/rewind";
const AGAIN: Duration = Duration::from_millis(500);
const STOP_TASK: &str = "_session/async_task/stop";
const MAX_READ_ONLY_CONTINUATIONS: u8 = 2;

fn refused(reason: &str) -> String {
    match reason {
        "busy" => "It is still working. Wait for it to finish, then try again.".to_owned(),
        "backgroundWork" => "Something it started still runs in the background. Stop that first.".to_owned(),
        "clearedContext" => "It cleared what it remembers since then, so it cannot go back that far.".to_owned(),
        "beforeCompaction" => "It summed up the conversation since then, so it cannot go back that far.".to_owned(),
        "" => "It could not go back.".to_owned(),
        other => format!("It could not go back: {other}."),
    }
}

/// One of the agent's own options being set in its session, whose answer is awaited.
struct Choosing {
    asked: u64,
    option: String,
    value: String,
    deadline: tokio::time::Instant,
}

/// Whether to ask the agent's session for `value`: one it offers and does not have yet, or any,
/// when it has not said what it offers, as an agent picking a session up again may not. If the
/// agent returned partial options that omitted the model option (e.g. a cold-start catalog fetch
/// timed out), still try applying a configured model rather than silently dropping it. When
/// `force` is set, re-send a valid offered choice even if `current` already matches.
fn wanted(options: &[AgentOption], option: &str, value: &str, force: bool) -> bool {
    if options.is_empty() {
        return true;
    }
    match options.iter().find(|offered| offered.id == option) {
        Some(offered) => {
            (force || offered.current != value) && offered.choices.iter().any(|choice| choice.value == value)
        }
        None => shape::is_model_option(options, option),
    }
}

/// Model-binding failure emitted by an agent executor in assistant prose instead of a JSON-RPC error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecutorModelError {
    /// No plan/LLM model was bound to the session (as Antigravity can emit on a cold `session/new`).
    MissingPlanModel,
    /// The session's bound model key vanished from the agent process's in-memory model catalog
    /// (e.g. after a periodic `fetchAvailableModels` refresh returned an empty/degraded catalog).
    UnknownModelKey,
}

/// Detects an agent executor error reporting a missing plan model or an unknown model key, while
/// ignoring ordinary assistant prose that merely quotes or discusses the error string.
fn detect_executor_model_error(message: &str) -> Option<ExecutorModelError> {
    let trimmed = message.trim();
    let body = trimmed.strip_prefix('\u{26a0}').unwrap_or(trimmed).trim();
    let lower = body.to_ascii_lowercase();
    if lower.starts_with("failed to construct executor: plan model not specified")
        || lower.starts_with("plan model not specified; you must specify a valid model")
    {
        return Some(ExecutorModelError::MissingPlanModel);
    }
    let unknown_model_prefix = lower.starts_with("failed to construct executor: unknown model key ")
        || lower.starts_with("agent executor error: generating and executing: unknown model key ")
        || lower.starts_with("agent executor error: unknown model key ")
        || lower.starts_with("generating and executing: unknown model key ")
        || lower.starts_with("unknown model key ");
    if unknown_model_prefix && (lower.ends_with(": model not found") || lower.ends_with(": model not found.")) {
        return Some(ExecutorModelError::UnknownModelKey);
    }
    None
}

fn has_model_options(options: &[AgentOption]) -> bool {
    options.iter().any(|option| shape::is_model_option(options, &option.id) && !option.choices.is_empty())
}

/// Formats a persistent executor model failure with the most specific available cause (backend
/// region/network/auth error from the agent log or stderr, empty model catalog, or model selection
/// refusal) so the person knows what to fix instead of seeing only the raw executor line.
fn describe_executor_model_error(
    kind: ExecutorModelError,
    raw_detail: &str,
    is_antigravity: bool,
    has_models: bool,
    backend_error: Option<&str>,
    model_refusal: Option<&str>,
) -> String {
    let agent = if is_antigravity { "Antigravity" } else { "The agent" };
    if let Some(cause) = backend_error.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = cause.to_ascii_lowercase();
        let summary = if lower.contains("location is not supported")
            || lower.contains("not available in your country")
            || lower.contains("not available in your region")
            || lower.contains("unsupported region")
            || lower.contains("unsupported country")
            || lower.contains("country or region")
            || lower.contains("ineligible")
        {
            format!(
                "{agent} is unavailable in your current network region ({cause}). \
                 Check your VPN or proxy region and try again."
            )
        } else if lower.contains("dial tcp")
            || lower.contains("connection refused")
            || lower.contains("connection reset")
            || lower.contains("i/o timeout")
            || lower.contains("timed out")
            || lower.contains("deadline exceeded")
            || lower.contains("no such host")
            || lower.contains("tls")
            || lower.contains("handshake")
            || lower.contains("proxyconnect")
            || lower.contains("network is unreachable")
            || lower.contains("lookup ")
            || lower.contains("eof")
        {
            format!(
                "{agent} could not reach its backend to load models ({cause}). \
                 Check your network, proxy, or VPN and try again."
            )
        } else if lower.contains("not logged in")
            || lower.contains("unauthenticated")
            || lower.contains("code 401")
            || lower.contains("invalid_grant")
        {
            format!(
                "{agent} could not authenticate to load models ({cause}). \
                 Sign in again in Settings \u{2192} Agents and try again."
            )
        } else {
            format!(
                "{agent} could not load its model catalog ({cause}). \
                 Check your network, proxy/VPN region, or account and try again."
            )
        };
        return format!("{summary} ({raw_detail})");
    }
    if !has_models {
        return format!(
            "{agent} loaded no available models for this session \u{2014} check your network, \
             proxy/VPN region, or account eligibility and try again. ({raw_detail})"
        );
    }
    if let Some(refusal) = model_refusal.map(str::trim).filter(|s| !s.is_empty()) {
        return format!(
            "{agent} rejected the selected model ({refusal}). Pick another model and try again. ({raw_detail})"
        );
    }
    match kind {
        ExecutorModelError::MissingPlanModel => format!(
            "{agent} could not start with the selected model ({raw_detail}). \
             Try choosing a model again or starting a new session."
        ),
        ExecutorModelError::UnknownModelKey => format!(
            "{agent}'s model catalog no longer recognizes the selected model ({raw_detail}). \
             Pick another model or try again in a few minutes."
        ),
    }
}

/// Each option whose value `now` differs from the one known `before`, with its new value.
fn switched(before: &[AgentOption], now: &[AgentOption]) -> Vec<(String, String)> {
    let changed = |option: &&AgentOption| before.iter().any(|was| was.id == option.id && was.current != option.current);
    now.iter()
        .filter(changed)
        .filter(|option| !option.current.is_empty())
        .map(|option| (option.id.clone(), option.current.clone()))
        .collect()
}

#[derive(Clone)]
struct Said {
    turn: u64,
    of: Option<u64>,
    text: String,
    files: Vec<std::path::PathBuf>,
    wakes: bool,
}

fn picture(file: &std::path::Path) -> Option<Value> {
    let ending = file.extension()?.to_string_lossy().to_lowercase();
    let kind = match ending.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    std::fs::metadata(file).ok().filter(|about| about.is_file() && about.len() <= PICTURE)?;
    let data = icebow_proto::Bytes(std::fs::read(file).ok()?);
    Some(json!({ "type": "image", "mimeType": kind, "data": data }))
}

impl Said {
    fn prompt(&self, pictures: bool) -> Vec<Value> {
        let with = |file: &std::path::PathBuf| {
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let link = json!({ "type": "resource_link", "uri": crate::attached::address(file), "name": name });
            std::iter::once(link).chain(picture(file).filter(|_| pictures))
        };
        let text =
            (!self.text.is_empty() || self.files.is_empty()).then(|| json!({ "type": "text", "text": self.text }));
        text.into_iter().chain(self.files.iter().flat_map(with)).collect()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

fn did_of(shown: shape::Shown) -> Did {
    match shown {
        shape::Shown::Step { text, detail, update } => Did::Step { text, detail, update },
        shape::Shown::Moment(moment) => Did::Moment(moment),
        shape::Shown::Said(words) => Did::Said(words),
        shape::Shown::Picture(picture) => Did::Picture(picture),
        shape::Shown::Todos(items) => Did::Todos(items),
        shape::Shown::Proposal(plan) => Did::Proposal(plan),
        shape::Shown::Compaction(event) => Did::Compaction(event),
        shape::Shown::Busy(busy) => Did::Busy(busy),
    }
}

#[derive(Default)]
struct Speaking {
    seen: shape::Turn,
    passed: Option<tokio::time::Instant>,
    /// When throttled streamed words should be flushed if no later chunk emits them first.
    flush_saying: Option<tokio::time::Instant>,
    quiet: Option<tokio::time::Instant>,
    /// Last time a timeline `Did` or throttled `Did::Heartbeat` was emitted during this turn.
    last_heartbeat: Option<tokio::time::Instant>,
    /// A plan the agent wrote for the person to review, held until its turn ends.
    proposed: Option<String>,
    /// Whether this turn produced any tool step, plan, or picture before ending.
    had_steps: bool,
}

fn has_non_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

/// Whether an ACP `session/update` carries real forward progress (streaming command output,
/// thought/message chunks, or plan updates) even when `shape::Turn` folds or suppresses it from
/// emitting a duplicate timeline `Did`.
fn is_substantive_progress(update: &Value) -> bool {
    match update["sessionUpdate"].as_str() {
        Some("tool_call_update") => {
            ["content", "rawOutput", "output", "stdout", "stderr", "delta", "locations", "diff"]
                .iter()
                .any(|key| update.get(*key).is_some_and(has_non_empty_value))
        }
        Some("agent_message_chunk" | "agent_message" | "agent_thought_chunk" | "agent_thought") => {
            update.get("content").and_then(|c| c.get("text").or(Some(c))).is_some_and(has_non_empty_value)
        }
        Some("plan") => true,
        _ => false,
    }
}

/// What a turn that ended on a plan the agent wrote for the person to review comes to: while the
/// agent is set to plan, the person is asked to approve it, as an agent that asks would ask them,
/// since it asks only in words; else the plan is kept in the conversation as written.
fn ended_on(plan: String, options: &[AgentOption], turn: u64) -> Did {
    match shape::planning(options) {
        Some(modes) => Did::Planned { request: shape::approval(&plan, modes, turn), option: modes.id.clone() },
        None => Did::Proposal(plan),
    }
}

impl Speaking {
    /// A turn about to be spoken, already knowing which background tasks it waits on.
    fn new(words: super::Words, tasks_waiting: Option<String>) -> Self {
        Self::with_subagents(words, tasks_waiting, shape::RunningSubagents::default())
    }

    /// A turn about to be spoken, carrying any async subagents still running from earlier turns.
    fn with_subagents(words: super::Words, tasks_waiting: Option<String>, carried: shape::RunningSubagents) -> Self {
        let mut seen = shape::Turn::with_words_and_subagents(words, carried);
        drop(seen.set_tasks_waiting(tasks_waiting));
        Self { seen, ..Self::default() }
    }

    fn has_running_non_swarm_subagent(&self) -> bool {
        self.seen.has_running_non_swarm_subagent()
    }

    fn take_running_subagents(&mut self) -> shape::RunningSubagents {
        self.seen.take_running_subagents()
    }

    fn finish_running_subagents(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        for shown in self.seen.finish_running_subagents() {
            did(turn, did_of(shown));
        }
    }

    fn finish_non_swarm_subagents(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        for shown in self.seen.finish_non_swarm_subagents() {
            did(turn, did_of(shown));
        }
    }

    fn finish_non_subagent_steps(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        for shown in self.seen.finish_non_subagent_steps() {
            did(turn, did_of(shown));
        }
    }

    fn apply_transcript_event(&mut self, turn: u64, event: transcript::TranscriptEvent, did: &impl Fn(u64, Did)) {
        match event {
            transcript::TranscriptEvent::Spawned { agent_id, role } => {
                if let Some(shown) = self.seen.bind_subagent_id(&agent_id, role.as_deref()) {
                    did(turn, did_of(shown));
                }
            }
            transcript::TranscriptEvent::Completed { agent_id, role, result } => {
                for shown in
                    self.seen.complete_subagent(&agent_id, role.as_deref(), icebow_proto::StepStatus::Done, result)
                {
                    did(turn, did_of(shown));
                }
            }
        }
    }

    /// When throttled streamed words are due to be flushed.
    fn saying_at(&self) -> Option<tokio::time::Instant> {
        self.flush_saying
    }

    /// When the agent has been quiet long enough for what it wrote to be shown as it stands.
    fn quiet_at(&self) -> Option<tokio::time::Instant> {
        self.quiet
    }

    /// Whether the turn has come to no words and no plan.
    fn said_nothing(&self) -> bool {
        self.seen.message().trim().is_empty() && self.proposed.is_none()
    }

    /// Shows what the agent has said so far, before the person's next words break into the turn.
    fn interrupted(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.flush_saying = None;
        if let Some(before) = self.seen.said() {
            self.passed = None;
            did(turn, did_of(before));
        }
    }

    /// What an update shows while the agent compacts its conversation, which speaks no words.
    fn compacting(&mut self, update: &Value) -> Vec<shape::Shown> {
        self.seen.shown(update)
    }

    /// The name of Icebow's own tool if `call` is one written in a form Icebow does not know.
    fn ours(&mut self, call: &str, busy: &str) -> Option<String> {
        self.seen.ours(call, busy)
    }

    /// The turn's last message and the plan it ended on, taken out of it.
    fn end(&mut self) -> (String, Option<String>) {
        self.flush_saying = None;
        self.quiet = None;
        (self.seen.take_message(), self.proposed.take())
    }

    fn heard(&mut self, turn: u64, update: &Value, did: &impl Fn(u64, Did)) {
        let now = tokio::time::Instant::now();
        let mut emitted_activity = false;
        for shown in self.seen.shown(update) {
            match shown {
                shape::Shown::Proposal(plan) => {
                    self.had_steps = true;
                    self.proposed = Some(plan);
                    emitted_activity = true;
                }
                shown => {
                    if matches!(shown, shape::Shown::Said(_) | shape::Shown::Step { update: false, .. }) {
                        self.flush_saying = None;
                        self.passed = None;
                    }
                    if matches!(shown, shape::Shown::Step { .. } | shape::Shown::Picture(_)) {
                        self.had_steps = true;
                    }
                    did(turn, did_of(shown));
                    emitted_activity = true;
                }
            }
        }
        let kind = update["sessionUpdate"].as_str();
        let writing = matches!(kind, Some("agent_message_chunk" | "agent_message"));
        let quiet = match kind {
            Some("agent_message_chunk" | "agent_message") => Some(WROTE),
            Some("agent_thought_chunk" | "agent_thought") => Some(THOUGHT),
            _ => None,
        };
        if let Some(quiet) = quiet {
            self.quiet = Some(now + quiet);
        }
        if writing && let Some(words) = self.seen.saying() {
            let due = self.passed.is_none_or(|passed| now.saturating_duration_since(passed) >= SAYING);
            if due {
                did(turn, Did::Saying(words));
                self.passed = Some(now);
                self.flush_saying = None;
                emitted_activity = true;
            } else if self.flush_saying.is_none() {
                self.flush_saying = Some(self.passed.map_or(now, |passed| passed + SAYING));
            }
        }
        if emitted_activity {
            self.last_heartbeat = Some(now);
        } else if is_substantive_progress(update)
            && self.last_heartbeat.is_none_or(|at| now.saturating_duration_since(at) >= HEARTBEAT)
        {
            self.last_heartbeat = Some(now);
            did(turn, Did::Heartbeat);
        }
    }

    /// Emits any streamed words held back by the [`SAYING`] throttle so trailing chunks never
    /// stay hidden while the agent pauses or waits on background work.
    fn flush_saying(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.flush_saying = None;
        if let Some(words) = self.seen.saying() {
            did(turn, Did::Saying(words));
            self.passed = Some(tokio::time::Instant::now());
        }
    }

    fn quieted(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.quiet = None;
        if self.flush_saying.is_some() {
            self.flush_saying(turn, did);
        }
        if let Some(shown) = self.seen.quiet() {
            did(turn, did_of(shown));
        }
    }

    fn tasks_changed(&mut self, turn: u64, waiting: Option<String>, did: &impl Fn(u64, Did)) {
        if let Some(shown) = self.seen.set_tasks_waiting(waiting) {
            did(turn, did_of(shown));
        }
    }
}

/// How Icebow waits for an in-flight `session/prompt` turn to finish.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptWait {
    /// ACP v1: waiting for the blocking `session/prompt` RPC answer (`id`).
    Response(u64),
    /// ACP v2: `session/prompt` acknowledges insertion (`ack: Some(id)` -> `None`), and the
    /// foreground turn finishes when an idle `state_update` arrives. When `steered` is true, an
    /// `idle` update from the preceding prompt arriving before `ack` clears does not finish the
    /// turn prematurely.
    State { ack: Option<u64>, saw_active: bool, steered: bool },
    /// Current prompt finished; draining any `follow` / `steering` messages before idle.
    Draining,
}

impl PromptWait {
    pub(super) fn start(asked: u64, is_v2: bool) -> Self {
        if is_v2 { Self::State { ack: Some(asked), saw_active: false, steered: false } } else { Self::Response(asked) }
    }

    fn steer(asked: u64, is_v2: bool) -> Self {
        if is_v2 { Self::State { ack: Some(asked), saw_active: false, steered: true } } else { Self::Response(asked) }
    }

    fn matches_answer(self, id: u64) -> bool {
        matches!(self, Self::Response(asked) | Self::State { ack: Some(asked), .. } if asked == id)
    }

    fn is_active(self) -> bool {
        !matches!(self, Self::Draining)
    }

    fn mark_active(&mut self) {
        if let Self::State { saw_active, .. } = self {
            *saw_active = true;
        }
    }

    fn should_finish_on_idle(self, update: &Value) -> bool {
        match self {
            Self::State { ack: Some(_), steered: true, .. } => false,
            Self::State { ack, saw_active, .. } => {
                ack.is_none() || saw_active || update.get("stopReason").is_some_and(|v| !v.is_null())
            }
            Self::Response(_) | Self::Draining => false,
        }
    }
}

fn state_update_result(update: &Value) -> Result<Value, Refused> {
    if update["stopReason"] == "error" {
        let err = if update["error"].is_object() {
            update["error"].clone()
        } else {
            json!({ "message": "The agent failed." })
        };
        return Err(refusal(&err));
    }
    Ok(update.clone())
}

enum Doing {
    Idle,
    Prompted {
        turn: u64,
        wait: PromptWait,
        speaking: Speaking,
    },
    Compacting {
        turn: u64,
        compaction_id: String,
        trigger: CompactionTrigger,
        wait: PromptWait,
        kind: CompactKind,
        speaking: Speaking,
        saw_native_update: bool,
        instructions: Option<String>,
        allow_handoff_fallback: bool,
    },
    OnItsOwn {
        turn: u64,
        speaking: Speaking,
    },
    Guessing {
        turn: u64,
        state: Guess,
        seen: shape::Turn,
    },
}

struct Session {
    wire: Wire,
    id: String,
    /// A separate session on the same wire used only for next-prompt predictions (`Guessing::Aside`).
    guesser: Option<String>,
    /// Whether this agent supports both `additionalDirectories` and `session/load` or
    /// `session/resume`, so Icebow can auto-reconnect after a turn when folders change.
    can_reconnect_for_folders: bool,
}

/// Net added/removed context repositories since the last message sent to the agent.
#[derive(Default)]
struct FolderDeltas {
    entries: Vec<(PathBuf, String, bool)>,
}

impl FolderDeltas {
    fn record_added(&mut self, name: String, path: PathBuf) {
        if let Some(pos) = self.entries.iter().position(|(p, _, _)| *p == path) {
            if !self.entries[pos].2 {
                self.entries.remove(pos);
            }
            return;
        }
        self.entries.push((path, name, true));
    }

    fn record_removed(&mut self, name: String, path: PathBuf) {
        if let Some(pos) = self.entries.iter().position(|(p, _, _)| *p == path) {
            if self.entries[pos].2 {
                self.entries.remove(pos);
            }
            return;
        }
        self.entries.push((path, name, false));
    }

    fn take_notice(&mut self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let entries = std::mem::take(&mut self.entries);
        let added: Vec<String> =
            entries.iter().filter(|(_, _, add)| *add).map(|(p, n, _)| format!("{n} ({})", p.display())).collect();
        let removed: Vec<String> =
            entries.iter().filter(|(_, _, add)| !*add).map(|(p, n, _)| format!("{n} ({})", p.display())).collect();
        let mut parts = Vec::new();
        if !added.is_empty() {
            let label = if added.len() == 1 { "added repository" } else { "added repositories" };
            parts.push(format!("{label}: {}", added.join(", ")));
        }
        if !removed.is_empty() {
            let label = if removed.len() == 1 { "removed repository" } else { "removed repositories" };
            parts.push(format!("{label}: {}", removed.join(", ")));
        }
        Some(format!("[Session context updated — {}.]", parts.join("; ")))
    }
}

enum Next {
    Ask(Ask),
    Closed,
    Quiet,
}

async fn next(asks: &mut UnboundedReceiver<Ask>, quiet: bool) -> Next {
    let ask = if quiet {
        match tokio::time::timeout(IDLE, asks.recv()).await {
            Ok(ask) => ask,
            Err(_) => return Next::Quiet,
        }
    } else {
        asks.recv().await
    };
    ask.map_or(Next::Closed, Next::Ask)
}

async fn heard(session: &mut Option<Session>) -> Result<Heard> {
    match session {
        Some(session) => session.wire.hear().await,
        None => std::future::pending().await,
    }
}

fn wire(session: &mut Option<Session>) -> Result<&mut Wire> {
    session.as_mut().map(|session| &mut session.wire).context("the agent is not open")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EmptyPromptEnd {
    Finish,
    ContinueReadOnly(String),
    Failed(&'static str),
}

fn decide_empty_prompt_end(
    ended: &Value,
    read_only: bool,
    read_only_denied: Option<String>,
    read_only_continuations: u8,
) -> EmptyPromptEnd {
    let cancelled = ended["stopReason"].as_str() == Some("cancelled");
    if let Some(reason) = read_only_denied
        && read_only_continuations < MAX_READ_ONLY_CONTINUATIONS
    {
        return EmptyPromptEnd::ContinueReadOnly(reason);
    }
    if cancelled || (read_only && read_only_continuations > 0) {
        let why = if read_only && read_only_continuations > 0 {
            "Stopped before replying after a read-only command was blocked. Reply to continue."
        } else {
            "Stopped before replying \u{2014} the turn was cancelled. Reply to continue."
        };
        return EmptyPromptEnd::Failed(why);
    }
    EmptyPromptEnd::Finish
}

struct Runner<F> {
    command: Vec<String>,
    start: Start,
    did: F,
    session: Option<Session>,
    options: Vec<AgentOption>,
    commands: Vec<AgentCommand>,
    legacy_modes: bool,
    legacy_models: bool,
    /// What the person chose of the agent's options and its session does not have yet, in order.
    chosen: VecDeque<(String, String)>,
    /// Options from `chosen` skipped because the agent had not offered that option or choice yet
    /// (for example, Antigravity cold-start omitting tier-gated `auto` mode until tier loads);
    /// promoted back into `chosen` once a later `config_option_update` offers them.
    deferred_chosen: Vec<(String, String)>,
    choosing: Option<Choosing>,
    tasks: Tasks,
    /// Running async subagents carried across turn boundaries so later polls, kills, or
    /// `async_task_*` updates resolve their original timeline steps in place.
    running_subagents: shape::RunningSubagents,
    /// Incremental watcher for Antigravity's `transcript.jsonl`, active only while Antigravity has
    /// running non-swarm async subagents whose completions are not emitted over ACP.
    agy_transcript: Option<transcript::AgyTranscript>,
    subagent_poll_at: Option<tokio::time::Instant>,
    ran: Ran,
    tool_calls: ToolCalls,
    waiting: VecDeque<Said>,
    pending_compact: Option<(u64, String, Option<String>, CompactMode)>,
    steering: HashMap<u64, Said>,
    follow: VecDeque<Said>,
    doing: Doing,
    last: u64,
    answering: Option<u64>,
    open: bool,
    /// What the agent asked the person and waits to hear, in or after a turn.
    pending: Vec<Pending>,
    asked_for: u32,
    /// What the person let the agent run without asking, for the rest of the session.
    allowed: Allowed,
    /// Deadline while Icebow waits for an in-flight `session/cancel` to unwind the running turn.
    stopping: Option<tokio::time::Instant>,
    /// Whether the person allowed all the agent asks while it plans, until it is done planning.
    allowed_while_planning: bool,
    /// What came before in the session, told with what the person says first to an agent that
    /// opened its session afresh.
    before: Option<Before>,
    /// What the person last asked and what the agent last replied, carried into an aside guess.
    last_said: String,
    last_replied: String,
    /// Tokens of context the session last said it holds, 0 while unknown.
    context_used: u64,
    /// An in-flight side-session `session/new` whose guess was abandoned before it opened.
    opening_guesser: Option<u64>,
    /// An in-flight side-session `session/prompt` cancelled when real work resumed.
    cancelling_guesser: Option<u64>,
    /// Reason for the latest read-only permission denial in the active turn, used to recover when
    /// an agent (such as Antigravity) cancels the entire turn on permission rejection.
    read_only_denied: Option<String>,
    /// Number of automatic read-only continuations already issued in the active turn.
    read_only_continuations: u8,
    /// Whether the person answered a plan approval card during the active turn (a rejected plan
    /// ends with `stopReason: "cancelled"` and no prose, which should finish cleanly in plan mode).
    plan_answered: bool,
    /// Whether the next `choose()` pass should explicitly send the model option even if the
    /// agent's reported `currentValue` already matches (fresh Antigravity `session/new` guard or
    /// recovery after `plan model not specified`).
    confirm_model: bool,
    /// Latest full option list requested by Icebow Settings/session preferences, retained so a
    /// recycled agent process re-applies model, mode, and effort choices after resuming.
    last_chosen: Vec<(String, String)>,
    /// Latest model `(option_id, value)` requested by Icebow Settings/session preferences.
    desired_model: Option<(String, String)>,
    /// Prompt currently running in `Doing::Prompted`, retained for a one-shot retry if the agent's
    /// executor fails to start because no plan model was bound yet.
    active_said: Option<Said>,
    /// Turn number that already triggered a one-shot missing-plan-model retry.
    retried_model_turn: Option<u64>,
    /// Latest refusal returned when applying a model option via `session/set_config_option` or
    /// `session/set_model`, surfaced if the turn still fails with a missing plan model.
    last_model_error: Option<String>,
    /// Whether the live agent wire should reconnect via `session/resume`/`session/load` with
    /// updated `additionalDirectories` as soon as the session settles to idle.
    needs_folder_reconnect: bool,
    /// Net folder additions/removals not yet communicated to the agent in a prompt or steer.
    folder_deltas: FolderDeltas,
}

impl<F: Fn(u64, Did)> Runner<F> {
    async fn go(&mut self, asks: &mut UnboundedReceiver<Ask>) -> Result<()> {
        loop {
            if self.needs_folder_reconnect && self.can_reconnect_for_folders_now() {
                self.reconnect_for_folders().await;
                continue;
            }
            if matches!(self.doing, Doing::Idle) && self.choosing.is_none() {
                if let Some(said) = self.waiting.pop_front() {
                    self.begin(said).await?;
                    continue;
                }
                if let Some((turn, compaction_id, instructions, mode)) = self.pending_compact.take() {
                    self.compact(turn, compaction_id, instructions, mode).await?;
                    continue;
                }
            }
            if !self.open && matches!(self.doing, Doing::Idle) && !self.tasks.busy() && self.choosing.is_none() {
                return Ok(());
            }
            let quiet = matches!(self.doing, Doing::Idle) && !self.tasks.busy() && self.pending.is_empty();
            let guess = match self.doing {
                Doing::Guessing { state: Guess::Waiting(at), .. } => Some(at),
                _ => None,
            };
            let flush_saying = match &self.doing {
                Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => speaking.saying_at(),
                Doing::Idle | Doing::Compacting { .. } | Doing::Guessing { .. } => None,
            };
            let stilled = match &self.doing {
                Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => speaking.quiet_at(),
                Doing::Idle | Doing::Compacting { .. } | Doing::Guessing { .. } => None,
            };
            let choosing_at = self.choosing.as_ref().map(|choosing| choosing.deadline);
            let cancel_at = self.stopping;
            let watching_agy_subagents = self.agy_transcript.is_some() && self.has_running_non_swarm_subagent();
            if watching_agy_subagents {
                if self.subagent_poll_at.is_none() {
                    self.subagent_poll_at = Some(tokio::time::Instant::now() + AGY_TRANSCRIPT_POLL);
                }
            } else {
                self.subagent_poll_at = None;
            }
            let subagent_poll_at = self.subagent_poll_at;
            tokio::select! {
                heard = heard(&mut self.session) => match heard {
                    Ok(heard) => self.heard(heard).await?,
                    Err(why) if self.working() => return Err(why),
                    Err(_) => self.lost(),
                },
                came = next(asks, quiet), if self.open => match came {
                    Next::Ask(ask) => self.asked(ask).await?,
                    Next::Closed => {
                        self.open = false;
                        if !self.working() {
                            return Ok(());
                        }
                    }
                    Next::Quiet => return Ok(()),
                },
                () = tokio::time::sleep_until(guess.unwrap_or_else(tokio::time::Instant::now)), if guess.is_some() => {
                    self.guess().await;
                }
                () = tokio::time::sleep_until(flush_saying.unwrap_or_else(tokio::time::Instant::now)), if flush_saying.is_some() => {
                    if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } = &mut self.doing {
                        speaking.flush_saying(*turn, &self.did);
                    }
                }
                () = tokio::time::sleep_until(stilled.unwrap_or_else(tokio::time::Instant::now)), if stilled.is_some() => {
                    if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } = &mut self.doing {
                        speaking.quieted(*turn, &self.did);
                    }
                }
                () = tokio::time::sleep_until(choosing_at.unwrap_or_else(tokio::time::Instant::now)), if choosing_at.is_some() => {
                    if let Some(choosing) = self.choosing.take() {
                        crate::host_log!(
                            "agent timed out applying option {}={}; continuing",
                            choosing.option,
                            choosing.value
                        );
                        self.choose().await;
                    }
                }
                () = tokio::time::sleep_until(cancel_at.unwrap_or_else(tokio::time::Instant::now)), if cancel_at.is_some() => {
                    self.finish_stop(true);
                }
                () = tokio::time::sleep_until(subagent_poll_at.unwrap_or_else(tokio::time::Instant::now)), if subagent_poll_at.is_some() => {
                    self.subagent_poll_at = None;
                    self.poll_agy_transcript();
                }
            }
        }
    }

    fn has_running_non_swarm_subagent(&self) -> bool {
        match &self.doing {
            Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => {
                speaking.has_running_non_swarm_subagent()
            }
            Doing::Idle | Doing::Compacting { .. } | Doing::Guessing { .. } => {
                self.running_subagents.has_running_non_swarm()
            }
        }
    }

    fn poll_agy_transcript(&mut self) {
        let Some(watch) = self.agy_transcript.as_mut() else {
            return;
        };
        let events = watch.poll();
        if events.is_empty() {
            return;
        }
        match &mut self.doing {
            Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } => {
                let turn = *turn;
                for event in events {
                    speaking.apply_transcript_event(turn, event, &self.did);
                }
            }
            Doing::Idle | Doing::Compacting { .. } | Doing::Guessing { .. } => {
                for event in events {
                    match event {
                        transcript::TranscriptEvent::Spawned { agent_id, role } => {
                            if let Some(shown) = self.running_subagents.bind_subagent_id(&agent_id, role.as_deref()) {
                                (self.did)(self.last, did_of(shown));
                            }
                        }
                        transcript::TranscriptEvent::Completed { agent_id, role, result } => {
                            for shown in self.running_subagents.complete_subagent(
                                &agent_id,
                                role.as_deref(),
                                icebow_proto::StepStatus::Done,
                                result,
                            ) {
                                (self.did)(self.last, did_of(shown));
                            }
                        }
                    }
                }
            }
        }
    }

    fn is_v2(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.wire.dialect.is_v2())
    }

    fn working(&self) -> bool {
        matches!(self.doing, Doing::Prompted { .. } | Doing::Compacting { .. } | Doing::OnItsOwn { .. })
    }

    fn is_stopping(&self) -> bool {
        self.stopping.is_some()
    }

    fn finish_stop(&mut self, timed_out: bool) {
        self.stopping = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.active_said = None;
        self.tool_calls.clear();
        match std::mem::replace(&mut self.doing, Doing::Idle) {
            Doing::Prompted { turn, mut speaking, .. } | Doing::OnItsOwn { turn, mut speaking } => {
                speaking.finish_running_subagents(turn, &self.did);
                for shown in self.running_subagents.finish_all() {
                    (self.did)(turn, did_of(shown));
                }
                let (message, plan) = speaking.end();
                if !message.is_empty() {
                    (self.did)(turn, Did::Said(message));
                }
                if let Some(plan) = plan {
                    (self.did)(turn, Did::Proposal(plan));
                }
                self.start.words.clear();
                (self.did)(turn, Did::Stopped);
                self.follow.clear();
                self.steering.clear();
            }
            Doing::Compacting { turn, compaction_id, trigger, .. } => {
                for shown in self.running_subagents.finish_all() {
                    (self.did)(turn, did_of(shown));
                }
                self.start.words.clear();
                (self.did)(
                    turn,
                    Did::Compaction(super::CompactionEvent {
                        id: compaction_id,
                        status: CompactionStatus::Cancelled,
                        trigger,
                        summary: String::new(),
                        error: None,
                    }),
                );
                (self.did)(turn, Did::Stopped);
            }
            Doing::Idle | Doing::Guessing { .. } => {
                for shown in self.running_subagents.finish_all() {
                    (self.did)(self.last, did_of(shown));
                }
            }
        }
        if timed_out {
            crate::host_log!(
                "agent did not acknowledge session/cancel within {:?}; resetting connection",
                CANCEL_GRACE
            );
            self.lost();
        }
    }

    fn lost(&mut self) {
        self.session = None;
        self.choosing = None;
        self.stopping = None;
        self.legacy_modes = false;
        self.legacy_models = false;
        self.doing = Doing::Idle;
        self.pending.clear();
        self.steering.clear();
        self.follow.clear();
        self.opening_guesser = None;
        self.cancelling_guesser = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.confirm_model = false;
        self.active_said = None;
        self.retried_model_turn = None;
        self.last_model_error = None;
        self.needs_folder_reconnect = false;
        self.tool_calls.clear();
        self.running_subagents.clear();
        self.agy_transcript = None;
        self.subagent_poll_at = None;
        for option in &mut self.options {
            option.current.clear();
        }
        self.chosen = self.last_chosen.clone().into();
        self.deferred_chosen.clear();
        if !self.tasks.listed().is_empty() {
            self.tasks = Tasks::default();
            (self.did)(self.last, Did::Tasks(Vec::new()));
        }
    }

    fn apply_opened(&mut self, opened: session::Opened) -> bool {
        let turn = self.last;
        (self.did)(turn, Did::AgentSession(opened.id.clone()));
        let kept = opened.over.is_none();
        let afresh = self.start.agent_session.is_none() || !kept;
        self.start.agent_session = Some(opened.id.clone());
        if afresh {
            if self.before.is_none() {
                self.before = self.start.before.take();
            }
        } else {
            self.start.before = None;
        }
        if let Some(over) = opened.over {
            let told = if self.before.is_some() { ", told what came before" } else { " and remembers nothing of it" };
            (self.did)(turn, Did::Step { text: format!("{over}{told}"), detail: None, update: false });
        }
        (self.did)(turn, Did::Forks(opened.forks));
        if !opened.replayed.is_empty() {
            (self.did)(turn, Did::Replayed(opened.replayed));
        }
        // Nothing said of its options is not that it offers none: what is known of them is kept.
        self.legacy_modes = opened.legacy_modes;
        self.legacy_models = opened.legacy_models;
        if !opened.options.is_empty() {
            self.offered(opened.options);
            (self.did)(turn, Did::Offers(self.options.clone()));
        }
        if !opened.commands.is_empty() {
            self.commands = opened.commands.clone();
            (self.did)(turn, Did::Commands(opened.commands));
        }
        if let Some(usage) = opened.usage {
            self.context_used = usage.used;
            (self.did)(turn, Did::ContextUsage(usage));
        }
        if let Some(name) = opened.name {
            (self.did)(turn, Did::Named(name));
        }
        (self.did)(turn, Did::Steers(opened.wire.dialect.steering != Steering::Waits));
        self.confirm_model |= afresh && opened.wire.dialect.confirm_model_on_open;
        self.agy_transcript = opened
            .wire
            .dialect
            .is_antigravity
            .then(|| transcript::AgyTranscript::for_session(&self.command, &opened.id))
            .flatten();
        self.subagent_poll_at = None;
        self.session = Some(Session {
            wire: opened.wire,
            id: opened.id,
            guesser: None,
            can_reconnect_for_folders: opened.can_reconnect_for_folders,
        });
        kept
    }

    async fn opened(&mut self) -> Result<bool> {
        if self.session.is_some() {
            return Ok(true);
        }
        let opened = open(&self.command, &self.start).await?;
        Ok(self.apply_opened(opened))
    }

    fn can_reconnect_for_folders_now(&self) -> bool {
        matches!(self.doing, Doing::Idle | Doing::Guessing { .. })
            && self.choosing.is_none()
            && !self.tasks.busy()
            && self.pending.is_empty()
            && !self.has_running_non_swarm_subagent()
    }

    async fn reconnect_for_folders(&mut self) {
        self.needs_folder_reconnect = false;
        if matches!(self.doing, Doing::Guessing { .. }) {
            self.abandon_guess().await;
            self.doing = Doing::Idle;
        }
        if !self.session.as_ref().is_some_and(|session| session.can_reconnect_for_folders) {
            return;
        }
        if self.start.agent_session.is_none() {
            return;
        }
        self.session = None;
        self.choosing = None;
        self.opening_guesser = None;
        self.cancelling_guesser = None;
        self.agy_transcript = None;
        self.subagent_poll_at = None;
        for option in &mut self.options {
            option.current.clear();
        }
        self.chosen = self.last_chosen.clone().into();
        self.deferred_chosen.clear();
        match reconnect(&self.command, &self.start).await {
            Ok(opened) => {
                self.apply_opened(opened);
                self.choose().await;
            }
            Err(why) => {
                crate::host_log!("could not reconnect agent after updating session folders: {why:#}");
            }
        }
    }

    fn prepend_folder_notice(&mut self, said: &mut Said) {
        if let Some(notice) = self.folder_deltas.take_notice() {
            said.text = if said.text.is_empty() { notice } else { format!("{notice}\n\n{}", said.text) };
        }
    }

    async fn rewind(&mut self, cursor: &str) -> Result<(), String> {
        if self.working() {
            return Err(refused("busy"));
        }
        self.abandon_guess().await;
        self.doing = Doing::Idle;
        if !self.opened().await.map_err(|why| format!("{why:#}"))? {
            return Err("The agent could not pick up this session, so it cannot go back in it.".to_owned());
        }
        let session = self.session.as_mut().ok_or_else(|| refused(""))?;
        let asked = json!({ "sessionId": session.id, "cursorId": cursor });
        for tries in 1..=3 {
            let said = session.wire.call(REWIND, asked.clone(), HELLO).await.map_err(|why| format!("{why:#}"))?;
            if said["rewound"] == true {
                return Ok(());
            }
            let reason = said["reason"].as_str().unwrap_or_default();
            if reason != "busy" || tries == 3 {
                return Err(refused(reason));
            }
            tokio::time::sleep(AGAIN).await;
        }
        Err(refused("busy"))
    }

    fn fallback_model_option(&self) -> Option<(String, String)> {
        let opt = self.options.iter().find(|option| shape::is_model_option(&self.options, &option.id))?;
        let value = (!opt.current.is_empty())
            .then(|| opt.current.clone())
            .or_else(|| opt.choices.first().map(|choice| choice.value.clone()))?;
        Some((opt.id.clone(), value))
    }

    fn executor_runtime_error_message(&self, err: &icebow_proto::session_error::AgentError) -> String {
        let is_antigravity = self.session.as_ref().is_some_and(|session| session.wire.dialect.confirm_model_on_open);
        err.summary_for(is_antigravity.then_some("Antigravity"))
    }

    fn executor_model_error_message(&self, kind: ExecutorModelError, raw_detail: &str) -> String {
        let is_antigravity = self.session.as_ref().is_some_and(|session| session.wire.dialect.confirm_model_on_open);
        let backend_error = self
            .session
            .as_ref()
            .and_then(|session| session.wire.model_catalog_error().or_else(|| session.wire.stderr_hint()));
        describe_executor_model_error(
            kind,
            raw_detail,
            is_antigravity,
            has_model_options(&self.options),
            backend_error.as_deref(),
            self.last_model_error.as_deref(),
        )
    }

    fn defer_unoffered(&mut self, option: String, value: String) {
        if self.start.read_only && shape::is_mode_option(&self.options, &option) {
            return;
        }
        if self.options.iter().any(|offered| offered.id == option && offered.current == value) {
            return;
        }
        if let Some(existing) = self.deferred_chosen.iter_mut().find(|(id, _)| *id == option) {
            existing.1 = value;
        } else {
            self.deferred_chosen.push((option, value));
        }
    }

    fn promote_deferred(&mut self) {
        if self.deferred_chosen.is_empty() {
            return;
        }
        let mut still_deferred = Vec::with_capacity(self.deferred_chosen.len());
        for (option, value) in std::mem::take(&mut self.deferred_chosen) {
            if self.start.read_only && shape::is_mode_option(&self.options, &option) {
                continue;
            }
            if wanted(&self.options, &option, &value, false) {
                if !self.chosen.iter().any(|(id, _)| *id == option) {
                    self.chosen.push_back((option, value));
                }
            } else if !self.options.iter().any(|offered| offered.id == option && offered.current == value) {
                still_deferred.push((option, value));
            }
        }
        self.deferred_chosen = still_deferred;
    }

    fn is_option_pending(&self, option: &str) -> bool {
        self.choosing.is_some()
            || self.chosen.iter().any(|(id, _)| id == option)
            || self.deferred_chosen.iter().any(|(id, _)| id == option)
    }

    fn record_agent_switch(&mut self, option: &str, value: &str) {
        self.deferred_chosen.retain(|(id, _)| id != option);
        if let Some(existing) = self.last_chosen.iter_mut().find(|(id, _)| id == option) {
            existing.1 = value.to_owned();
        } else {
            self.last_chosen.push((option.to_owned(), value.to_owned()));
        }
    }

    /// Asks the agent's session for the next of what was chosen that it does not have yet. It is
    /// not waited for, so a choice reaches the agent while it works, as a model chosen in Claude
    /// Code answers from its next request on; a turn begins once what was chosen is set.
    async fn choose(&mut self) {
        if self.choosing.is_some() || self.session.is_none() {
            return;
        }
        if self.confirm_model {
            if let Some(pos) = self.chosen.iter().position(|(option, _)| shape::is_model_option(&self.options, option))
            {
                if pos > 0
                    && let Some(model) = self.chosen.remove(pos)
                {
                    self.chosen.push_front(model);
                }
            } else if let Some(model) = self.fallback_model_option() {
                self.chosen.push_front(model);
            } else {
                self.confirm_model = false;
            }
        }
        if self.start.read_only {
            self.deferred_chosen.retain(|(option, _)| !shape::is_mode_option(&self.options, option));
            if let Some((mode, asks)) = shape::asking_mode(&self.options) {
                // A read-only role stays in a mode where the agent asks before it edits or runs
                // anything, whatever was chosen for it, so every such step meets the read-only gate.
                self.chosen.retain(|(option, _)| *option != mode && !shape::is_mode_option(&self.options, option));
                self.chosen.push_front((mode, asks));
            } else {
                self.chosen.retain(|(option, _)| !shape::is_mode_option(&self.options, option));
            }
        }
        while let Some((option, value)) = self.chosen.pop_front() {
            let force = self.confirm_model && shape::is_model_option(&self.options, &option);
            if force {
                self.confirm_model = false;
            }
            if !wanted(&self.options, &option, &value, force) {
                self.defer_unoffered(option, value);
                continue;
            }
            let Some(session) = self.session.as_mut() else { return };
            let asked = if self.legacy_modes && shape::is_mode_option(&self.options, &option) {
                let mode = json!({ "sessionId": session.id, "modeId": value });
                session.wire.request("session/set_mode", mode).await
            } else if self.legacy_models && shape::is_model_option(&self.options, &option) {
                session.wire.set_legacy_model(&session.id, &value).await
            } else {
                session.wire.set_option(&session.id, &option, &value).await
            };
            if let Ok(asked) = asked {
                self.choosing =
                    Some(Choosing { asked, option, value, deadline: tokio::time::Instant::now() + CONFIG_TIMEOUT });
            }
            return;
        }
    }

    async fn chose(&mut self, choosing: Choosing, result: Result<Value, Refused>) {
        let setting_model = shape::is_model_option(&self.options, &choosing.option);
        match result {
            Ok(now) => {
                if setting_model {
                    self.last_model_error = None;
                }
                match shape::options(&now) {
                    said if said.is_empty() => {
                        let mut options = std::mem::take(&mut self.options);
                        for option in options.iter_mut().filter(|option| option.id == choosing.option) {
                            option.current = choosing.value.clone();
                        }
                        self.offered(options);
                    }
                    said => self.offered(said),
                }
                (self.did)(self.last, Did::Offers(self.options.clone()));
                self.promote_deferred();
            }
            Err(refused) => {
                if setting_model {
                    self.last_model_error = Some(refused.said);
                }
            }
        }
        self.choose().await;
    }

    async fn begin(&mut self, mut said: Said) -> Result<()> {
        self.last = said.turn;
        self.opened().await?;
        self.choose().await;
        if self.choosing.is_some() {
            self.waiting.push_front(said);
            return Ok(());
        }
        self.last_said = said.text.clone();
        self.prepend_folder_notice(&mut said);
        if let Some(before) = self.before.take() {
            said.text = if said.text.is_empty() { before.text } else { format!("{}\n\n{}", before.text, said.text) };
            if !before.files.is_empty() {
                let mut files = before.files;
                for file in said.files {
                    if !files.contains(&file) {
                        files.push(file);
                    }
                }
                said.files = files;
            }
        }
        let session = self.session.as_mut().context("an agent session was just opened")?;
        let is_v2 = session.wire.dialect.is_v2();
        if said.wakes {
            (self.did)(said.turn, Did::Woke(String::new()));
        }
        self.active_said = Some(said.clone());
        let asked = session.wire.say(&session.id, said.prompt(session.wire.dialect.images)).await?;
        self.answering = said.of;
        self.stopping = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.tool_calls.clear();
        self.start.words.clear();
        if self.running_subagents.is_empty()
            && let Some(watch) = self.agy_transcript.as_mut()
        {
            watch.seek_to_eof();
        }
        let speaking = Speaking::with_subagents(
            self.start.words.clone(),
            self.tasks.waiting_label(),
            std::mem::take(&mut self.running_subagents),
        );
        self.doing = Doing::Prompted { turn: said.turn, wait: PromptWait::start(asked, is_v2), speaking };
        Ok(())
    }

    async fn go_on(&mut self) -> Result<()> {
        let Doing::Prompted { turn, wait: wait @ PromptWait::Draining, speaking } = &mut self.doing else {
            return Ok(());
        };
        if let Some(mut said) = self.follow.pop_front() {
            if let Some(notice) = self.folder_deltas.take_notice() {
                said.text = if said.text.is_empty() { notice } else { format!("{notice}\n\n{}", said.text) };
            }
            let session = self.session.as_mut().context("a turn goes on in an open agent")?;
            let is_v2 = session.wire.dialect.is_v2();
            let asked = session.wire.say(&session.id, said.prompt(session.wire.dialect.images)).await?;
            *wait = PromptWait::start(asked, is_v2);
            self.answering = said.of;
            return Ok(());
        }
        if self.steering.is_empty() {
            let turn = *turn;
            if let Some(watch) = self.agy_transcript.as_mut() {
                for event in watch.poll() {
                    speaking.apply_transcript_event(turn, event, &self.did);
                }
            }
            if !self.tasks.has_live_subagent() {
                speaking.finish_non_swarm_subagents(turn, &self.did);
            }
            if !self.tasks.has_live_non_subagent() {
                speaking.finish_non_subagent_steps(turn, &self.did);
            }
            let (message, plan) = speaking.end();
            let carried = speaking.take_running_subagents();
            self.running_subagents = carried;
            self.subagent_poll_at = None;
            self.active_said = None;
            self.last_replied = message.clone();
            (self.did)(turn, Did::Finished(message));
            let waiting_on_plan = if let Some(plan) = plan {
                let ended = ended_on(plan, &self.options, turn);
                let waiting = matches!(ended, Did::Planned { .. });
                (self.did)(turn, ended);
                waiting
            } else {
                false
            };
            self.doing = self.after(turn, waiting_on_plan);
        }
        Ok(())
    }

    async fn heard(&mut self, heard: Heard) -> Result<()> {
        match heard {
            Heard::Told { method, params } if method == "session/update" => {
                self.updated(params["sessionId"].as_str(), &params["update"]).await
            }
            Heard::Told { method, params } if method == "$/cancel_request" => {
                let cancelled_id = params.get("requestId").or_else(|| params.get("id"));
                if let Some(cancelled_id) = cancelled_id {
                    self.pending.retain(|pending| &pending.asked != cancelled_id);
                }
                Ok(())
            }
            Heard::Told { method, params }
                if matches!(method.as_str(), "notifications/elicitation/complete" | "elicitation/complete") =>
            {
                if let Some(el_id) = params["elicitationId"].as_str() {
                    self.pending.retain(|pending| {
                        pending.form.as_ref().and_then(crate::agent::form::Form::elicitation_id) != Some(el_id)
                    });
                }
                Ok(())
            }
            Heard::Asked { id, method, params, .. } if method == "session/request_permission" => {
                self.permission(id, &params).await
            }
            Heard::Asked { id, method, params, line } if method == "elicitation/create" => {
                self.elicited(id, &params, &line).await
            }
            Heard::Asked { id, method, .. } => wire(&mut self.session)?.refuse(id, &method).await,
            Heard::Answer { id, result } => self.answered(id, result).await,
            Heard::Told { .. } => Ok(()),
        }
    }

    fn is_other_session(&self, params: &Value) -> bool {
        let Some(id) = params["sessionId"].as_str() else { return false };
        self.session.as_ref().is_some_and(|session| session.id != id)
    }

    async fn updated(&mut self, session_id: Option<&str>, update: &Value) -> Result<()> {
        let main = self.session.as_ref().map(|session| session.id.as_str());
        let aside_id = self.session.as_ref().and_then(|session| session.guesser.as_deref());
        match session_id {
            Some(id) if aside_id == Some(id) => {
                let finish_aside = update["sessionUpdate"] == "state_update"
                    && update["state"] == "idle"
                    && matches!(self.doing, Doing::Guessing { state: Guess::WaitingIdle, .. });
                if finish_aside {
                    if let Doing::Guessing { turn, seen, .. } = std::mem::replace(&mut self.doing, Doing::Idle) {
                        self.finish_guess_asked(turn, &seen, state_update_result(update));
                    }
                } else if let Doing::Guessing { state: Guess::Asked(_) | Guess::WaitingIdle, seen, .. } =
                    &mut self.doing
                {
                    drop(seen.shown(update));
                }
                return Ok(());
            }
            Some(id) if main.is_some_and(|main| main != id) => {
                if matches!(self.tasks.hear_child_session(id, update, now_ms()), Noticed::Listed) {
                    (self.did)(self.last, Did::Tasks(self.tasks.listed()));
                    if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } = &mut self.doing
                    {
                        speaking.tasks_changed(*turn, self.tasks.waiting_label(), &self.did);
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        self.tool_calls.record(update);
        let aside = self.aside();
        let can_wake = matches!(self.doing, Doing::Idle | Doing::Guessing { state: Guess::Waiting(_), .. })
            || (aside && matches!(self.doing, Doing::Guessing { .. }));
        if let Some(shown) = self.ran.hear(update) {
            (self.did)(self.last, Did::Ran(shown));
        }
        match self.tasks.hear(update, now_ms()) {
            Noticed::Listed => {
                (self.did)(self.last, Did::Tasks(self.tasks.listed()));
                if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking } = &mut self.doing {
                    speaking.tasks_changed(*turn, self.tasks.waiting_label(), &self.did);
                }
            }
            Noticed::Woke(why) if can_wake => {
                self.abandon_guess().await;
                self.start.words.clear();
                let speaking = Speaking::with_subagents(
                    self.start.words.clone(),
                    self.tasks.waiting_label(),
                    std::mem::take(&mut self.running_subagents),
                );
                self.doing = Doing::OnItsOwn { turn: self.last, speaking };
                (self.did)(self.last, Did::Woke(why));
            }
            Noticed::Rested => {
                if let Doing::OnItsOwn { turn, mut speaking } = std::mem::replace(&mut self.doing, Doing::Idle) {
                    if let Some(watch) = self.agy_transcript.as_mut() {
                        for event in watch.poll() {
                            speaking.apply_transcript_event(turn, event, &self.did);
                        }
                    }
                    if !self.tasks.has_live_subagent() {
                        speaking.finish_non_swarm_subagents(turn, &self.did);
                    }
                    let (message, plan) = speaking.end();
                    self.running_subagents = speaking.take_running_subagents();
                    self.subagent_poll_at = None;
                    if let Some(exec_err) = icebow_proto::session_error::parse_executor_error(&message) {
                        let why = self.executor_runtime_error_message(&exec_err);
                        (self.did)(turn, Did::Saying(String::new()));
                        if exec_err.is_quota_exhausted() {
                            (self.did)(turn, Did::Out { out: super::out::spent(&message), said: why });
                        } else {
                            (self.did)(turn, Did::Failed { why, retryable: exec_err.retryable });
                        }
                    } else {
                        self.last_replied = message.clone();
                        (self.did)(turn, Did::Finished(message));
                        let waiting_on_plan = if let Some(plan) = plan {
                            let ended = ended_on(plan, &self.options, turn);
                            let waiting = matches!(ended, Did::Planned { .. });
                            (self.did)(turn, ended);
                            waiting
                        } else {
                            false
                        };
                        // Autonomous background wakeups (`OnItsOwn`) should not trigger synthetic
                        // aside prediction turns.
                        self.doing = if self.aside() { Doing::Idle } else { self.after(turn, waiting_on_plan) };
                    }
                }
            }
            Noticed::Woke(_) | Noticed::Nothing => {}
        }
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind == "state_update" {
            let state = update["state"].as_str().unwrap_or_default();
            if state == "idle" {
                match &self.doing {
                    Doing::Prompted { wait, .. } if wait.should_finish_on_idle(update) => {
                        return self.finish_prompt_result(state_update_result(update)).await;
                    }
                    Doing::Compacting { wait, .. } if wait.should_finish_on_idle(update) => {
                        return self.finish_compaction(state_update_result(update)).await;
                    }
                    Doing::Guessing { state: Guess::WaitingIdle, .. } if !aside => {
                        if let Doing::Guessing { turn, seen, .. } = std::mem::replace(&mut self.doing, Doing::Idle) {
                            self.finish_guess_asked(turn, &seen, state_update_result(update));
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            } else if matches!(state, "running" | "requires_action") {
                match &mut self.doing {
                    Doing::Prompted { wait, .. } | Doing::Compacting { wait, .. } => wait.mark_active(),
                    _ => {}
                }
            }
            return Ok(());
        }
        let now = shape::options(update);
        if kind == "config_option_update" && !now.is_empty() {
            let own: Vec<(String, String)> = switched(&self.options, &now)
                .into_iter()
                .filter(|(option, _)| !self.is_option_pending(option))
                .collect();
            self.options.clone_from(&now);
            self.allowed_while_planning &= shape::planning(&self.options).is_some();
            (self.did)(self.last, Did::Offers(now));
            for (option, value) in own {
                self.record_agent_switch(&option, &value);
                (self.did)(self.last, Did::Switched { option, value });
            }
            self.promote_deferred();
            if self.choosing.is_none() && !self.chosen.is_empty() {
                self.choose().await;
            }
        }
        if let Some(mode_id) = shape::current_mode_update(update)
            && let Some((option, changed)) = apply_mode_update(&mut self.options, &mode_id)
        {
            self.allowed_while_planning &= shape::planning(&self.options).is_some();
            (self.did)(self.last, Did::Offers(self.options.clone()));
            if changed && !self.is_option_pending(&option) {
                self.record_agent_switch(&option, &mode_id);
                (self.did)(self.last, Did::Switched { option, value: mode_id });
            }
        }
        if kind == "available_commands_update" {
            let cmds = shape::commands(update);
            self.commands = cmds.clone();
            (self.did)(self.last, Did::Commands(cmds));
        }
        if let Some(usage) = shape::context_usage(update, now_ms()) {
            self.context_used = usage.used;
            (self.did)(self.last, Did::ContextUsage(usage));
        }
        if let Some(name) = shape::session_name(update) {
            (self.did)(self.last, Did::Named(name));
        }
        if let Some(point) = shape::point(update)
            && matches!(self.doing, Doing::Prompted { .. })
            && self.steering.is_empty()
            && let Some(of) = self.answering.take()
        {
            (self.did)(self.last, Did::Point { of, point });
        }
        match &mut self.doing {
            Doing::Prompted { turn, wait, speaking } => {
                wait.mark_active();
                speaking.heard(*turn, update, &self.did);
            }
            Doing::OnItsOwn { turn, speaking } => {
                speaking.heard(*turn, update, &self.did);
            }
            Doing::Compacting { kind: CompactKind::FreshHandoff, wait, speaking, .. } => {
                wait.mark_active();
                drop(speaking.compacting(update));
            }
            Doing::Compacting { turn, compaction_id, trigger, wait, speaking, saw_native_update, .. } => {
                wait.mark_active();
                for shown in speaking.compacting(update) {
                    match shown {
                        shape::Shown::Compaction(mut event) => {
                            *saw_native_update = true;
                            event.id = compaction_id.clone();
                            event.trigger = *trigger;
                            (self.did)(*turn, Did::Compaction(event));
                        }
                        shape::Shown::Busy(busy) => (self.did)(*turn, Did::Busy(busy)),
                        _ => {}
                    }
                }
            }
            Doing::Guessing { state: Guess::Asked(_) | Guess::WaitingIdle, seen, .. } if !aside => {
                drop(seen.shown(update));
                if !self.running_subagents.is_empty() {
                    for shown in self.running_subagents.update(update) {
                        (self.did)(self.last, did_of(shown));
                    }
                }
            }
            Doing::Guessing { turn, .. } => {
                if !self.running_subagents.is_empty() {
                    for shown in self.running_subagents.update(update) {
                        (self.did)(self.last, did_of(shown));
                    }
                }
                if let Some(own) = shape::predicted(update) {
                    let turn = *turn;
                    (self.did)(turn, Did::Next(own));
                    self.abandon_guess().await;
                }
            }
            Doing::Idle => {
                if !self.running_subagents.is_empty() {
                    for shown in self.running_subagents.update(update) {
                        (self.did)(self.last, did_of(shown));
                    }
                }
                if let Some(own) = shape::predicted(update) {
                    (self.did)(self.last, Did::Next(own));
                }
            }
        }
        Ok(())
    }

    /// The agent's options, as it now says they are: done planning, what was allowed while it
    /// planned is asked about again.
    fn offered(&mut self, options: Vec<AgentOption>) {
        self.options = options;
        self.allowed_while_planning &= shape::planning(&self.options).is_some();
    }

    async fn answered(&mut self, id: u64, result: Result<Value, Refused>) -> Result<()> {
        if self.opening_guesser.take_if(|open| *open == id).is_some() {
            if let Ok(opened) = result
                && let Some(session) = self.session.as_mut()
                && let Some(guess_id) = opened["sessionId"].as_str().filter(|guess_id| *guess_id != session.id)
            {
                session.guesser = Some(guess_id.to_owned());
            }
            return Ok(());
        }
        if self.cancelling_guesser.take_if(|asked| *asked == id).is_some() {
            if let Some(session) = self.session.as_mut() {
                session.guesser = None;
            }
            return Ok(());
        }
        if let Some(choosing) = self.choosing.take_if(|choosing| choosing.asked == id) {
            self.chose(choosing, result).await;
            return Ok(());
        }
        if let Some(said) = self.steering.remove(&id) {
            if result.as_ref().is_ok_and(|said| said["outcome"] == "injected") {
                if self.last_said.is_empty() {
                    self.last_said = said.text;
                } else {
                    self.last_said.push_str("\n\n");
                    self.last_said.push_str(&said.text);
                }
                return self.go_on().await;
            }
            match self.doing {
                Doing::Prompted { .. } => self.follow.push_back(said),
                Doing::OnItsOwn { .. } if !self.is_stopping() => return self.steer_on_its_own(said).await,
                _ => self.queue(said).await?,
            }
            return self.go_on().await;
        }
        match &mut self.doing {
            Doing::Prompted { wait, .. } if wait.matches_answer(id) => {
                if let PromptWait::State { ack, .. } = wait
                    && let Ok(val) = &result
                    && val.get("stopReason").is_none()
                {
                    *ack = None;
                    return Ok(());
                }
                return self.finish_prompt_result(result).await;
            }
            Doing::Compacting { wait, .. } if wait.matches_answer(id) => {
                if let PromptWait::State { ack, .. } = wait
                    && let Ok(val) = &result
                    && val.get("stopReason").is_none()
                {
                    *ack = None;
                    return Ok(());
                }
                return self.finish_compaction(result).await;
            }
            Doing::Guessing { state: Guess::Opening(asked), .. } if *asked == id => {
                self.finish_guess_opening(result).await;
            }
            Doing::Guessing { state: Guess::Configuring { asked, guess_id }, .. } if *asked == id => {
                let guess_id = guess_id.clone();
                self.ask_aside(guess_id).await;
            }
            Doing::Guessing { state: Guess::Asked(asked), .. } if *asked == id => {
                if self.is_v2() && result.as_ref().is_ok_and(|val| val.get("stopReason").is_none()) {
                    if let Doing::Guessing { state, .. } = &mut self.doing {
                        *state = Guess::WaitingIdle;
                    }
                    return Ok(());
                }
                if let Doing::Guessing { turn, seen, .. } = std::mem::replace(&mut self.doing, Doing::Idle) {
                    self.finish_guess_asked(turn, &seen, result);
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn finish_prompt_result(&mut self, result: Result<Value, Refused>) -> Result<()> {
        let Doing::Prompted { turn, wait, speaking } = &mut self.doing else { return Ok(()) };
        if self.stopping.take().is_some() {
            self.finish_stop(false);
            return Ok(());
        }
        let ended = result.map_err(|why| anyhow::Error::new(why).context("The agent could not go on"))?;
        if let Some(usage) = shape::prompt_usage(&ended, now_ms()) {
            self.context_used = usage.used;
            (self.did)(*turn, Did::ContextUsage(usage));
        }
        *wait = PromptWait::Draining;
        if self.follow.is_empty()
            && self.steering.is_empty()
            && let Some(model_error) = detect_executor_model_error(&speaking.seen.message())
            && (model_error == ExecutorModelError::UnknownModelKey || !speaking.had_steps)
        {
            let turn = *turn;
            let had_steps = speaking.had_steps;
            let detail = speaking.seen.take_message();
            let detail = detail.trim().strip_prefix('\u{26a0}').unwrap_or(detail.trim()).trim().to_owned();
            let model_target = self.desired_model.clone().or_else(|| self.fallback_model_option());
            if self.retried_model_turn != Some(turn)
                && let Some(said) = self.active_said.take()
            {
                match model_error {
                    ExecutorModelError::MissingPlanModel => {
                        if let Some((opt, val)) = model_target {
                            self.retried_model_turn = Some(turn);
                            self.read_only_denied = None;
                            self.doing = Doing::Idle;
                            (self.did)(turn, Did::Saying(String::new()));
                            (self.did)(
                                turn,
                                Did::Step {
                                    text: "Re-applying model and retrying".into(),
                                    detail: None,
                                    update: false,
                                },
                            );
                            self.confirm_model = true;
                            self.chosen.push_front((opt, val));
                            self.waiting.push_front(said);
                            self.choose().await;
                            return Ok(());
                        }
                    }
                    ExecutorModelError::UnknownModelKey => {
                        let retry_said = if had_steps {
                            if self.start.before.is_none() {
                                self.start.before = Some(Before { text: said.text, files: said.files });
                            }
                            Said {
                                turn,
                                of: None,
                                text: "Continue where you stopped.".to_owned(),
                                files: Vec::new(),
                                wakes: false,
                            }
                        } else {
                            said
                        };
                        self.lost();
                        self.retried_model_turn = Some(turn);
                        (self.did)(turn, Did::Saying(String::new()));
                        (self.did)(
                            turn,
                            Did::Step {
                                text: "Restarting agent to refresh models".into(),
                                detail: None,
                                update: false,
                            },
                        );
                        self.confirm_model = true;
                        self.chosen = self.last_chosen.clone().into();
                        if let Some((opt, val)) = model_target
                            && !self.chosen.iter().any(|(id, _)| shape::is_model_option(&self.options, id))
                        {
                            self.chosen.push_front((opt, val));
                        }
                        self.waiting.push_front(retry_said);
                        return Ok(());
                    }
                }
            }
            let message = self.executor_model_error_message(model_error, &detail);
            self.read_only_denied = None;
            self.active_said = None;
            self.start.words.clear();
            self.doing = Doing::Idle;
            (self.did)(turn, Did::Failed { why: message, retryable: false });
            self.lost();
            return Ok(());
        }
        if self.follow.is_empty()
            && self.steering.is_empty()
            && let Some(exec_err) = icebow_proto::session_error::parse_executor_error(&speaking.seen.message())
        {
            let turn = *turn;
            let _ = speaking.seen.take_message();
            let message = self.executor_runtime_error_message(&exec_err);
            self.read_only_denied = None;
            self.active_said = None;
            self.start.words.clear();
            self.doing = Doing::Idle;
            (self.did)(turn, Did::Saying(String::new()));
            if exec_err.is_quota_exhausted() {
                let out = super::out::spent(exec_err.detail.as_deref().unwrap_or_default());
                (self.did)(turn, Did::Out { out, said: message });
            } else {
                (self.did)(turn, Did::Failed { why: message, retryable: exec_err.retryable });
            }
            return Ok(());
        }
        let plan_answered = std::mem::take(&mut self.plan_answered);
        let empty_reply = speaking.said_nothing() && !plan_answered;
        if self.follow.is_empty() && self.steering.is_empty() && empty_reply {
            let turn = *turn;
            match decide_empty_prompt_end(
                &ended,
                self.start.read_only,
                self.read_only_denied.take(),
                self.read_only_continuations,
            ) {
                EmptyPromptEnd::ContinueReadOnly(reason) => {
                    self.read_only_continuations += 1;
                    (self.did)(
                        turn,
                        Did::Step { text: "Continuing without blocked command".into(), detail: None, update: false },
                    );
                    self.follow.push_back(Said {
                        turn,
                        of: None,
                        text: format!(
                            "That command was blocked because this role runs read-only ({reason}). \
                             Do not re-run it or work around it; continue with what you already gathered \
                             and write your response."
                        ),
                        files: Vec::new(),
                        wakes: false,
                    });
                    return self.go_on().await;
                }
                EmptyPromptEnd::Failed(why) => {
                    self.read_only_denied = None;
                    self.start.words.clear();
                    self.doing = Doing::Idle;
                    (self.did)(turn, Did::Failed { why: why.to_owned(), retryable: false });
                    return Ok(());
                }
                EmptyPromptEnd::Finish => {}
            }
        }
        self.read_only_denied = None;
        self.go_on().await
    }

    async fn asked(&mut self, ask: Ask) -> Result<()> {
        match ask {
            Ask::Turn { turn, of, text, files, chosen, .. } => {
                self.desired_model = chosen.iter().find(|(id, _)| shape::is_model_option(&self.options, id)).cloned();
                self.last_chosen = chosen.clone();
                self.chosen = chosen.into();
                self.deferred_chosen.clear();
                self.queue(Said { turn, of, text, files, wakes: false }).await
            }
            Ask::Choose(chosen) => {
                self.desired_model = chosen.iter().find(|(id, _)| shape::is_model_option(&self.options, id)).cloned();
                self.last_chosen = chosen.clone();
                self.chosen = chosen.into();
                self.deferred_chosen.clear();
                self.choose().await;
                Ok(())
            }
            Ask::Rewind { turn, operation, cursor } => {
                self.last = turn;
                let outcome = self.rewind(&cursor).await;
                (self.did)(turn, Did::Rewound { operation, outcome });
                Ok(())
            }
            Ask::Compact { turn, compaction_id, instructions, mode, chosen } => {
                self.last_chosen = chosen.clone();
                self.chosen = chosen.into();
                self.deferred_chosen.clear();
                if matches!(self.doing, Doing::Guessing { .. }) {
                    self.abandon_guess().await;
                }
                if matches!(self.doing, Doing::Guessing { .. }) || self.choosing.is_some() {
                    self.pending_compact = Some((turn, compaction_id, instructions, mode));
                    Ok(())
                } else {
                    self.compact(turn, compaction_id, instructions, mode).await
                }
            }
            Ask::Steer { turn, text, files } => {
                let mut said = Said { turn, of: None, text, files, wakes: true };
                let steering = self.session.as_ref().map(|session| session.wire.dialect.steering);
                let stopping = self.is_stopping();
                match (&mut self.doing, steering) {
                    (Doing::Prompted { .. } | Doing::OnItsOwn { .. }, Some(Steering::Request))
                        if !stopping && self.pending.is_empty() =>
                    {
                        if let Some(notice) = self.folder_deltas.take_notice() {
                            said.text =
                                if said.text.is_empty() { notice } else { format!("{notice}\n\n{}", said.text) };
                        }
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        let steering = json!({ "idleBehavior": "promptRequired" });
                        let params = json!({
                            "sessionId": session.id,
                            "prompt": said.prompt(session.wire.dialect.images),
                            "_meta": { "steering": steering }
                        });
                        let id = session.wire.request(STEER, params).await?;
                        self.steering.insert(id, said);
                        Ok(())
                    }
                    (Doing::Prompted { turn, wait, speaking }, Some(Steering::Prompt))
                        if wait.is_active() && !stopping && self.pending.is_empty() =>
                    {
                        speaking.interrupted(*turn, &self.did);
                        if self.last_said.is_empty() {
                            self.last_said = said.text.clone();
                        } else {
                            self.last_said.push_str("\n\n");
                            self.last_said.push_str(&said.text);
                        }
                        if let Some(notice) = self.folder_deltas.take_notice() {
                            said.text =
                                if said.text.is_empty() { notice } else { format!("{notice}\n\n{}", said.text) };
                        }
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        let is_v2 = session.wire.dialect.is_v2();
                        let asked = session.wire.say(&session.id, said.prompt(session.wire.dialect.images)).await?;
                        *wait = PromptWait::steer(asked, is_v2);
                        Ok(())
                    }
                    (Doing::OnItsOwn { .. }, Some(Steering::Prompt)) if !stopping && self.pending.is_empty() => {
                        self.steer_on_its_own(said).await
                    }
                    (Doing::Idle | Doing::Guessing { .. }, _)
                        if !stopping && self.waiting.front().is_some_and(|front| front.turn == turn) =>
                    {
                        if let Some(front) = self.waiting.front_mut() {
                            if !said.text.is_empty() {
                                if !front.text.is_empty() {
                                    front.text.push_str("\n\n");
                                }
                                front.text.push_str(&said.text);
                            }
                            for file in said.files {
                                if !front.files.contains(&file) {
                                    front.files.push(file);
                                }
                            }
                        }
                        Ok(())
                    }
                    (Doing::Prompted { wait, .. }, _) if wait.is_active() && !stopping && !self.pending.is_empty() => {
                        self.follow.push_back(said);
                        Ok(())
                    }
                    (Doing::Prompted { wait: PromptWait::Draining, .. }, _) if !stopping => {
                        self.follow.push_back(said);
                        self.go_on().await
                    }
                    _ => self.queue(said).await,
                }
            }
            Ask::Stop => self.stop().await,
            Ask::Folders { folders, added, removed } => {
                self.start.folders = folders;
                for (name, path) in added {
                    self.folder_deltas.record_added(name, path);
                }
                for (name, path) in removed {
                    self.folder_deltas.record_removed(name, path);
                }
                if self.session.as_ref().is_some_and(|session| session.can_reconnect_for_folders) {
                    self.needs_folder_reconnect = true;
                    if self.can_reconnect_for_folders_now() {
                        self.reconnect_for_folders().await;
                    }
                }
                Ok(())
            }
            Ask::Ours { call, busy } => {
                if let Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } = &mut self.doing
                    && let Some(named) = speaking.ours(&call, &busy)
                {
                    crate::host_log!(
                        "the agent named a call of Icebow's own tool {named:?}, a form Icebow does not know"
                    );
                }
                Ok(())
            }
            Ask::Answer { request, choice } => {
                self.allowed_while_planning |= choice == shape::ALLOW_WHILE_PLANNING;
                let pending = self.pending.iter().find(|pending| pending.request == request);
                if pending.is_some_and(|pending| pending.is_plan) {
                    self.plan_answered = true;
                }
                if pending.is_some_and(|pending| pending.is_preview_eval && pending.allows_choice(&choice)) {
                    (self.did)(self.last, Did::ApprovedPreviewEval);
                }
                let offered = pending.and_then(|pending| pending.always.as_ref());
                if let Some(allowed) = offered.and_then(|offered| self.allowed.chose(offered, &choice)) {
                    (self.did)(self.last, Did::Allowed(allowed));
                }
                self.reply(&request, |pending| Some(pending.chose(&choice))).await
            }
            Ask::Reply { request, answers } => {
                self.reply(&request, |pending| pending.form.as_ref().and_then(|form| form.filled(&answers))).await
            }
            Ask::StopTask(task) => {
                let Some(session) = self.session.as_mut() else { return Ok(()) };
                let params = json!({ "sessionId": session.id, "asyncTaskId": task });
                session.wire.request(STOP_TASK, params).await.map(drop)
            }
        }
    }

    async fn steer_on_its_own(&mut self, mut said: Said) -> Result<()> {
        let Doing::OnItsOwn { turn, mut speaking } = std::mem::replace(&mut self.doing, Doing::Idle) else {
            return self.queue(said).await;
        };
        speaking.interrupted(turn, &self.did);
        if self.last_said.is_empty() {
            self.last_said = said.text.clone();
        } else {
            self.last_said.push_str("\n\n");
            self.last_said.push_str(&said.text);
        }
        self.prepend_folder_notice(&mut said);
        let session = self.session.as_mut().context("a turn runs in an open agent")?;
        let is_v2 = session.wire.dialect.is_v2();
        let asked = session.wire.say(&session.id, said.prompt(session.wire.dialect.images)).await?;
        self.doing = Doing::Prompted { turn, wait: PromptWait::start(asked, is_v2), speaking };
        Ok(())
    }

    async fn queue(&mut self, said: Said) -> Result<()> {
        self.waiting.push_back(said);
        if matches!(self.doing, Doing::Guessing { .. }) {
            self.abandon_guess().await;
        }
        Ok(())
    }

    async fn stop(&mut self) -> Result<()> {
        for said in std::mem::take(&mut self.waiting) {
            (self.did)(said.turn, Did::Stopped);
        }
        if matches!(self.doing, Doing::Guessing { .. }) {
            self.abandon_guess().await;
        }
        let working = self.working();
        let Some(session) = self.session.as_mut() else { return Ok(()) };
        for task in self.tasks.stoppable() {
            session.wire.request(STOP_TASK, json!({ "sessionId": session.id, "asyncTaskId": task })).await?;
        }
        for pending in std::mem::take(&mut self.pending) {
            let called_off = pending.called_off();
            session.wire.send(json!({ "jsonrpc": "2.0", "id": pending.asked, "result": called_off })).await?;
        }
        if !working {
            for shown in self.running_subagents.finish_all() {
                (self.did)(self.last, did_of(shown));
            }
            return Ok(());
        }
        session.wire.notify("session/cancel", json!({ "sessionId": session.id })).await?;
        match &self.doing {
            Doing::OnItsOwn { .. } | Doing::Prompted { wait: PromptWait::Draining, .. } => self.finish_stop(false),
            _ => self.stopping = Some(tokio::time::Instant::now() + CANCEL_GRACE),
        }
        Ok(())
    }
}

pub(super) async fn run(
    command: Vec<String>,
    mut start: Start,
    mut asks: UnboundedReceiver<Ask>,
    did: impl Fn(u64, Did),
) {
    let allowed = Allowed::new(std::mem::take(&mut start.allowed));
    let mut runner = Runner {
        command,
        start,
        did,
        session: None,
        options: Vec::new(),
        commands: Vec::new(),
        legacy_modes: false,
        legacy_models: false,
        chosen: VecDeque::new(),
        deferred_chosen: Vec::new(),
        choosing: None,
        tasks: Tasks::default(),
        running_subagents: shape::RunningSubagents::default(),
        agy_transcript: None,
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Idle,
        last: 0,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed,
        stopping: None,
        allowed_while_planning: false,
        before: None,
        last_said: String::new(),
        last_replied: String::new(),
        context_used: 0,
        opening_guesser: None,
        cancelling_guesser: None,
        read_only_denied: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        folder_deltas: FolderDeltas::default(),
    };
    if let Err(why) = runner.go(&mut asks).await {
        if matches!(runner.doing, Doing::Prompted { .. } | Doing::OnItsOwn { .. })
            && let Some(words) = runner.start.words.take()
        {
            (runner.did)(runner.last, Did::Said(words));
        }
        let is_antigravity = runner.session.as_ref().is_some_and(|session| session.wire.dialect.confirm_model_on_open);
        let did = match unable(&why) {
            Some((out, said)) => Did::Out { out, said },
            None => {
                let raw_why = format!("{why:#}");
                let clean_why = icebow_proto::session_error::parse_stopped_error(&raw_why)
                    .filter(|err| err.host.is_some())
                    .map(|err| err.summary_for(is_antigravity.then_some("Antigravity")))
                    .unwrap_or(raw_why);
                Did::Failed { why: clean_why, retryable: wire::worth_retrying(&why) }
            }
        };
        (runner.did)(runner.last, did);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_prompt_end_recovers_from_read_only_denials_and_surfaces_cancellations() {
        let cancelled = json!({ "stopReason": "cancelled" });
        let ended = json!({ "stopReason": "end_turn" });

        assert_eq!(
            decide_empty_prompt_end(&cancelled, true, Some("blocked".into()), 0),
            EmptyPromptEnd::ContinueReadOnly("blocked".into())
        );
        assert_eq!(
            decide_empty_prompt_end(&ended, true, Some("blocked".into()), 1),
            EmptyPromptEnd::ContinueReadOnly("blocked".into())
        );
        assert!(matches!(
            decide_empty_prompt_end(&cancelled, true, Some("blocked".into()), MAX_READ_ONLY_CONTINUATIONS),
            EmptyPromptEnd::Failed(msg) if msg.contains("read-only command was blocked")
        ));
        assert!(matches!(
            decide_empty_prompt_end(&cancelled, false, None, 0),
            EmptyPromptEnd::Failed(msg) if msg.contains("turn was cancelled")
        ));
        assert_eq!(decide_empty_prompt_end(&ended, false, None, 0), EmptyPromptEnd::Finish);
    }

    #[test]
    fn wanted_sends_missing_model_and_honors_force_without_sending_unknown_choices() {
        let opt = |id: &str, cat: &str, current: &str, values: &[&str]| AgentOption {
            id: id.into(),
            name: id.into(),
            about: String::new(),
            category: cat.into(),
            choices: values
                .iter()
                .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
                .collect(),
            current: current.into(),
            chosen: String::new(),
        };
        let partial_without_model = vec![opt("mode", "mode", "default", &["default", "auto"])];
        assert!(wanted(&[], "model", "gemini-4-neon", false));
        assert!(
            wanted(&partial_without_model, "model", "gemini-4-neon", false),
            "configured model is still sent when cold-start options omit model"
        );
        assert!(
            !wanted(&partial_without_model, "thought_level", "high", false),
            "unknown non-model option stays skipped when omitted"
        );

        let full = vec![
            opt("model", "model", "gemini-4-neon", &["gemini-4-neon", "gemini-4-carbon"]),
            opt("mode", "mode", "default", &["default", "auto"]),
        ];
        assert!(!wanted(&full, "model", "gemini-4-neon", false));
        assert!(wanted(&full, "model", "gemini-4-neon", true));
        assert!(!wanted(&full, "model", "not-a-model", true));
    }

    #[test]
    fn executor_model_error_detector_matches_plan_model_and_unknown_model_key_and_ignores_prose() {
        assert_eq!(
            detect_executor_model_error(
                "\u{26a0} failed to construct executor: plan model not specified; you must specify a valid model"
            ),
            Some(ExecutorModelError::MissingPlanModel)
        );
        assert_eq!(
            detect_executor_model_error("failed to construct executor: plan model not specified"),
            Some(ExecutorModelError::MissingPlanModel)
        );
        assert_eq!(
            detect_executor_model_error("plan model not specified; you must specify a valid model"),
            Some(ExecutorModelError::MissingPlanModel)
        );
        assert_eq!(
            detect_executor_model_error(
                "\u{26a0} agent executor error: generating and executing: unknown model key MODEL_PLACEHOLDER_M427: model not found"
            ),
            Some(ExecutorModelError::UnknownModelKey)
        );
        assert_eq!(
            detect_executor_model_error(
                "\u{26a0} failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found"
            ),
            Some(ExecutorModelError::UnknownModelKey)
        );
        assert_eq!(
            detect_executor_model_error("unknown model key MODEL_PLACEHOLDER_M532: model not found."),
            Some(ExecutorModelError::UnknownModelKey)
        );
        assert_eq!(
            detect_executor_model_error(
                "The error `failed to construct executor: plan model not specified` is not caused by role hooks."
            ),
            None
        );
        assert_eq!(
            detect_executor_model_error(
                "The error `unknown model key MODEL_PLACEHOLDER_M427: model not found` happens after a stale cache refresh."
            ),
            None
        );
        assert_eq!(
            detect_executor_model_error(
                "unknown model key MODEL_PLACEHOLDER_M427: model not found is explained by a poisoned catalog."
            ),
            None
        );
    }

    #[test]
    fn describe_executor_model_error_surfaces_region_network_empty_catalog_refusal_and_unknown_key_causes() {
        let raw = "failed to construct executor: plan model not specified; you must specify a valid model";

        let region = describe_executor_model_error(
            ExecutorModelError::MissingPlanModel,
            raw,
            true,
            false,
            Some("PERMISSION_DENIED (code 403): User location is not supported for the API use."),
            Some("Unknown model ID: gemini-4-neon"),
        );
        assert!(region.contains("network region"), "{region}");
        assert!(region.contains("User location is not supported"), "{region}");
        assert!(region.contains("plan model not specified"), "{region}");

        let network = describe_executor_model_error(
            ExecutorModelError::MissingPlanModel,
            raw,
            true,
            false,
            Some("Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": dial tcp: i/o timeout"),
            None,
        );
        assert!(network.contains("could not reach its backend"), "{network}");
        assert!(network.contains("i/o timeout"), "{network}");

        let auth = describe_executor_model_error(
            ExecutorModelError::MissingPlanModel,
            raw,
            true,
            false,
            Some("You are not logged into Antigravity."),
            None,
        );
        assert!(auth.contains("could not authenticate"), "{auth}");
        assert!(auth.contains("Settings"), "{auth}");

        let empty_catalog = describe_executor_model_error(
            ExecutorModelError::MissingPlanModel,
            raw,
            true,
            false,
            None,
            Some("Unknown model ID: gemini-4-neon"),
        );
        assert!(empty_catalog.contains("loaded no available models"), "{empty_catalog}");
        assert!(empty_catalog.contains("proxy/VPN region"), "{empty_catalog}");
        assert!(empty_catalog.contains("plan model not specified"), "{empty_catalog}");

        let rejected = describe_executor_model_error(
            ExecutorModelError::MissingPlanModel,
            raw,
            true,
            true,
            None,
            Some("Unknown model ID: bad-model"),
        );
        assert!(rejected.contains("rejected the selected model"), "{rejected}");
        assert!(rejected.contains("Unknown model ID: bad-model"), "{rejected}");

        let fallback = describe_executor_model_error(ExecutorModelError::MissingPlanModel, raw, true, true, None, None);
        assert!(fallback.contains("could not start with the selected model"), "{fallback}");
        assert!(fallback.contains("plan model not specified"), "{fallback}");

        let unknown_key = describe_executor_model_error(
            ExecutorModelError::UnknownModelKey,
            "failed to construct executor: unknown model key MODEL_PLACEHOLDER_M427: model not found",
            true,
            true,
            None,
            None,
        );
        assert!(unknown_key.contains("no longer recognizes the selected model"), "{unknown_key}");
        assert!(unknown_key.contains("MODEL_PLACEHOLDER_M427"), "{unknown_key}");
    }

    #[tokio::test(start_paused = true)]
    async fn throttled_saying_chunks_flush_trailing_tail_and_clear_on_tool_call() {
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
        let record = {
            let emitted = emitted.clone();
            move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
        };
        let chunk = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "text": text } });
        let sayings = || -> Vec<String> {
            emitted
                .lock()
                .unwrap()
                .iter()
                .filter_map(|did| match did {
                    Did::Saying(text) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };

        let mut speaking = Speaking::default();
        speaking.heard(1, &chunk("Fixed import in [`feed.rs`](file:///C:/Users/Rocky/.icebow/"), &record);
        assert_eq!(sayings(), ["Fixed import in [`feed.rs`](file:///C:/Users/Rocky/.icebow/"]);
        assert!(speaking.saying_at().is_none(), "leading chunk emits immediately without scheduling a flush");

        tokio::time::advance(Duration::from_millis(30)).await;
        speaking.heard(1, &chunk("worktrees/w195/"), &record);
        let deadline = speaking.saying_at().expect("throttled chunk schedules a trailing flush");
        assert_eq!(sayings().len(), 1, "still within SAYING throttle window");

        tokio::time::advance(Duration::from_millis(20)).await;
        speaking.heard(1, &chunk("feed.rs)."), &record);
        assert_eq!(speaking.saying_at(), Some(deadline), "subsequent chunks reuse the pending flush deadline");

        tokio::time::advance(SAYING).await;
        speaking.flush_saying(1, &record);
        assert!(speaking.saying_at().is_none());
        assert_eq!(
            sayings().last().map(String::as_str),
            Some("Fixed import in [`feed.rs`](file:///C:/Users/Rocky/.icebow/worktrees/w195/feed.rs).")
        );

        // If a tool call commits the words before a pending flush fires, the flush is cancelled.
        tokio::time::advance(Duration::from_millis(20)).await;
        speaking.heard(1, &chunk(" Running tests."), &record);
        assert!(speaking.saying_at().is_some());
        speaking.heard(1, &json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "cargo test" }), &record);
        assert!(speaking.saying_at().is_none(), "committing words via tool_call cancels pending saying flush");

        // If quieted fires while a trailing flush is still pending, it flushes the tail too.
        speaking.heard(1, &chunk("Still waiting"), &record);
        tokio::time::advance(Duration::from_millis(20)).await;
        speaking.heard(1, &chunk(" on tests."), &record);
        assert!(speaking.saying_at().is_some());
        speaking.quieted(1, &record);
        assert!(speaking.saying_at().is_none());
        assert_eq!(sayings().last().map(String::as_str), Some("Still waiting on tests."));
    }

    #[tokio::test(start_paused = true)]
    async fn browser_complete_mid_stream_commits_prior_text_emits_web_step_and_streams_following_text() {
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
        let record = {
            let emitted = emitted.clone();
            move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
        };
        let chunk =
            |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });

        let mut speaking = Speaking::default();
        speaking.heard(1, &chunk("Already output text."), &record);
        tokio::time::advance(Duration::from_millis(10)).await;
        speaking.heard(
            1,
            &chunk("::browser-complete{title=\"Checked available workspace access\"}The workspace connection keeps timing out."),
            &record,
        );
        let (final_message, _) = speaking.end();
        assert_eq!(final_message, "The workspace connection keeps timing out.");

        let events = emitted.lock().unwrap();
        let summary: Vec<String> = events
            .iter()
            .filter_map(|did| match did {
                Did::Saying(text) => Some(format!("saying:{text}")),
                Did::Said(text) => Some(format!("said:{text}")),
                Did::Step { text, detail, .. } => {
                    let kind = detail.as_ref().and_then(|d| d.kind);
                    Some(format!("step:{kind:?}:{text}"))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            summary,
            [
                "saying:Already output text.",
                "said:Already output text.",
                "step:Some(Web):Checked available workspace access",
                "saying:The workspace connection keeps timing out.",
            ]
        );
    }

    #[test]
    fn finish_stop_commits_uncommitted_streamed_words_before_stopping() {
        use std::{collections::BTreeMap, path::PathBuf};

        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
        let record = {
            let emitted = emitted.clone();
            move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
        };
        let words = crate::agent::Words::default();
        let mut speaking = Speaking::new(words.clone(), None);
        let chunk = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Already streamed answer." } });
        speaking.heard(1, &chunk, &record);

        let mut runner = Runner {
            command: Vec::new(),
            start: Start {
                folders: Vec::new(),
                agent_session: None,
                outbox: PathBuf::new(),
                inbox: PathBuf::new(),
                attached: PathBuf::new(),
                tool: None,
                allowed: Vec::new(),
                browser: None,
                desktop: None,
                told: String::new(),
                before: None,
                guardian: false,
                read_only: false,
                skip_predictions: false,
                env: BTreeMap::new(),
                disabled_tools: Vec::new(),
                classifier: None,
                words,
            },
            did: record,
            session: None,
            options: Vec::new(),
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            agy_transcript: None,
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
            last: 1,
            answering: None,
            open: true,
            pending: Vec::new(),
            asked_for: 0,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            before: None,
            last_said: String::new(),
            last_replied: String::new(),
            context_used: 0,
            opening_guesser: None,
            cancelling_guesser: None,
            read_only_denied: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: Vec::new(),
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            folder_deltas: FolderDeltas::default(),
        };
        runner.finish_stop(false);

        let events = emitted.lock().unwrap();
        let said_idx = events.iter().position(|d| matches!(d, Did::Said(t) if t == "Already streamed answer."));
        let stopped_idx = events.iter().position(|d| matches!(d, Did::Stopped));
        assert!(
            matches!((said_idx, stopped_idx), (Some(a), Some(b)) if a < b),
            "expected Did::Said before Did::Stopped, got {events:?}"
        );
    }

    #[tokio::test]
    async fn acp_v2_prompt_waits_for_idle_state_update_and_handles_cancel_request() {
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
        let record = {
            let emitted = emitted.clone();
            move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
        };
        let words = crate::agent::Words::default();
        let speaking = Speaking::new(words.clone(), None);
        let mut runner = Runner {
            command: Vec::new(),
            start: Start {
                folders: Vec::new(),
                agent_session: None,
                outbox: std::path::PathBuf::new(),
                inbox: std::path::PathBuf::new(),
                attached: std::path::PathBuf::new(),
                tool: None,
                allowed: Vec::new(),
                browser: None,
                desktop: None,
                told: String::new(),
                before: None,
                guardian: false,
                read_only: false,
                skip_predictions: false,
                env: std::collections::BTreeMap::new(),
                disabled_tools: Vec::new(),
                classifier: None,
                words,
            },
            did: record,
            session: None,
            options: Vec::new(),
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            agy_transcript: None,
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Prompted { turn: 1, wait: PromptWait::start(7, true), speaking },
            last: 1,
            answering: None,
            open: true,
            pending: vec![Pending {
                request: "tc-1".into(),
                asked: json!(99),
                form: None,
                always: None,
                allows: None,
                is_plan: false,
                is_preview_eval: false,
            }],
            asked_for: 1,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            before: None,
            last_said: String::new(),
            last_replied: String::new(),
            context_used: 0,
            opening_guesser: None,
            cancelling_guesser: None,
            read_only_denied: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: Vec::new(),
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            folder_deltas: FolderDeltas::default(),
        };

        // `$/cancel_request` prunes matching pending permission request.
        runner
            .heard(Heard::Told { method: "$/cancel_request".into(), params: json!({ "requestId": 99 }) })
            .await
            .unwrap();
        assert!(runner.pending.is_empty());

        // ACP v2 `session/prompt` ack returns `{ messageId }` and keeps the turn running.
        runner.answered(7, Ok(json!({ "messageId": "usr_1" }))).await.unwrap();
        assert!(matches!(runner.doing, Doing::Prompted { wait: PromptWait::State { ack: None, .. }, .. }));

        // Streaming chunks + running state keep the turn alive; idle `state_update` finishes it.
        runner.updated(None, &json!({ "sessionUpdate": "state_update", "state": "running" })).await.unwrap();
        runner
            .updated(
                None,
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "messageId": "msg_1",
                    "content": { "type": "text", "text": "Done via v2." }
                }),
            )
            .await
            .unwrap();
        assert!(matches!(runner.doing, Doing::Prompted { .. }));

        runner
            .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
            .await
            .unwrap();
        assert!(matches!(runner.doing, Doing::Idle));
        let events = emitted.lock().unwrap();
        assert!(events.iter().any(|d| matches!(d, Did::Finished(t) if t == "Done via v2.")), "{events:?}");

        // `state_update` with `stopReason: "error"` converts to `Refused` error cleanly.
        let err = state_update_result(&json!({
            "sessionUpdate": "state_update",
            "state": "idle",
            "stopReason": "error",
            "error": { "code": -32000, "message": "Authentication required" }
        }))
        .unwrap_err();
        assert_eq!(
            unable(&anyhow::Error::new(err)),
            Some((crate::agent::Out::Refused, "Authentication required".into()))
        );
    }

    #[tokio::test]
    async fn acp_v2_steered_prompt_ignores_stale_idle_before_ack_and_merges_pre_turn_steer() {
        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
        let record = {
            let emitted = emitted.clone();
            move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
        };
        let words = crate::agent::Words::default();
        let speaking = Speaking::new(words.clone(), None);
        let mut runner = Runner {
            command: Vec::new(),
            start: Start {
                folders: Vec::new(),
                agent_session: None,
                outbox: std::path::PathBuf::new(),
                inbox: std::path::PathBuf::new(),
                attached: std::path::PathBuf::new(),
                tool: None,
                allowed: Vec::new(),
                browser: None,
                desktop: None,
                told: String::new(),
                before: None,
                guardian: false,
                read_only: false,
                skip_predictions: false,
                env: std::collections::BTreeMap::new(),
                disabled_tools: Vec::new(),
                classifier: None,
                words,
            },
            did: record,
            session: None,
            options: Vec::new(),
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            agy_transcript: None,
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Prompted { turn: 1, wait: PromptWait::steer(12, true), speaking },
            last: 1,
            answering: None,
            open: true,
            pending: Vec::new(),
            asked_for: 0,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            before: None,
            last_said: String::new(),
            last_replied: String::new(),
            context_used: 0,
            opening_guesser: None,
            cancelling_guesser: None,
            read_only_denied: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: Vec::new(),
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            folder_deltas: FolderDeltas::default(),
        };

        // A stale `idle` from the preceding cycle arriving before the steered prompt's `{ messageId }`
        // ack must not finish the turn prematurely.
        runner
            .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
            .await
            .unwrap();
        assert!(matches!(runner.doing, Doing::Prompted { wait: PromptWait::State { ack: Some(12), .. }, .. }));

        // Once the steered prompt is acknowledged, streaming + idle finishes the turn.
        runner.answered(12, Ok(json!({ "messageId": "usr_2" }))).await.unwrap();
        runner
            .updated(
                None,
                &json!({
                    "sessionUpdate": "agent_message",
                    "messageId": "msg_2",
                    "content": [{ "type": "text", "text": "Steered via v2." }]
                }),
            )
            .await
            .unwrap();
        runner
            .updated(None, &json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }))
            .await
            .unwrap();
        assert!(matches!(runner.doing, Doing::Idle));
        assert!(
            emitted.lock().unwrap().iter().any(|d| matches!(d, Did::Finished(t) if t == "Steered via v2.")),
            "{:?}",
            emitted.lock().unwrap()
        );

        // An `Ask::Steer` arriving while Turn 2 is still waiting to start (e.g. during startup
        // `confirm_model` option confirmation) merges into that pending turn rather than queueing a
        // separate follow-up turn.
        runner.waiting.push_back(Said {
            turn: 2,
            of: Some(1),
            text: "Initial ask".into(),
            files: vec![std::path::PathBuf::from("a.png")],
            wakes: false,
        });
        runner
            .asked(Ask::Steer {
                turn: 2,
                text: "Extra context".into(),
                files: vec![std::path::PathBuf::from("b.png"), std::path::PathBuf::from("a.png")],
            })
            .await
            .unwrap();
        assert_eq!(runner.waiting.len(), 1);
        let merged = runner.waiting.front().unwrap();
        assert_eq!(merged.text, "Initial ask\n\nExtra context");
        assert_eq!(merged.files, vec![std::path::PathBuf::from("a.png"), std::path::PathBuf::from("b.png")]);
    }

    #[tokio::test]
    async fn antigravity_transcript_completes_subagents_mid_turn_and_turn_end_settles_remaining() {
        use std::{
            io::Write,
            sync::atomic::{AtomicU64, Ordering},
        };

        static SEQ: AtomicU64 = AtomicU64::new(1);
        let dir = std::env::temp_dir().join(format!(
            "icebow-acp-subagent-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("transcript.jsonl");

        let emitted = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Did>::new()));
        let record = {
            let emitted = emitted.clone();
            move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
        };
        let words = crate::agent::Words::default();
        let speaking = Speaking::new(words.clone(), None);
        let mut runner = Runner {
            command: vec!["agy".into(), "acp".into()],
            start: Start {
                folders: Vec::new(),
                agent_session: None,
                outbox: std::path::PathBuf::new(),
                inbox: std::path::PathBuf::new(),
                attached: std::path::PathBuf::new(),
                tool: None,
                allowed: Vec::new(),
                browser: None,
                desktop: None,
                told: String::new(),
                before: None,
                guardian: false,
                read_only: false,
                skip_predictions: false,
                env: std::collections::BTreeMap::new(),
                disabled_tools: Vec::new(),
                classifier: None,
                words,
            },
            did: record,
            session: None,
            options: Vec::new(),
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            agy_transcript: Some(transcript::AgyTranscript::at_path(path.clone(), false)),
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
            last: 1,
            answering: None,
            open: true,
            pending: Vec::new(),
            asked_for: 0,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            before: None,
            last_said: String::new(),
            last_replied: String::new(),
            context_used: 0,
            opening_guesser: None,
            cancelling_guesser: None,
            read_only_denied: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: Vec::new(),
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            folder_deltas: FolderDeltas::default(),
        };

        // Launch two Antigravity subagents whose ACP completion omits rawOutput (no conversationId).
        for (id, role) in [("sub_1", "Integration Test Pruner"), ("sub_2", "Protocol & Relay Test Pruner")] {
            runner
                .updated(
                    None,
                    &json!({
                        "sessionUpdate": "tool_call",
                        "toolCallId": id,
                        "name": "invoke_subagent",
                        "kind": "other",
                        "status": "in_progress",
                        "title": "invoke_subagent",
                        "rawInput": { "Role": role, "Prompt": format!("Prune for {role}") }
                    }),
                )
                .await
                .unwrap();
            runner
                .updated(None, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" }))
                .await
                .unwrap();
        }
        // Also launch a swarm worker that should survive across turns until explicitly killed.
        runner
            .updated(
                None,
                &json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "sw_1",
                    "name": "swarm",
                    "kind": "other",
                    "status": "in_progress",
                    "title": "swarm",
                    "rawInput": { "action": "add", "name": "worker-1", "brief": "Help." }
                }),
            )
            .await
            .unwrap();
        runner
            .updated(None, &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "sw_1", "status": "completed" }))
            .await
            .unwrap();

        assert!(runner.has_running_non_swarm_subagent());

        // Antigravity writes spawn receipts + completion of sub_1 to transcript.jsonl mid-turn.
        let mut file = std::fs::File::create(&path).unwrap();
        writeln!(
            file,
            r#"{{"step_index":20,"type":"PLANNER_RESPONSE","tool_calls":[{{"name":"invoke_subagent","args":{{"Role":"\"Integration Test Pruner\""}}}},{{"name":"invoke_subagent","args":{{"Role":"\"Protocol & Relay Test Pruner\""}}}}]}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"step_index":21,"type":"GENERIC","content":"Created the following subagent:\n{{\"conversationId\":\"11111111-1111-1111-1111-111111111111\"}}"}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"step_index":22,"type":"GENERIC","content":"Created the following subagent:\n{{\"conversationId\":\"22222222-2222-2222-2222-222222222222\"}}"}}"#
        )
        .unwrap();
        writeln!(
            file,
            r#"{{"step_index":23,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] timestamp=2026-12-16T05:06:21Z sender=system priority=MESSAGE_PRIORITY_HIGH content=Subagent 11111111-1111-1111-1111-111111111111 has gone idle. This was the subagent's most recent response: Removed 9 low-value tests.\n</SYSTEM_MESSAGE>"}}"#
        )
        .unwrap();
        file.flush().unwrap();

        runner.poll_agy_transcript();
        {
            let events = emitted.lock().unwrap();
            assert!(
                events.iter().any(|d| matches!(
                    d,
                    Did::Step { detail: Some(detail), update: true, .. }
                        if detail.id == "sub_1"
                            && detail.status == icebow_proto::StepStatus::Done
                            && detail.output.as_deref() == Some("Removed 9 low-value tests.")
                )),
                "sub_1 should complete mid-turn with its result: {events:?}"
            );
            assert!(
                !events.iter().any(|d| matches!(
                    d,
                    Did::Step { detail: Some(detail), .. }
                        if detail.id == "sub_2" && detail.status == icebow_proto::StepStatus::Done
                )),
                "sub_2 must stay Running until it completes: {events:?}"
            );
        }

        // Finishing the turn settles sub_2 (no live subagent tasks) while carrying swarm worker sw_1.
        runner
            .updated(
                None,
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "All done." }
                }),
            )
            .await
            .unwrap();
        runner.answered(1, Ok(json!({ "stopReason": "end_turn" }))).await.unwrap();

        let events = emitted.lock().unwrap();
        let sub2_done_idx = events.iter().position(|d| {
            matches!(
                d,
                Did::Step { detail: Some(detail), update: true, .. }
                    if detail.id == "sub_2" && detail.status == icebow_proto::StepStatus::Done
            )
        });
        let finished_idx = events.iter().position(|d| matches!(d, Did::Finished(t) if t == "All done."));
        assert!(
            matches!((sub2_done_idx, finished_idx), (Some(a), Some(b)) if a < b),
            "remaining non-swarm subagent must settle before Did::Finished: {events:?}"
        );
        assert!(!runner.running_subagents.is_empty(), "swarm worker sw_1 should remain carried across turns");
        assert!(
            !runner.running_subagents.has_running_non_swarm(),
            "no non-swarm subagents should leak into carried running_subagents"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_deltas_formats_added_removed_and_cancels_round_trips() {
        let mut deltas = FolderDeltas::default();
        assert_eq!(deltas.take_notice(), None);

        deltas.record_added("blutter".into(), PathBuf::from("/code/blutter"));
        assert_eq!(
            deltas.take_notice().as_deref(),
            Some("[Session context updated \u{2014} added repository: blutter (/code/blutter).]")
        );
        assert_eq!(deltas.take_notice(), None);

        // Adding then immediately removing the same repo before a turn cancels out.
        deltas.record_added("blutter".into(), PathBuf::from("/code/blutter"));
        deltas.record_removed("blutter".into(), PathBuf::from("/code/blutter"));
        assert_eq!(deltas.take_notice(), None);

        // Multiple additions and a removal format cleanly.
        deltas.record_added("api".into(), PathBuf::from("/code/api"));
        deltas.record_added("web".into(), PathBuf::from("/code/web"));
        deltas.record_removed("old".into(), PathBuf::from("/code/old"));
        assert_eq!(
            deltas.take_notice().as_deref(),
            Some(
                "[Session context updated \u{2014} added repositories: api (/code/api), web (/code/web); removed repository: old (/code/old).]"
            )
        );
    }

    #[tokio::test]
    async fn ask_folders_updates_start_folders_immediately_and_queues_delta_mid_turn() {
        let words = super::super::Words::default();
        let speaking = Speaking::new(words.clone(), None);
        let mut runner = Runner {
            command: Vec::new(),
            start: Start {
                folders: vec![PathBuf::from("/code/primary")],
                agent_session: Some("sess-1".into()),
                outbox: PathBuf::new(),
                inbox: PathBuf::new(),
                attached: PathBuf::new(),
                tool: None,
                allowed: Vec::new(),
                browser: None,
                desktop: None,
                told: String::new(),
                before: None,
                guardian: false,
                read_only: false,
                skip_predictions: false,
                env: std::collections::BTreeMap::new(),
                disabled_tools: Vec::new(),
                classifier: None,
                words,
            },
            did: |_, _| {},
            session: None,
            options: Vec::new(),
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            agy_transcript: None,
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Prompted { turn: 1, wait: PromptWait::Response(1), speaking },
            last: 1,
            answering: None,
            open: true,
            pending: Vec::new(),
            asked_for: 0,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            before: None,
            last_said: String::new(),
            last_replied: String::new(),
            context_used: 0,
            opening_guesser: None,
            cancelling_guesser: None,
            read_only_denied: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: Vec::new(),
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            folder_deltas: FolderDeltas::default(),
        };

        runner
            .asked(Ask::Folders {
                folders: vec![PathBuf::from("/code/primary"), PathBuf::from("/code/blutter")],
                added: vec![("blutter".into(), PathBuf::from("/code/blutter"))],
                removed: Vec::new(),
            })
            .await
            .unwrap();

        assert_eq!(
            runner.start.folders,
            vec![PathBuf::from("/code/primary"), PathBuf::from("/code/blutter")],
            "start.folders must update immediately mid-turn so permission/Guardian roots include the added repo"
        );
        assert!(!runner.can_reconnect_for_folders_now(), "cannot reconnect while a turn is actively running");

        let mut next = Said { turn: 2, of: None, text: "Check blutter.py".into(), files: Vec::new(), wakes: false };
        runner.prepend_folder_notice(&mut next);
        assert!(next.text.starts_with("[Session context updated \u{2014} added repository: blutter (/code/blutter).]"));
        assert!(next.text.ends_with("Check blutter.py"));
    }

    #[test]
    fn substantive_progress_distinguishes_streaming_tool_output_from_empty_pings() {
        assert!(is_substantive_progress(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "status": "in_progress",
            "content": [{"type": "content", "content": {"type": "text", "text": "running 12/40 tests"}}]
        })));
        assert!(is_substantive_progress(&json!({
            "sessionUpdate": "agent_thought_chunk",
            "content": {"type": "text", "text": "Analyzing stack trace"}
        })));
        assert!(!is_substantive_progress(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "status": "in_progress"
        })));
        assert!(!is_substantive_progress(&json!({
            "sessionUpdate": "state_update",
            "state": "running"
        })));

        let mut speaking = Speaking::default();
        let emitted = std::cell::RefCell::new(Vec::new());
        let record = |_turn: u64, did: Did| emitted.borrow_mut().push(did);
        // First tool_call emits Did::Step (which updates last_heartbeat).
        speaking.heard(
            1,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "c1",
                "title": "Run tests",
                "kind": "execute",
                "status": "in_progress"
            }),
            &record,
        );
        assert!(emitted.borrow().iter().any(|d| matches!(d, Did::Step { .. })));
        emitted.borrow_mut().clear();

        // Force heartbeat window elapsed so streaming tool_call_update (suppressed by calls.rs)
        // emits Did::Heartbeat instead of looking silent.
        speaking.last_heartbeat = Some(tokio::time::Instant::now() - HEARTBEAT - Duration::from_secs(1));
        speaking.heard(
            1,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "c1",
                "status": "in_progress",
                "rawOutput": "test ok\n"
            }),
            &record,
        );
        assert_eq!(emitted.borrow().as_slice(), &[Did::Heartbeat]);
    }

    #[tokio::test]
    async fn deferred_mode_promotes_when_tier_loads_and_lost_restores_last_chosen() {
        let emitted = std::cell::RefCell::new(Vec::new());
        let record = |_turn: u64, did: Did| emitted.borrow_mut().push(did);
        let opt = |id: &str, cat: &str, values: &[&str], current: &str| AgentOption {
            id: id.into(),
            name: id.into(),
            about: String::new(),
            category: cat.into(),
            choices: values
                .iter()
                .map(|v| icebow_proto::OptionChoice { value: (*v).into(), name: (*v).into(), about: String::new() })
                .collect(),
            current: current.into(),
            chosen: String::new(),
        };
        let mut runner = Runner {
            command: vec!["agy".into(), "acp".into()],
            start: Start {
                folders: Vec::new(),
                agent_session: None,
                outbox: PathBuf::new(),
                inbox: PathBuf::new(),
                attached: PathBuf::new(),
                tool: None,
                allowed: Vec::new(),
                browser: None,
                desktop: None,
                told: String::new(),
                before: None,
                guardian: false,
                read_only: false,
                skip_predictions: false,
                env: std::collections::BTreeMap::new(),
                disabled_tools: Vec::new(),
                classifier: None,
                words: super::super::Words::default(),
            },
            did: &record,
            session: None,
            options: vec![opt("mode", "mode", &["default", "accept-edits", "plan"], "default")],
            commands: Vec::new(),
            legacy_modes: false,
            legacy_models: false,
            chosen: VecDeque::new(),
            deferred_chosen: Vec::new(),
            choosing: None,
            tasks: Tasks::default(),
            running_subagents: shape::RunningSubagents::default(),
            agy_transcript: None,
            subagent_poll_at: None,
            ran: Ran::default(),
            tool_calls: ToolCalls::default(),
            waiting: VecDeque::new(),
            pending_compact: None,
            steering: HashMap::new(),
            follow: VecDeque::new(),
            doing: Doing::Idle,
            last: 1,
            answering: None,
            open: true,
            pending: Vec::new(),
            asked_for: 0,
            allowed: Allowed::new(Vec::new()),
            stopping: None,
            allowed_while_planning: false,
            before: None,
            last_said: String::new(),
            last_replied: String::new(),
            context_used: 0,
            opening_guesser: None,
            cancelling_guesser: None,
            read_only_denied: None,
            read_only_continuations: 0,
            plan_answered: false,
            confirm_model: false,
            last_chosen: vec![("mode".into(), "auto".into())],
            desired_model: None,
            active_said: None,
            retried_model_turn: None,
            last_model_error: None,
            needs_folder_reconnect: false,
            folder_deltas: FolderDeltas::default(),
        };

        // Cold-start omitted tier-gated `auto`: defer it rather than dropping it.
        assert!(!wanted(&runner.options, "mode", "auto", false));
        runner.defer_unoffered("mode".into(), "auto".into());
        assert_eq!(runner.deferred_chosen, vec![("mode".into(), "auto".into())]);

        // An intermediate `current_mode_update` reporting `default` while `auto` is deferred must
        // not emit `Did::Switched` and overwrite the session's `auto` preference.
        runner.options[0].current = "plan".into();
        runner
            .updated(None, &json!({ "sessionUpdate": "current_mode_update", "currentModeId": "default" }))
            .await
            .unwrap();
        assert!(
            !emitted.borrow().iter().any(|d| matches!(d, Did::Switched { .. })),
            "deferred mode must suppress spurious Did::Switched: {:?}",
            emitted.borrow()
        );

        // Once tier loads and `config_option_update` includes `auto`, `promote_deferred` re-queues
        // `("mode", "auto")` into `runner.chosen`.
        runner
            .updated(
                None,
                &json!({
                    "sessionUpdate": "config_option_update",
                    "configOptions": [{
                        "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                        "currentValue": "default",
                        "options": [
                            { "value": "default", "name": "Default" },
                            { "value": "accept-edits", "name": "Accept edits" },
                            { "value": "auto", "name": "Auto" },
                            { "value": "plan", "name": "Plan" }
                        ]
                    }]
                }),
            )
            .await
            .unwrap();
        assert!(runner.deferred_chosen.is_empty());
        assert_eq!(runner.chosen, VecDeque::from(vec![("mode".into(), "auto".into())]));

        // After `lost()`, `runner.chosen` is restored from `runner.last_chosen` so a subsequent
        // `session/load` (which resets Antigravity's mode to `default`) re-applies `auto`.
        runner.chosen.clear();
        runner.lost();
        assert_eq!(runner.chosen, VecDeque::from(vec![("mode".into(), "auto".into())]));
    }
}
