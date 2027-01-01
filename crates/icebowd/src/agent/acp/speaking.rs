//! Per-turn streaming speech state, throttling, heartbeat tracking, and `shape::Shown` to `Did`
//! translation for an ACP session.

use std::time::Duration;

use serde_json::Value;

use super::transcript::{TranscriptEvent, progress};
use crate::agent::{Did, Out, Words, out, shape};

pub(super) const SAYING: Duration = Duration::from_millis(100);
const WROTE: Duration = Duration::from_secs(2);
const THOUGHT: Duration = Duration::from_secs(5);
pub(super) const HEARTBEAT: Duration = Duration::from_secs(15);

pub(super) fn did_of(shown: shape::Shown) -> Did {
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

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct HeardProgress {
    pub(super) step_completed: bool,
    pub(super) replied: bool,
}

#[derive(Default)]
pub(super) struct Speaking {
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
    /// Reset timestamp (unix ms, or 0 if unknown) from the latest rejected rate-limit `usage_update`
    /// in this turn; cleared if the model continues with further work.
    rejected_rate_limit_ms: Option<u64>,
    /// Terminal quota-exhausted error notice observed in this turn; cleared if real model work
    /// continues afterward.
    trailing_out: Option<(Out, String)>,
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
pub(super) fn is_substantive_progress(update: &Value) -> bool {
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

impl Speaking {
    /// A turn about to be spoken, already knowing which background tasks it waits on.
    pub(super) fn new(words: Words, tasks_waiting: Option<String>) -> Self {
        Self::with_subagents(words, tasks_waiting, shape::RunningSubagents::default())
    }

    /// A turn about to be spoken, carrying any async subagents still running from earlier turns.
    pub(super) fn with_subagents(
        words: Words,
        tasks_waiting: Option<String>,
        carried: shape::RunningSubagents,
    ) -> Self {
        let mut seen = shape::Turn::with_words_and_subagents(words, carried);
        drop(seen.set_tasks_waiting(tasks_waiting));
        Self { seen, ..Self::default() }
    }

    pub(super) fn has_running_non_swarm_subagent(&self) -> bool {
        self.seen.has_running_non_swarm_subagent()
    }

    pub(super) fn has_in_flight_calls(&self) -> bool {
        self.seen.has_in_flight_calls()
    }

    pub(super) fn take_running_subagents(&mut self) -> shape::RunningSubagents {
        self.seen.take_running_subagents()
    }

    pub(super) fn finish_running_subagents(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        for shown in self.seen.finish_running_subagents() {
            did(turn, did_of(shown));
        }
    }

    pub(super) fn finish_non_swarm_subagents(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        for shown in self.seen.finish_non_swarm_subagents() {
            did(turn, did_of(shown));
        }
    }

    pub(super) fn finish_non_subagent_steps(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        for shown in self.seen.finish_non_subagent_steps() {
            did(turn, did_of(shown));
        }
    }

    pub(super) fn apply_transcript_event(&mut self, turn: u64, event: TranscriptEvent, did: &impl Fn(u64, Did)) {
        match event {
            TranscriptEvent::Spawned { agent_id, role } => {
                if let Some(shown) = self.seen.bind_subagent_id(&agent_id, role.as_deref()) {
                    did(turn, did_of(shown));
                }
            }
            TranscriptEvent::Doing { agent_id, doing } => {
                for shown in self.seen.shown(&progress(&agent_id, &doing)) {
                    did(turn, did_of(shown));
                }
            }
            TranscriptEvent::Completed { agent_id, role, result } => {
                for shown in
                    self.seen.complete_subagent(&agent_id, role.as_deref(), icebow_proto::StepStatus::Done, result)
                {
                    did(turn, did_of(shown));
                }
            }
        }
    }

    /// When throttled streamed words are due to be flushed.
    pub(super) fn saying_at(&self) -> Option<tokio::time::Instant> {
        self.flush_saying
    }

    /// When the agent has been quiet long enough for what it wrote to be shown as it stands.
    pub(super) fn quiet_at(&self) -> Option<tokio::time::Instant> {
        self.quiet
    }

    /// Whether the turn has come to no words and no plan.
    pub(super) fn said_nothing(&self) -> bool {
        self.seen.message().trim().is_empty() && self.proposed.is_none()
    }

    /// Shows what the agent has said so far, before the person's next words break into the turn.
    pub(super) fn interrupted(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.flush_saying = None;
        if let Some(before) = self.seen.said() {
            self.passed = None;
            did(turn, did_of(before));
        }
    }

    /// What an update shows while the agent compacts its conversation, which speaks no words.
    pub(super) fn compacting(&mut self, update: &Value) -> Vec<shape::Shown> {
        self.seen.shown(update)
    }

    /// The name of Icebow's own tool if `call` is one written in a form Icebow does not know.
    pub(super) fn ours(&mut self, call: &str, busy: &str) -> Option<String> {
        self.seen.ours(call, busy)
    }

    /// The turn's last message and the plan it ended on, taken out of it.
    pub(super) fn end(&mut self) -> (String, Option<String>) {
        self.flush_saying = None;
        self.quiet = None;
        (self.seen.take_message(), self.proposed.take())
    }

    pub(super) fn heard(&mut self, turn: u64, update: &Value, did: &impl Fn(u64, Did)) -> HeardProgress {
        let now = tokio::time::Instant::now();
        let mut emitted_activity = false;
        let mut progress = HeardProgress::default();
        let mut emitted_subagent_step = false;
        for shown in self.seen.shown(update) {
            match shown {
                shape::Shown::Proposal(plan) => {
                    self.had_steps = true;
                    self.proposed = Some(plan);
                    progress.replied = true;
                    emitted_activity = true;
                }
                shown => {
                    if matches!(shown, shape::Shown::Said(_) | shape::Shown::Step { update: false, .. }) {
                        self.flush_saying = None;
                        self.passed = None;
                    }
                    if let shape::Shown::Said(ref text) = shown
                        && !text.trim().is_empty()
                    {
                        progress.replied = true;
                    }
                    if let shape::Shown::Step { detail: Some(ref detail), .. } = shown {
                        if detail.kind == Some(icebow_proto::StepKind::Subagent) {
                            emitted_subagent_step = true;
                        } else if matches!(
                            detail.status,
                            icebow_proto::StepStatus::Done | icebow_proto::StepStatus::Failed
                        ) {
                            progress.step_completed = true;
                        }
                    }
                    if matches!(shown, shape::Shown::Step { .. } | shape::Shown::Picture(_)) {
                        self.had_steps = true;
                    }
                    did(turn, did_of(shown));
                    emitted_activity = true;
                }
            }
        }
        self.observe_out_signals(update);
        let kind = update["sessionUpdate"].as_str();
        if !emitted_subagent_step
            && kind == Some("tool_call_update")
            && (matches!(update["status"].as_str(), Some("completed" | "failed"))
                || update["_meta"]["terminal_exit"].is_object())
        {
            progress.step_completed = true;
        }
        let writing = matches!(kind, Some("agent_message_chunk" | "agent_message"));
        let quiet = match kind {
            Some("agent_message_chunk" | "agent_message") => Some(WROTE),
            Some("agent_thought_chunk" | "agent_thought") => Some(THOUGHT),
            _ => None,
        };
        if let Some(quiet) = quiet {
            self.quiet = Some(now + quiet);
        }
        if writing && self.seen.is_saying() {
            let due = self.passed.is_none_or(|passed| now.saturating_duration_since(passed) >= SAYING);
            if due {
                if let Some(words) = self.seen.saying() {
                    did(turn, Did::Saying(words));
                }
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
        progress
    }

    /// Emits any streamed words held back by the [`SAYING`] throttle so trailing chunks never
    /// stay hidden while the agent pauses or waits on background work.
    pub(super) fn flush_saying(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.flush_saying = None;
        if let Some(words) = self.seen.saying() {
            did(turn, Did::Saying(words));
            self.passed = Some(tokio::time::Instant::now());
        }
    }

    pub(super) fn quieted(&mut self, turn: u64, did: &impl Fn(u64, Did)) {
        self.quiet = None;
        if self.flush_saying.is_some() {
            self.flush_saying(turn, did);
        }
        if let Some(shown) = self.seen.quiet() {
            did(turn, did_of(shown));
        }
    }

    pub(super) fn tasks_changed(&mut self, turn: u64, waiting: Option<String>, did: &impl Fn(u64, Did)) {
        if let Some(shown) = self.seen.set_tasks_waiting(waiting) {
            did(turn, did_of(shown));
        }
    }

    pub(super) fn message(&self) -> String {
        self.seen.message()
    }

    pub(super) fn take_message(&mut self) -> String {
        self.seen.take_message()
    }

    pub(super) fn had_steps(&self) -> bool {
        self.had_steps
    }

    fn observe_out_signals(&mut self, update: &Value) {
        let kind = update["sessionUpdate"].as_str();
        match kind {
            Some("usage_update") => {
                if let Some(rl) = update["_meta"]["_claude/rateLimit"].as_object() {
                    match rl.get("status").and_then(Value::as_str) {
                        Some("rejected") => {
                            let reset = rl.get("resetsAt").and_then(out::reset_ms).unwrap_or(0);
                            self.rejected_rate_limit_ms = Some(reset);
                            if let Some((Out::Spent { until_ms }, _)) = &mut self.trailing_out
                                && *until_ms == 0
                                && reset > 0
                            {
                                *until_ms = reset;
                            }
                        }
                        Some("allowed" | "allowed_warning") => {
                            self.rejected_rate_limit_ms = None;
                        }
                        _ => {}
                    }
                }
            }
            Some("notice") => {
                if let Some(found) = out::of_notice(update, self.rejected_rate_limit_ms) {
                    self.trailing_out = Some(found);
                }
            }
            Some("tool_call" | "plan" | "plan_update") => {
                self.trailing_out = None;
                self.rejected_rate_limit_ms = None;
            }
            Some("agent_thought_chunk" | "agent_thought") if has_non_empty_content(update) => {
                self.trailing_out = None;
                self.rejected_rate_limit_ms = None;
            }
            Some("agent_message_chunk" | "agent_message")
                if has_non_empty_content(update) && !out::may_be_synthetic_message_prefix(&self.seen.message()) =>
            {
                self.trailing_out = None;
                self.rejected_rate_limit_ms = None;
            }
            _ => {}
        }
    }

    /// If this turn ended on an unrecovered quota-exhaustion signal (an error notice, a rejected
    /// rate-limit event followed by an empty reply, or a synthetic quota banner), consumes and
    /// returns `(leading_prose, out, said)`.
    pub(super) fn take_terminal_out(&mut self) -> Option<(String, Out, String)> {
        if self.proposed.is_some() {
            return None;
        }
        if let Some((out, said)) = self.trailing_out.take() {
            self.rejected_rate_limit_ms = None;
            let prefix = self.seen.take_message().trim().to_owned();
            return Some((prefix, out, said));
        }
        if self.said_nothing() {
            let until_ms = self.rejected_rate_limit_ms.take()?;
            return Some((String::new(), Out::Spent { until_ms }, "Usage limit reached".to_owned()));
        }
        let message = self.seen.message();
        let (out, said) = out::of_synthetic_message(&message, self.rejected_rate_limit_ms.take())?;
        let _ = self.seen.take_message();
        Some((String::new(), out, said))
    }

    #[cfg(test)]
    pub(super) fn set_last_heartbeat(&mut self, at: tokio::time::Instant) {
        self.last_heartbeat = Some(at);
    }
}

fn has_non_empty_content(update: &Value) -> bool {
    let content = &update["content"];
    if let Some(text) = content["text"].as_str() {
        return !text.trim().is_empty();
    }
    if let Some(items) = content.as_array() {
        return items.iter().any(|item| item["text"].as_str().is_some_and(|t| !t.trim().is_empty()));
    }
    content.as_str().is_some_and(|t| !t.trim().is_empty())
}
