//! Running an ACP agent session: coordinating turns, options, steering, rewind, background tasks,
//! and wiring permissions, compaction, and next-prompt predictions over the stdio JSON-RPC wire.

mod compact;
mod journal;
#[cfg(unix)]
mod leftovers;
mod options;
mod permissions;
mod process;
mod retelling;
mod session;
mod speaking;
mod subagents;
#[cfg(test)]
mod tests;
mod transcript;
mod untold;
mod wire;

use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::{AgentCommand, AgentOption, CompactMode, CompactionTrigger};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

pub(super) use self::session::fork;
use self::{
    compact::CompactKind,
    options::{ExecutorModelError, detect_executor_model_error, switched},
    permissions::{Pending, ToolCalls},
    retelling::{Retelling, Told},
    session::{apply_mode_update, open, reconnect},
    speaking::{Speaking, did_of},
    subagents::Subagents,
    untold::{SleepGuard, Untold},
    wire::{HELLO, Heard, Refused, Wire, refusal, unable},
};
pub(crate) use self::{
    process::{agent_peer_session, is_agent_peer_pid},
    session::{Probed, TerminalLogin, probe, works},
};
use super::{
    Ask, Before, CANCEL_GRACE, Did, Start,
    dialect::Steering,
    permits::{
        Shell,
        always::{self, Allowed},
        sleep,
    },
    ran::Ran,
    shape::{self, CallTokens, StepTimes, UsageReport},
    tasks::{Noticed, Tasks},
};

const IDLE: Duration = Duration::from_secs(15 * 60);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(15);
const NEWS_POLL: Duration = Duration::from_millis(500);
const IMPLICIT_TURN_SETTLE_AFTER_PROSE: Duration = Duration::from_secs(10);
const IMPLICIT_TURN_SETTLE_QUIET: Duration = Duration::from_secs(60);

const PICTURE: u64 = 4 * 1024 * 1024;
const STEER: &str = "_session/steering";
/// How a session goes back in ACP v2, and before it in v1.
const REWIND: &str = "session/rewind";
const REWIND_V1: &str = "_session/rewind";
const AGAIN: Duration = Duration::from_millis(500);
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

/// Why an ACP v2 agent did not go back, which it says in words alone.
fn not_rewound(why: &anyhow::Error) -> String {
    let said = format!("{why:#}");
    if said.contains("compaction") { refused("beforeCompaction") } else { said }
}

/// One of the agent's own options being set in its session, whose answer is awaited.
struct Choosing {
    asked: u64,
    option: String,
    value: String,
    deadline: tokio::time::Instant,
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
    // Build from the original request on every send. A refused steer can be retried as a follow-up.
    fn prompt(&self, pictures: bool, options: &[AgentOption], source: &super::InstructionSource) -> Vec<Value> {
        let model = options.iter().find(|o| o.kind() == Some(icebow_proto::OptionKind::Model));
        if let Some(model) = model
            && !super::is_command(&self.text)
            && let Some(words) = source.read().models.get(&model.current)
            && !words.text.trim().is_empty()
        {
            let text = format!(
                "Model instructions for this turn only:\n{}\n\nUser request:\n{}",
                words.text.trim(),
                self.text
            );
            return self.blocks(pictures, &text);
        }
        self.blocks(pictures, &self.text)
    }

    fn blocks(&self, pictures: bool, text: &str) -> Vec<Value> {
        let with = |file: &std::path::PathBuf| {
            let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let link = json!({ "type": "resource_link", "uri": crate::attached::address(file), "name": name });
            std::iter::once(link).chain(picture(file).filter(|_| pictures))
        };
        let text = (!text.is_empty() || self.files.is_empty()).then(|| json!({ "type": "text", "text": text }));
        text.into_iter().chain(self.files.iter().flat_map(with)).collect()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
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

fn has_non_empty_content_text(update: &Value) -> bool {
    let content = &update["content"];
    if let Some(text) = content["text"].as_str() {
        return !text.is_empty();
    }
    if let Some(items) = content.as_array() {
        return items.iter().any(|item| item["text"].as_str().is_some_and(|t| !t.is_empty()));
    }
    content.as_str().is_some_and(|t| !t.is_empty())
}

/// Whether an unsolicited `session/update` arriving while `Doing::Idle` represents active
/// autonomous agent work (as Antigravity emits after a background task or subagent wakes it up
/// without sending an ACP `async_task_spawned` or ACP v2 `state_update` lifecycle signal).
fn is_autonomous_turn_activity(update: &Value) -> bool {
    match update["sessionUpdate"].as_str() {
        Some("agent_message_chunk" | "agent_message" | "agent_thought_chunk" | "agent_thought") => {
            has_non_empty_content_text(update)
        }
        Some("tool_call") => true,
        Some("tool_call_update") => {
            let ended = matches!(update["status"].as_str(), Some("completed" | "failed"))
                || update["_meta"]["terminal_exit"].is_object();
            !ended
        }
        Some("plan") => update["entries"].as_array().is_some_and(|entries| !entries.is_empty()),
        Some("plan_update") => {
            update["plan"]["entries"].as_array().is_some_and(|entries| !entries.is_empty())
                || update["plan"]["content"]
                    .as_str()
                    .or_else(|| update["plan"]["markdown"].as_str())
                    .is_some_and(|s| !s.trim().is_empty())
        }
        _ => false,
    }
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
        /// True when this autonomous turn was inferred from unsolicited `session/update` traffic
        /// (without an explicit `async_task_spawned` or ACP v2 `state_update` signal), so Icebow
        /// settles it back to `Idle` once updates go quiet and no calls or permissions are live.
        implicit: bool,
        implicit_settle_at: Option<tokio::time::Instant>,
    },
}

struct Session {
    wire: Wire,
    id: String,
    /// Primary working directory (`cwd`) this live wire was opened with.
    cwd: PathBuf,
    /// Whether this agent supports `session/load` or `session/resume`.
    can_resume: bool,
    /// Whether this agent supports both `additionalDirectories` and `session/load` or
    /// `session/resume`, so Icebow can auto-reconnect after a turn when additional folders change.
    can_reconnect_for_folders: bool,
    retelling: Retelling,
    tokens: CallTokens,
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
    step_times: Arc<StepTimes>,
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
    /// Those that work in sessions of their own.
    subagents: Subagents,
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
    /// Reason for the latest read-only permission denial in the active turn, used to recover when
    /// an agent (such as Antigravity) cancels the entire turn on permission rejection.
    read_only_denied: Option<String>,
    /// Why the agent of a read-only role would not ask before it acts, so that it is told of no turn.
    acts_unasked: Option<String>,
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
    /// What goes ahead of the next words sent to the agent.
    untold: Untold,
    /// Detects and interrupts long foreground `sleep` calls on the main turn.
    sleep_guard: SleepGuard,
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
                if self.open && self.session.is_some() && !self.chosen.is_empty() && !self.is_stopping() {
                    self.choose().await;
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
            let flush_saying = match &self.doing {
                Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => speaking.saying_at(),
                Doing::Idle | Doing::Compacting { .. } => None,
            };
            let stilled = match &self.doing {
                Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => speaking.quiet_at(),
                Doing::Idle | Doing::Compacting { .. } => None,
            };
            let choosing_at = self.choosing.as_ref().map(|choosing| choosing.deadline);
            let cancel_at = self.stopping;
            let implicit_settle_at = match &self.doing {
                Doing::OnItsOwn { implicit: true, implicit_settle_at, .. } => *implicit_settle_at,
                _ => None,
            };
            let may_have_news = self.agy_transcript.is_some() && self.has_running_non_swarm_subagent()
                || self.session.as_ref().is_some_and(|session| session.retelling.keeps_news());
            if may_have_news {
                if self.subagent_poll_at.is_none() {
                    self.subagent_poll_at = Some(tokio::time::Instant::now() + NEWS_POLL);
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
                () = tokio::time::sleep_until(flush_saying.unwrap_or_else(tokio::time::Instant::now)), if flush_saying.is_some() => {
                    if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking, .. } = &mut self.doing {
                        speaking.flush_saying(*turn, &self.did);
                    }
                }
                () = tokio::time::sleep_until(stilled.unwrap_or_else(tokio::time::Instant::now)), if stilled.is_some() => {
                    if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking, .. } = &mut self.doing {
                        speaking.quieted(*turn, &self.did);
                    }
                }
                () = tokio::time::sleep_until(implicit_settle_at.unwrap_or_else(tokio::time::Instant::now)), if implicit_settle_at.is_some() => {
                    self.finish_on_its_own();
                }
                () = tokio::time::sleep_until(choosing_at.unwrap_or_else(tokio::time::Instant::now)), if choosing_at.is_some() => {
                    if let Some(choosing) = self.choosing.take() {
                        crate::host_log!(
                            "agent timed out applying option {}={}; continuing",
                            choosing.option,
                            choosing.value
                        );
                        self.did_not_choose(&choosing.option, "it did not answer in time");
                        self.choose().await;
                    }
                }
                () = tokio::time::sleep_until(cancel_at.unwrap_or_else(tokio::time::Instant::now)), if cancel_at.is_some() => {
                    self.finish_stop(true);
                }
                () = tokio::time::sleep_until(subagent_poll_at.unwrap_or_else(tokio::time::Instant::now)), if subagent_poll_at.is_some() => {
                    self.subagent_poll_at = None;
                    self.catch_up();
                }
            }
        }
    }

    fn has_running_non_swarm_subagent(&self) -> bool {
        match &self.doing {
            Doing::Prompted { speaking, .. } | Doing::OnItsOwn { speaking, .. } => {
                speaking.has_running_non_swarm_subagent()
            }
            Doing::Idle | Doing::Compacting { .. } => self.running_subagents.has_running_non_swarm(),
        }
    }

    /// Hears what the agent keeps of its subagents and does not tell.
    fn catch_up(&mut self) {
        self.poll_agy_transcript();
        let news = self.session.as_mut().map(|session| session.retelling.news());
        self.follow(news.unwrap_or_default());
    }

    /// Hears the end of a turn the agent was asked for as that of the subagents it waited for.
    fn turn_over(&mut self) {
        self.poll_agy_transcript();
        let over = self.session.as_mut().map(|session| session.retelling.turn_over());
        self.follow(over.unwrap_or_default());
        self.report_tokens();
    }

    fn report_tokens(&mut self) {
        if let Some(report) = self.session.as_mut().and_then(|session| session.tokens.report()) {
            (self.did)(self.last, Did::Used(report));
        }
    }

    /// Hears what is told of subagents alone.
    fn follow(&mut self, news: Vec<Told>) {
        for Told { of, update } in news {
            let own = self.session.as_ref().map(|session| session.id.as_str());
            for told in self.subagents.hear(own, of.as_deref(), &update, now_ms()) {
                self.show_subagent(&told);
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
            Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking, .. } => {
                let turn = *turn;
                for event in events {
                    speaking.apply_transcript_event(turn, event, &self.did);
                }
            }
            Doing::Idle | Doing::Compacting { .. } => {
                for event in events {
                    match event {
                        transcript::TranscriptEvent::Spawned { agent_id, role } => {
                            if let Some(shown) = self.running_subagents.bind_subagent_id(&agent_id, role.as_deref()) {
                                (self.did)(self.last, did_of(shown));
                            }
                        }
                        transcript::TranscriptEvent::Doing { agent_id, doing } => {
                            for shown in self.running_subagents.update(&transcript::progress(&agent_id, &doing)) {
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

    fn working(&self) -> bool {
        matches!(self.doing, Doing::Prompted { .. } | Doing::Compacting { .. } | Doing::OnItsOwn { .. })
    }

    fn is_stopping(&self) -> bool {
        self.stopping.is_some()
    }

    fn finish_stop(&mut self, timed_out: bool) {
        self.turn_over();
        self.stopping = None;
        self.read_only_denied = None;
        self.read_only_continuations = 0;
        self.plan_answered = false;
        self.active_said = None;
        self.tool_calls.clear();
        let continued =
            self.sleep_guard.queue_followup_on_stop(&mut self.steering, &mut self.follow, &mut self.waiting);
        match std::mem::replace(&mut self.doing, Doing::Idle) {
            Doing::Prompted { turn, mut speaking, .. } | Doing::OnItsOwn { turn, mut speaking, .. } => {
                if continued {
                    self.running_subagents = speaking.take_running_subagents();
                } else {
                    speaking.finish_running_subagents(turn, &self.did);
                    for shown in self.running_subagents.finish_all() {
                        (self.did)(turn, did_of(shown));
                    }
                }
                let (message, plan) = speaking.end();
                if !continued && !message.is_empty() {
                    (self.did)(turn, Did::Said(message));
                }
                if let Some(plan) = plan {
                    (self.did)(turn, Did::Proposal(plan));
                }
                self.start.words.clear();
                if !continued {
                    (self.did)(turn, Did::Stopped);
                }
                self.follow.clear();
                self.steering.clear();
            }
            Doing::Compacting { turn, compaction_id, trigger, .. } => {
                if !continued {
                    for shown in self.running_subagents.finish_all() {
                        (self.did)(turn, did_of(shown));
                    }
                }
                self.start.words.clear();
                (self.did)(turn, compact::called_off(compaction_id, trigger));
                if !continued {
                    (self.did)(turn, Did::Stopped);
                }
            }
            Doing::Idle => {
                if !continued {
                    for shown in self.running_subagents.finish_all() {
                        (self.did)(self.last, did_of(shown));
                    }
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
        self.subagents = Subagents::default();
        self.agy_transcript = None;
        self.subagent_poll_at = None;
        for option in &mut self.options {
            option.current.clear();
        }
        self.chosen = self.last_chosen.clone().into();
        self.deferred_chosen.clear();
        if !std::mem::take(&mut self.tasks).listed().is_empty() {
            (self.did)(self.last, Did::Tasks(Vec::new()));
        }
    }

    fn apply_opened(&mut self, opened: session::Opened) -> bool {
        let turn = self.last;
        (self.did)(turn, Did::AgentSession(opened.id.clone()));
        let kept = opened.over.is_none();
        let afresh = self.start.agent_session.is_none() || !kept;
        self.start.agent_session = Some(opened.id.clone());
        if let Some(before) = self.start.before.take().filter(|before| afresh || before.waits) {
            self.untold.owe(before);
        }
        if afresh {
            let folders = self.start.projects.now.clone();
            self.untold.knows(folders.clone());
            (self.did)(turn, Did::ToldProjects { folders, afresh: true });
        }
        // Kept beside the agent's session, which is taken up again as it is whenever its agent goes.
        if afresh && self.untold.owes_before() {
            (self.did)(turn, Did::BeforeWaits(true));
        }
        if let Some(over) = opened.over {
            let told =
                if self.untold.owes_before() { ", told what came before" } else { " and remembers nothing of it" };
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
        if afresh {
            (self.did)(turn, Did::Used(UsageReport::anew()));
        }
        let tokens = CallTokens::after(&opened.usage);
        for usage in opened.usage {
            (self.did)(turn, Did::Used(usage));
        }
        if let Some(name) = opened.name {
            (self.did)(turn, Did::Named(name));
        }
        (self.did)(turn, Did::Steers(opened.wire.dialect().steering != Steering::Waits));
        self.confirm_model |= afresh && opened.wire.dialect().confirm_model_on_open;
        self.agy_transcript = opened
            .wire
            .dialect()
            .is_antigravity
            .then(|| transcript::AgyTranscript::for_session(&self.command, &opened.id, &opened.cwd))
            .flatten();
        self.subagent_poll_at = None;
        self.session = Some(Session {
            tokens,
            retelling: Retelling::new(opened.wire.dialect(), &self.start, &opened.id, &opened.cwd),
            wire: opened.wire,
            id: opened.id,
            cwd: opened.cwd,
            can_resume: opened.can_resume,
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
        matches!(self.doing, Doing::Idle)
            && self.choosing.is_none()
            && !self.tasks.busy()
            && self.pending.is_empty()
            && !self.has_running_non_swarm_subagent()
    }

    async fn reconnect_for_folders(&mut self) {
        self.needs_folder_reconnect = false;
        let Some((cwd_changed, can_resume, can_reconnect)) = self.session.as_ref().map(|session| {
            (
                self.start.folders.first().is_some_and(|first| *first != session.cwd),
                session.can_resume,
                session.can_reconnect_for_folders,
            )
        }) else {
            return;
        };
        if !cwd_changed && !can_reconnect {
            return;
        }
        self.session = None;
        self.choosing = None;
        self.subagents = Subagents::default();
        self.agy_transcript = None;
        self.subagent_poll_at = None;
        for option in &mut self.options {
            option.current.clear();
        }
        self.chosen = self.last_chosen.clone().into();
        self.deferred_chosen.clear();
        if self.start.agent_session.is_none() || (!can_reconnect && !can_resume) {
            return;
        }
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

    async fn rewind(&mut self, cursor: &str) -> Result<(), String> {
        if self.working() {
            return Err(refused("busy"));
        }
        self.doing = Doing::Idle;
        if self.session.is_none() {
            // Never one begun afresh in its place: that would leave the conversation behind for good.
            let opened = reconnect(&self.command, &self.start).await.map_err(|why| {
                crate::host_log!("a session was not picked up to go back in it: {why:#}");
                "The agent could not pick up this session, so it cannot go back in it.".to_owned()
            })?;
            self.apply_opened(opened);
        }
        let session = self.session.as_mut().ok_or_else(|| refused(""))?;
        let asked = json!({ "sessionId": session.id, "cursorId": cursor });
        if session.wire.dialect().is_v2() {
            // It would stop what runs in the background, where an agent before v2 refuses.
            if self.tasks.busy() {
                return Err(refused("backgroundWork"));
            }
            return session.wire.call(REWIND, asked, HELLO).await.map(drop).map_err(|why| not_rewound(&why));
        }
        for tries in 1..=3 {
            let said = session.wire.call(REWIND_V1, asked.clone(), HELLO).await.map_err(|why| format!("{why:#}"))?;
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

    async fn begin(&mut self, mut said: Said) -> Result<()> {
        self.last = said.turn;
        self.sleep_guard.on_turn(said.turn);
        self.opened().await?;
        self.choose().await;
        if self.choosing.is_some() {
            self.waiting.push_front(said);
            return Ok(());
        }
        if let Some(why) = self.would_act_unasked() {
            (self.did)(said.turn, Did::Failed { why, retryable: false });
            return Ok(());
        }
        self.untold.go_before(&mut said, &self.did);
        let session = self.session.as_mut().context("an agent session was just opened")?;
        let is_v2 = session.wire.dialect().is_v2();
        if said.wakes {
            (self.did)(said.turn, Did::Woke(String::new()));
        }
        self.active_said = Some(said.clone());
        let asked = session
            .wire
            .say(&session.id, said.prompt(session.wire.dialect().images, &self.options, &self.start.instructions))?;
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
        let Doing::Prompted { turn, wait: wait @ PromptWait::Draining, .. } = &mut self.doing else {
            return Ok(());
        };
        if let Some(mut said) = self.follow.pop_front() {
            self.untold.go_before(&mut said, &self.did);
            let session = self.session.as_mut().context("a turn goes on in an open agent")?;
            let is_v2 = session.wire.dialect().is_v2();
            let asked = session.wire.say(
                &session.id,
                said.prompt(session.wire.dialect().images, &self.options, &self.start.instructions),
            )?;
            *wait = PromptWait::start(asked, is_v2);
            self.answering = said.of;
            return Ok(());
        }
        if self.steering.is_empty() {
            let turn = *turn;
            self.turn_over();
            let Doing::Prompted { speaking, .. } = &mut self.doing else { return Ok(()) };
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
            (self.did)(turn, Did::Finished(message));
            if let Some(plan) = plan {
                (self.did)(turn, ended_on(plan, &self.options, turn));
            }
            self.doing = Doing::Idle;
        }
        Ok(())
    }

    async fn heard(&mut self, heard: Heard) -> Result<()> {
        match heard {
            Heard::Told { method, params } if method == "session/update" => {
                let of = self.subagent_of(&params).map(str::to_owned);
                let update = &params["update"];
                let instead = self.session.as_mut().and_then(|open| open.retelling.hear(of.as_deref(), update));
                match instead {
                    Some(instead) => self.hear_all(instead).await,
                    None => self.updated(of.as_deref(), update).await,
                }
            }
            Heard::Told { method, params } if method == "$/cancel_request" => {
                let cancelled_id = params.get("requestId").or_else(|| params.get("id"));
                if let Some(cancelled_id) = cancelled_id {
                    self.pending.retain(|pending| &pending.asked != cancelled_id);
                    self.refresh_implicit_settle();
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
                    self.refresh_implicit_settle();
                }
                Ok(())
            }
            Heard::Asked { id, method, params, .. } if method == "session/request_permission" => {
                self.permission(id, &params).await
            }
            Heard::Asked { id, method, params, line } if method == "elicitation/create" => {
                self.elicited(id, &params, &line).await
            }
            Heard::Asked { id, method, .. } => wire(&mut self.session)?.refuse(id, &method),
            Heard::Answer { id, result } => self.answered(id, result).await,
            Heard::TooLong => {
                (self.did)(self.last, Did::Moment(format!("Left out what the agent said {}", wire::TOO_LONG)));
                Ok(())
            }
            Heard::Told { method, params } => {
                let of = self.subagent_of(&params).map(str::to_owned);
                let told = self.session.as_mut().map(|open| open.retelling.beside(&method, of.as_deref(), &params));
                self.hear_all(told.unwrap_or_default()).await
            }
        }
    }

    async fn hear_all(&mut self, told: Vec<Told>) -> Result<()> {
        for Told { of, update } in told {
            self.updated(of.as_deref(), &update).await?;
        }
        Ok(())
    }

    /// The session `params` are of, when that is a subagent's and not the agent's own.
    fn subagent_of<'a>(&self, params: &'a Value) -> Option<&'a str> {
        let id = params["sessionId"].as_str()?;
        self.session.as_ref().filter(|session| session.id != id).map(|_| id)
    }

    /// The session in which the agent asks about a call of the subagent `of`: before ACP v2 it asks
    /// about all of them in its own.
    pub(super) fn asks_in<'a>(&self, of: Option<&'a str>) -> Option<&'a str> {
        of.filter(|_| self.is_v2())
    }

    fn is_v2(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.wire.dialect().is_v2())
    }

    /// Hears `update` in the session of `subagent`, or in the agent's own.
    async fn updated(&mut self, subagent: Option<&str>, update: &Value) -> Result<()> {
        let own = self.session.as_ref().map(|session| session.id.as_str());
        for told in self.subagents.hear(own, subagent, update, now_ms()) {
            self.show_subagent(&told);
        }
        self.tool_calls.record(self.asks_in(subagent), update);
        if let Some(session) = self.session.as_mut() {
            session.tokens.hear(subagent.is_some(), update);
        }
        if let Some(subagent) = subagent {
            let listed = self.tasks.hear_subagent_session(subagent, update, now_ms());
            self.noticed(listed, false);
            return Ok(());
        }
        self.step_times.hear(update);
        let can_wake = matches!(self.doing, Doing::Idle);
        if let Some(shown) = self.ran.hear(update) {
            (self.did)(self.last, Did::Ran(shown));
        }
        let listed = self.tasks.hear(update, now_ms());
        self.noticed(listed, can_wake);
        let turned = self.tasks.turned(update);
        if turned == Noticed::Rested && matches!(self.doing, Doing::OnItsOwn { .. }) {
            state_update_result(update).map_err(|why| anyhow::Error::new(why).context("The agent could not go on"))?;
        }
        self.noticed(turned, can_wake);
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind == "state_update" {
            let state = update["state"].as_str().unwrap_or_default();
            if state == "idle" {
                match &self.doing {
                    Doing::Prompted { wait, .. }
                        if (self.is_stopping() && update["stopReason"] == "cancelled")
                            || wait.should_finish_on_idle(update) =>
                    {
                        return self.finish_prompt_result(state_update_result(update)).await;
                    }
                    Doing::Compacting { wait, .. } if wait.should_finish_on_idle(update) => {
                        return self.finish_compaction(state_update_result(update)).await;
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
        if let Some(usage) = UsageReport::updated(update, now_ms()) {
            (self.did)(self.last, Did::Used(usage));
        }
        if let Some(name) = shape::session_name(update) {
            (self.did)(self.last, Did::Named(name));
        }
        if let Some(point) = shape::point(update)
            // An ACP v2 agent also gives one after all it said, to fork from, and says which is which.
            && (!self.is_v2() || shape::before_said(update).is_some())
            && matches!(self.doing, Doing::Prompted { .. })
            && self.steering.is_empty()
            && let Some(of) = self.answering.take()
        {
            (self.did)(self.last, Did::Point { of, point });
        }
        let stopping_for_sleep = self.is_stopping() && self.sleep_guard.has_pending_followup();
        let skip_cancel_prose = stopping_for_sleep && matches!(kind, "agent_message_chunk" | "agent_message");
        let is_stopping = self.is_stopping();
        match &mut self.doing {
            Doing::Prompted { turn, wait, speaking } => {
                wait.mark_active();
                if !skip_cancel_prose {
                    let progress = speaking.heard(*turn, update, &self.did);
                    if !is_stopping {
                        self.sleep_guard.observe_turn_progress(progress.step_completed, progress.replied);
                    }
                }
            }
            Doing::OnItsOwn { turn, speaking, .. } => {
                if !skip_cancel_prose {
                    let progress = speaking.heard(*turn, update, &self.did);
                    if !is_stopping {
                        self.sleep_guard.observe_turn_progress(progress.step_completed, progress.replied);
                    }
                }
                self.refresh_implicit_settle();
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
            Doing::Idle => {
                if !self.is_v2() && !self.is_stopping() && self.last > 0 && is_autonomous_turn_activity(update) {
                    self.wake_on_its_own(String::new(), true);
                    if let Doing::OnItsOwn { turn, speaking, .. } = &mut self.doing {
                        speaking.heard(*turn, update, &self.did);
                    }
                    self.refresh_implicit_settle();
                } else {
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
        }
        self.maybe_interrupt_foreground_sleep(update).await?;
        Ok(())
    }

    /// Always interrupts long foreground `sleep` commands in the main turn (`subagent` is `None`),
    /// cancelling the blocking command and immediately continuing the turn with instructions to use
    /// `watch_background` / `watch_pull_request` instead.
    async fn maybe_interrupt_foreground_sleep(&mut self, update: &Value) -> Result<()> {
        let turn = match &self.doing {
            Doing::Prompted { turn, .. } | Doing::OnItsOwn { turn, .. } if !self.is_stopping() => *turn,
            _ => return Ok(()),
        };
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return Ok(());
        }
        if matches!(update["status"].as_str(), Some("completed" | "failed"))
            || update["_meta"]["terminal_exit"].is_object()
        {
            return Ok(());
        }
        let Some(tool_call_id) = update["toolCallId"].as_str().filter(|id| !id.is_empty()) else {
            return Ok(());
        };
        self.sleep_guard.on_turn(turn);
        if !self.sleep_guard.can_interrupt(tool_call_id) {
            return Ok(());
        }
        let call = self.tool_calls.get(None, tool_call_id).unwrap_or(update);
        let shell = self.session.as_ref().map_or(Shell::Posix, |s| s.wire.dialect().shell_of(call));
        let Some(detected) = sleep::detect_long_foreground_sleep(call, shell) else {
            return Ok(());
        };
        (self.did)(
            turn,
            Did::Moment(format!("Interrupted foreground sleep ({})", sleep::format_duration(detected.secs))),
        );
        let followup =
            Said { turn, of: None, text: sleep::interrupt_prompt(&detected), files: Vec::new(), wakes: false };
        self.sleep_guard.record_interrupt(turn, tool_call_id.to_owned(), followup);
        if let Some(session) = self.session.as_mut() {
            for pending in std::mem::take(&mut self.pending) {
                let called_off = pending.called_off();
                session.wire.send(json!({ "jsonrpc": "2.0", "id": pending.asked, "result": called_off }))?;
            }
            session.wire.notify("session/cancel", json!({ "sessionId": session.id }))?;
        } else {
            self.pending.clear();
        }
        match &self.doing {
            Doing::OnItsOwn { .. } | Doing::Prompted { wait: PromptWait::Draining, .. } => self.finish_stop(false),
            _ => self.stopping = Some(tokio::time::Instant::now() + CANCEL_GRACE),
        }
        Ok(())
    }

    /// Shows what a subagent that works in a session of its own does, on its card and among the tasks.
    fn show_subagent(&mut self, told: &Value) {
        self.step_times.hear(told);
        match &mut self.doing {
            Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking, .. } => {
                speaking.heard(*turn, told, &self.did);
            }
            Doing::Idle | Doing::Compacting { .. } => {
                for shown in self.running_subagents.hear_subagent(told) {
                    (self.did)(self.last, did_of(shown));
                }
            }
        }
        // Only then, since a task the person stopped begins a turn, and nothing is told of an earlier one.
        let listed = self.tasks.hear(told, now_ms());
        self.noticed(listed, false);
    }

    fn wake_on_its_own(&mut self, why: String, implicit: bool) {
        self.start.words.clear();
        let speaking = Speaking::with_subagents(
            self.start.words.clone(),
            self.tasks.waiting_label(),
            std::mem::take(&mut self.running_subagents),
        );
        self.doing = Doing::OnItsOwn { turn: self.last, speaking, implicit, implicit_settle_at: None };
        (self.did)(self.last, Did::Woke(why));
    }

    pub(super) fn refresh_implicit_settle(&mut self) {
        let has_pending = !self.pending.is_empty();
        let Doing::OnItsOwn { implicit: true, speaking, implicit_settle_at, .. } = &mut self.doing else {
            return;
        };
        if has_pending || speaking.has_in_flight_calls() {
            *implicit_settle_at = None;
        } else {
            let delay =
                if speaking.said_nothing() { IMPLICIT_TURN_SETTLE_QUIET } else { IMPLICIT_TURN_SETTLE_AFTER_PROSE };
            *implicit_settle_at = Some(tokio::time::Instant::now() + delay);
        }
    }

    fn finish_on_its_own(&mut self) {
        self.catch_up();
        self.report_tokens();
        let Doing::OnItsOwn { turn, mut speaking, .. } = std::mem::replace(&mut self.doing, Doing::Idle) else {
            return;
        };
        if !self.tasks.has_live_subagent() {
            speaking.finish_non_swarm_subagents(turn, &self.did);
        }
        if !self.tasks.has_live_non_subagent() {
            speaking.finish_non_subagent_steps(turn, &self.did);
        }
        let message = speaking.message();
        if let Some((prefix, exec_err)) = icebow_proto::session_error::split_executor_error(&message) {
            let _ = speaking.end();
            self.running_subagents = speaking.take_running_subagents();
            self.subagent_poll_at = None;
            let why = self.executor_runtime_error_message(&exec_err);
            if !prefix.is_empty() {
                (self.did)(turn, Did::Said(prefix.to_owned()));
            }
            (self.did)(turn, Did::Saying(String::new()));
            if exec_err.is_quota_exhausted() {
                (self.did)(turn, Did::Out { out: super::out::spent(&message), said: why });
            } else {
                (self.did)(turn, Did::Failed { why, retryable: exec_err.retryable });
            }
        } else if let Some((prefix, out, said)) = speaking.take_terminal_out() {
            let _ = speaking.end();
            self.running_subagents = speaking.take_running_subagents();
            self.subagent_poll_at = None;
            if !prefix.is_empty() {
                (self.did)(turn, Did::Said(prefix));
            }
            (self.did)(turn, Did::Saying(String::new()));
            (self.did)(turn, Did::Out { out, said });
        } else {
            let (message, plan) = speaking.end();
            self.running_subagents = speaking.take_running_subagents();
            self.subagent_poll_at = None;
            (self.did)(turn, Did::Finished(message));
            if let Some(plan) = plan {
                (self.did)(turn, ended_on(plan, &self.options, turn));
            }
        }
    }

    /// Drops an inferred implicit `OnItsOwn` turn immediately when an explicit `Ask::Turn`
    /// supersedes it (e.g. a new user prompt raced ahead of `Did::Woke`), carrying live subagents
    /// forward so the new turn begins without waiting for the quiet-settle timer.
    fn abandon_implicit_on_its_own(&mut self) {
        if !matches!(self.doing, Doing::OnItsOwn { implicit: true, .. }) {
            return;
        }
        if let Doing::OnItsOwn { mut speaking, .. } = std::mem::replace(&mut self.doing, Doing::Idle) {
            self.running_subagents = speaking.take_running_subagents();
            self.subagent_poll_at = None;
            self.start.words.clear();
        }
    }

    /// Follows what the agent does beside the turns it was asked for: the tasks it lists, and the
    /// turns it starts by itself, such as when one of them ends.
    fn noticed(&mut self, noticed: Noticed, can_wake: bool) {
        match noticed {
            Noticed::Listed => {
                (self.did)(self.last, Did::Tasks(self.tasks.listed()));
                if let Doing::Prompted { turn, speaking, .. } | Doing::OnItsOwn { turn, speaking, .. } = &mut self.doing
                {
                    speaking.tasks_changed(*turn, self.tasks.waiting_label(), &self.did);
                }
            }
            Noticed::Woke(why) if can_wake => {
                self.wake_on_its_own(why, false);
            }
            Noticed::Woke(_) => {
                if let Doing::OnItsOwn { implicit, implicit_settle_at, .. } = &mut self.doing {
                    *implicit = false;
                    *implicit_settle_at = None;
                }
            }
            // A message may have turned it into a turn someone asked for, which ends by its own answer.
            Noticed::Rested if matches!(self.doing, Doing::OnItsOwn { .. }) => {
                self.finish_on_its_own();
            }
            Noticed::Rested | Noticed::Nothing => {}
        }
    }

    /// The agent's options, as it now says they are: done planning, what was allowed while it
    /// planned is asked about again.
    fn offered(&mut self, options: Vec<AgentOption>) {
        self.options = options;
        self.allowed_while_planning &= shape::planning(&self.options).is_some();
    }

    async fn answered(&mut self, id: u64, result: Result<Value, Refused>) -> Result<()> {
        if let Some(choosing) = self.choosing.take_if(|choosing| choosing.asked == id) {
            self.chose(choosing, result).await;
            return Ok(());
        }
        if let Some(said) = self.steering.remove(&id) {
            if result.as_ref().is_ok_and(|said| said["outcome"] == "injected") {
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
        if let Some(usage) = UsageReport::answered(&ended, now_ms()) {
            (self.did)(*turn, Did::Used(usage));
        }
        *wait = PromptWait::Draining;
        if self.follow.is_empty()
            && self.steering.is_empty()
            && let Some(model_error) = detect_executor_model_error(&speaking.message())
            && (model_error == ExecutorModelError::UnknownModelKey || !speaking.had_steps())
        {
            let turn = *turn;
            let had_steps = speaking.had_steps();
            let detail = speaking.take_message();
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
                                self.start.before = Some(Before { text: said.text, files: said.files, waits: false });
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
            && let Some((prefix, exec_err)) = icebow_proto::session_error::split_executor_error(&speaking.message())
        {
            let turn = *turn;
            let prefix = prefix.to_owned();
            let _ = speaking.take_message();
            self.running_subagents = speaking.take_running_subagents();
            self.subagent_poll_at = None;
            let message = self.executor_runtime_error_message(&exec_err);
            self.read_only_denied = None;
            self.active_said = None;
            self.start.words.clear();
            self.doing = Doing::Idle;
            if !prefix.is_empty() {
                (self.did)(turn, Did::Said(prefix));
            }
            (self.did)(turn, Did::Saying(String::new()));
            if exec_err.is_quota_exhausted() {
                let out = super::out::spent(exec_err.detail.as_deref().unwrap_or_default());
                (self.did)(turn, Did::Out { out, said: message });
            } else {
                (self.did)(turn, Did::Failed { why: message, retryable: exec_err.retryable });
            }
            return Ok(());
        }
        if self.follow.is_empty()
            && self.steering.is_empty()
            && let Some((prefix, out, said)) = speaking.take_terminal_out()
        {
            let turn = *turn;
            if !self.tasks.has_live_subagent() {
                speaking.finish_non_swarm_subagents(turn, &self.did);
            }
            if !self.tasks.has_live_non_subagent() {
                speaking.finish_non_subagent_steps(turn, &self.did);
            }
            let _ = speaking.end();
            self.running_subagents = speaking.take_running_subagents();
            self.subagent_poll_at = None;
            self.read_only_denied = None;
            self.active_said = None;
            self.start.words.clear();
            self.doing = Doing::Idle;
            if !prefix.is_empty() {
                (self.did)(turn, Did::Said(prefix));
            }
            (self.did)(turn, Did::Saying(String::new()));
            (self.did)(turn, Did::Out { out, said });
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
                self.sleep_guard.cancel_followup();
                self.abandon_implicit_on_its_own();
                self.acts_unasked = None;
                self.desired_model = chosen.iter().find(|(id, _)| shape::is_model_option(&self.options, id)).cloned();
                self.last_chosen = chosen.clone();
                self.chosen = chosen.into();
                self.deferred_chosen.clear();
                if !self.start.read_only && !self.chosen.iter().any(|(id, _)| shape::is_mode_option(&self.options, id))
                {
                    self.restore_workspace_mode();
                }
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
            Ask::Rewind { turn, operation, cursor, told } => {
                self.last = turn;
                let outcome = self.rewind(&cursor).await;
                if let (Ok(()), Some(told)) = (&outcome, told) {
                    self.untold.knows(told);
                }
                (self.did)(turn, Did::Rewound { operation, outcome });
                Ok(())
            }
            Ask::Compact { turn, compaction_id, instructions, mode, chosen } => {
                self.acts_unasked = None;
                self.last_chosen = chosen.clone();
                self.chosen = chosen.into();
                self.deferred_chosen.clear();
                if self.choosing.is_some() {
                    self.pending_compact = Some((turn, compaction_id, instructions, mode));
                    Ok(())
                } else {
                    self.compact(turn, compaction_id, instructions, mode).await
                }
            }
            Ask::Steer { turn, text, files } => {
                if self.is_stopping() && self.sleep_guard.absorb_steer(turn, &text, &files) {
                    return Ok(());
                }
                let mut said = Said { turn, of: None, text, files, wakes: true };
                let steering = self.session.as_ref().map(|session| session.wire.dialect().steering);
                let stopping = self.is_stopping();
                match (&mut self.doing, steering) {
                    (Doing::Prompted { .. } | Doing::OnItsOwn { .. }, Some(Steering::Request))
                        if !stopping && self.pending.is_empty() =>
                    {
                        self.sleep_guard.note_steer(turn, &said.text, &said.files);
                        self.untold.go_before(&mut said, &self.did);
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        let steering = json!({ "idleBehavior": "promptRequired" });
                        let params = json!({
                            "sessionId": session.id,
                            "prompt": said.prompt(session.wire.dialect().images, &self.options, &self.start.instructions),
                            "_meta": { "steering": steering }
                        });
                        let id = session.wire.request(STEER, params)?;
                        self.steering.insert(id, said);
                        Ok(())
                    }
                    (Doing::Prompted { turn: active_turn, wait, speaking }, Some(Steering::Prompt))
                        if wait.is_active() && !stopping && self.pending.is_empty() =>
                    {
                        self.sleep_guard.note_steer(turn, &said.text, &said.files);
                        speaking.interrupted(*active_turn, &self.did);
                        self.untold.go_before(&mut said, &self.did);
                        let session = self.session.as_mut().context("a turn runs in an open agent")?;
                        let is_v2 = session.wire.dialect().is_v2();
                        let asked = session.wire.say(
                            &session.id,
                            said.prompt(session.wire.dialect().images, &self.options, &self.start.instructions),
                        )?;
                        *wait = PromptWait::steer(asked, is_v2);
                        Ok(())
                    }
                    (Doing::OnItsOwn { .. }, Some(Steering::Prompt)) if !stopping && self.pending.is_empty() => {
                        self.sleep_guard.note_steer(turn, &said.text, &said.files);
                        self.steer_on_its_own(said).await
                    }
                    (Doing::Idle, _) if !stopping && self.waiting.front().is_some_and(|front| front.turn == turn) => {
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
                        self.sleep_guard.note_steer(turn, &said.text, &said.files);
                        self.follow.push_back(said);
                        Ok(())
                    }
                    (Doing::Prompted { wait: PromptWait::Draining, .. }, _) if !stopping => {
                        self.sleep_guard.note_steer(turn, &said.text, &said.files);
                        self.follow.push_back(said);
                        self.go_on().await
                    }
                    _ => self.queue(said).await,
                }
            }
            Ask::Stop => self.stop().await,
            Ask::Folders { folders, projects } => {
                let cwd_changed = self
                    .session
                    .as_ref()
                    .is_some_and(|session| folders.first().is_some_and(|first| *first != session.cwd));
                self.start.folders = folders;
                self.untold.projects_now(projects);
                if cwd_changed || self.session.as_ref().is_some_and(|session| session.can_reconnect_for_folders) {
                    self.needs_folder_reconnect = true;
                    if self.can_reconnect_for_folders_now() {
                        self.reconnect_for_folders().await;
                    }
                }
                Ok(())
            }
            Ask::SetReadOnly(read_only) => {
                if self.start.read_only != read_only {
                    self.start.read_only = read_only;
                    self.untold.access_changed(read_only);
                    self.acts_unasked = None;
                    if !read_only {
                        self.read_only_denied = None;
                        self.read_only_continuations = 0;
                        self.restore_workspace_mode();
                    }
                    self.choose().await;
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
                if choice == shape::ALLOW_WHILE_PLANNING && !self.allowed_while_planning {
                    self.allowed_while_planning = true;
                    (self.did)(self.last, Did::AllowedWhilePlanning);
                }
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
                if choice == always::PLUGIN_ALWAYS
                    && let Some((plugin, tool)) = pending.and_then(|pending| pending.plugin_always.clone())
                {
                    (self.did)(self.last, Did::AllowPluginTool { plugin, tool });
                }
                self.reply(&request, |pending| Some(pending.chose(&choice))).await
            }
            Ask::Reply { request, answers } => {
                self.reply(&request, |pending| pending.form.as_ref().and_then(|form| form.filled(&answers))).await
            }
            Ask::StopTask(task) => self.stop_task(&task).await,
            Ask::Review(command, to) => {
                to.say(self.review_command(&command).await);
                Ok(())
            }
            Ask::Allow(grant) => {
                let allowed = self.allowed.grant(grant);
                (self.did)(self.last, Did::Allowed(allowed));
                Ok(())
            }
        }
    }

    async fn stop_task(&mut self, task: &str) -> Result<()> {
        let Some(session) = self.session.as_mut() else { return Ok(()) };
        if let Some(subagent) = self.subagents.session_of(task) {
            return session.wire.notify("session/cancel", json!({ "sessionId": subagent }));
        }
        let (method, params) = self.tasks.stop(&session.id, task);
        session.wire.request(method, params).map(drop)
    }

    async fn steer_on_its_own(&mut self, mut said: Said) -> Result<()> {
        let Doing::OnItsOwn { turn, mut speaking, .. } = std::mem::replace(&mut self.doing, Doing::Idle) else {
            return self.queue(said).await;
        };
        speaking.interrupted(turn, &self.did);
        self.untold.go_before(&mut said, &self.did);
        let session = self.session.as_mut().context("a turn runs in an open agent")?;
        let is_v2 = session.wire.dialect().is_v2();
        let asked = session
            .wire
            .say(&session.id, said.prompt(session.wire.dialect().images, &self.options, &self.start.instructions))?;
        self.doing = Doing::Prompted { turn, wait: PromptWait::steer(asked, is_v2), speaking };
        Ok(())
    }

    async fn queue(&mut self, said: Said) -> Result<()> {
        self.waiting.push_back(said);
        Ok(())
    }

    async fn stop(&mut self) -> Result<()> {
        self.sleep_guard.cancel_followup();
        for said in std::mem::take(&mut self.waiting) {
            (self.did)(said.turn, Did::Stopped);
        }
        if let Some((turn, compaction_id, _, mode)) = self.pending_compact.take() {
            (self.did)(turn, compact::called_off(compaction_id, compact::trigger_of(mode)));
            (self.did)(turn, Did::Stopped);
        }
        let working = self.working();
        for task in self.tasks.stoppable() {
            self.stop_task(&task).await?;
        }
        let Some(session) = self.session.as_mut() else { return Ok(()) };
        for pending in std::mem::take(&mut self.pending) {
            let called_off = pending.called_off();
            session.wire.send(json!({ "jsonrpc": "2.0", "id": pending.asked, "result": called_off }))?;
        }
        if !working {
            for shown in self.running_subagents.finish_all() {
                (self.did)(self.last, did_of(shown));
            }
            return Ok(());
        }
        session.wire.notify("session/cancel", json!({ "sessionId": session.id }))?;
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
    let untold = Untold::new(start.projects.clone());
    let step_times = Arc::new(StepTimes::default());
    let mut runner = Runner {
        command,
        start,
        did: {
            let step_times = Arc::clone(&step_times);
            move |turn, mut now: Did| {
                step_times.mark(&mut now);
                did(turn, now);
            }
        },
        step_times,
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
        subagents: Subagents::default(),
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
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold,
        sleep_guard: SleepGuard::default(),
    };
    if let Err(why) = runner.go(&mut asks).await {
        if matches!(runner.doing, Doing::Prompted { .. } | Doing::OnItsOwn { .. })
            && let Some(words) = runner.start.words.take()
        {
            (runner.did)(runner.last, Did::Said(words));
        }
        let is_antigravity =
            runner.session.as_ref().is_some_and(|session| session.wire.dialect().confirm_model_on_open);
        let did = match unable(&why) {
            Some((out, said)) => Did::Out { out, said },
            None => {
                let raw_why = format!("{why:#}");
                let clean_why = icebow_proto::session_error::parse_stopped_error(&raw_why)
                    .filter(|err| err.host.is_some())
                    .map(|err| err.summary_for(is_antigravity.then_some("agy")))
                    .unwrap_or(raw_why);
                Did::Failed { why: clean_why, retryable: wire::worth_retrying(&why) }
            }
        };
        (runner.did)(runner.last, did);
    }
}
