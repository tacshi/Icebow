//! Shaping raw ACP session notifications into Icebow's user-facing timeline items: steps, busy
//! labels, to-dos, pictures, proposals, compaction updates, permission requests, and session metadata.

mod calls;
mod directives;
mod glimpse;
mod requests;
mod session;
pub(in crate::agent) mod subagent;
#[cfg(test)]
mod tests;
mod usage;

use std::collections::{HashMap, HashSet};

use icebow_proto::{CompactionStatus, CompactionTrigger, StepDetail, StepKind, StepStatus, Todo, TodoState};
use serde_json::{Value, json};

pub(crate) use self::calls::cap_step_output;
use self::calls::{Call, EmittedStep};
pub(super) use self::calls::{StepTimes, call_paths, call_title, is_mcp_call, mcp_tool_identity};
pub(crate) use self::directives::{Piece as DirectivePiece, split_complete as split_directives};
#[cfg(test)]
use self::requests::KEEP_PLANNING;
pub(super) use self::usage::CallTokens;
pub(super) use self::{
    glimpse::Glimpse,
    requests::{
        allow_once, approval, asking_mode, auto_edits_mode, planning, reject_once, request, unrestricted_mode,
        while_planning, workspace_mode,
    },
    session::{
        Replay, before_said, commands, current_mode_update, extract_compaction_summary, is_mode_option,
        is_model_option, legacy_option_kinds, options, point, predicted, session_name,
    },
};
pub(crate) use self::{requests::ALLOW_WHILE_PLANNING, usage::UsageReport};

const STEP: usize = 140;
const SENTENCE: usize = 240;
const MAX_THOUGHT_LINE: usize = 512;
const COMPACTING: &str = "Compacting context\u{2026}";
const WRITING: &str = "Writing\u{2026}";
const THINKING: &str = "Thinking\u{2026}";
const WORKING: &str = "Working\u{2026}";
const MOST_PICTURE: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Shown {
    Step {
        text: String,
        detail: Option<StepDetail>,
        update: bool,
    },
    Moment(String),
    Said(String),
    Picture(super::Picture),
    Todos(Vec<Todo>),
    /// A plan the agent wrote for the person to review.
    Proposal(String),
    Compaction(super::CompactionEvent),
    Busy(Option<String>),
}

/// Async subagent and swarm calls still running across turn boundaries so later polls, kills, or
/// `async_task_*` notifications update the original timeline step in place. Those that end between
/// turns are kept until the next, since what they came to may be told after that.
#[derive(Default)]
pub(super) struct RunningSubagents {
    calls: HashMap<String, Call>,
}

impl RunningSubagents {
    /// Whether none of them still runs.
    pub(super) fn is_empty(&self) -> bool {
        !self.calls.values().any(Call::is_running_carried)
    }

    pub(super) fn has_running_non_swarm(&self) -> bool {
        self.calls.values().any(Call::is_running_non_swarm_subagent)
    }

    pub(super) fn clear(&mut self) {
        self.calls.clear();
    }

    pub(super) fn update(&mut self, update: &Value) -> Vec<Shown> {
        if self.calls.is_empty() {
            return Vec::new();
        }
        apply_async_task_update_in_calls(&mut self.calls, update)
            .into_iter()
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect()
    }

    /// Hears of a subagent between turns, such as one that another subagent starts. Its card is shown as
    /// an update even at first: a session at rest takes no new steps, but goes on updating those it has.
    pub(super) fn hear_subagent(&mut self, update: &Value) -> Vec<Shown> {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let Some(id) = update["toolCallId"].as_str() else { return self.update(update) };
        if kind == "tool_call" {
            let order = self.calls.len();
            self.calls.entry(id.to_owned()).or_insert_with(|| Call::new(id.to_owned(), order));
        }
        let step = self.calls.get_mut(id).and_then(|call| call.hear(kind, update, false));
        step.map(|step| Shown::Step { text: step.text, detail: step.detail, update: true }).into_iter().collect()
    }

    pub(super) fn bind_subagent_id(&mut self, agent_id: &str, role: Option<&str>) -> Option<Shown> {
        bind_subagent_id_in_calls(&mut self.calls, agent_id, role, role.is_none()).map(|step| Shown::Step {
            text: step.text,
            detail: step.detail,
            update: step.update,
        })
    }

    pub(super) fn complete_subagent(
        &mut self,
        agent_id: &str,
        role: Option<&str>,
        status: StepStatus,
        result: Option<String>,
    ) -> Vec<Shown> {
        complete_subagent_in_calls(&mut self.calls, agent_id, role, status, result)
            .into_iter()
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect()
    }

    pub(super) fn finish_all(&mut self) -> Vec<Shown> {
        let updates: Vec<Shown> = self
            .calls
            .values_mut()
            .filter_map(Call::finish_running_step)
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect();
        self.calls.clear();
        updates
    }
}

struct AsyncSubagentUpdate<'a> {
    id: Option<&'a str>,
    name: Option<&'a str>,
    status: StepStatus,
    activity: Option<String>,
    result: Option<String>,
}

fn is_subagent_task_type(kind: &str) -> bool {
    matches!(kind, "agent" | "subagent" | "local_agent")
}

fn bind_subagent_id_in_calls(
    calls: &mut HashMap<String, Call>,
    agent_id: &str,
    role: Option<&str>,
    allow_sole_fallback: bool,
) -> Option<EmittedStep> {
    let agent_id = agent_id.trim();
    if agent_id.is_empty() {
        return None;
    }
    if calls.values().any(|call| call.subagent_agent_id() == Some(agent_id)) {
        return None;
    }
    let role = role.map(str::trim).filter(|r| !r.is_empty());
    let target_key = if let Some(role) = role {
        calls
            .iter()
            .filter(|(_, call)| {
                call.is_running_subagent()
                    && call.subagent_agent_id().is_none()
                    && call.subagent_role().is_some_and(|r| r.eq_ignore_ascii_case(role))
            })
            .min_by_key(|(_, call)| call.order())
            .map(|(k, _)| k.clone())
    } else {
        None
    };
    let target_key = target_key.or_else(|| {
        if !allow_sole_fallback {
            return None;
        }
        let mut unbound =
            calls.iter().filter(|(_, call)| call.is_running_non_swarm_subagent() && call.subagent_agent_id().is_none());
        let first = unbound.next()?;
        unbound.next().is_none().then(|| first.0.clone())
    });
    target_key.and_then(|key| calls.get_mut(&key)?.bind_subagent_id(agent_id))
}

fn complete_subagent_in_calls(
    calls: &mut HashMap<String, Call>,
    agent_id: &str,
    role: Option<&str>,
    status: StepStatus,
    result: Option<String>,
) -> Vec<EmittedStep> {
    let agent_id = agent_id.trim();
    let mut updates = Vec::new();
    let mut matched = false;
    if !agent_id.is_empty() {
        for call in calls.values_mut() {
            if call.subagent_agent_id() == Some(agent_id) {
                matched = true;
                if let Some(step) = call.update_subagent_live(Some(agent_id), role, status, None, result.clone()) {
                    updates.push(step);
                }
            }
        }
    }
    if !matched
        && let Some(role) = role.map(str::trim).filter(|r| !r.is_empty())
        && let Some(key) = calls
            .iter()
            .filter(|(_, call)| {
                call.is_running_async_subagent()
                    && call.subagent_agent_id().is_none()
                    && call.subagent_role().is_some_and(|r| r.eq_ignore_ascii_case(role))
            })
            .min_by_key(|(_, call)| call.order())
            .map(|(k, _)| k.clone())
        && let Some(call) = calls.get_mut(&key)
        && let Some(step) =
            call.update_subagent_live((!agent_id.is_empty()).then_some(agent_id), Some(role), status, None, result)
    {
        updates.push(step);
    }
    updates
}

fn bind_command_task_id_in_calls(calls: &mut HashMap<String, Call>, task_id: &str, name: Option<&str>) {
    if let Some(key) = calls
        .iter()
        .filter(|(_, call)| call.matches_async_command_task(Some(task_id), name))
        .min_by_key(|(_, call)| call.order())
        .map(|(k, _)| k.clone())
        && let Some(call) = calls.get_mut(&key)
    {
        call.bind_async_task_id(task_id);
        return;
    }
    let unbound: Vec<String> =
        calls.iter().filter(|(_, call)| call.is_unbound_running_command()).map(|(k, _)| k.clone()).collect();
    if unbound.len() == 1
        && let Some(call) = calls.get_mut(&unbound[0])
    {
        call.bind_async_task_id(task_id);
    }
}

fn apply_async_task_update_in_calls(calls: &mut HashMap<String, Call>, update: &Value) -> Vec<EmittedStep> {
    let kind = update["sessionUpdate"].as_str().unwrap_or_default();
    if kind == "async_task_spawned" {
        if update["taskType"] == "turn" {
            return Vec::new();
        }
        let Some(id) = update["asyncTaskId"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let name =
            update["name"].as_str().or_else(|| update["description"].as_str()).map(str::trim).filter(|s| !s.is_empty());
        let is_subagent = update["taskType"].as_str().is_some_and(is_subagent_task_type);
        if !is_subagent {
            bind_command_task_id_in_calls(calls, id, name);
        }
        return bind_subagent_id_in_calls(calls, id, name, is_subagent).into_iter().collect();
    }
    let Some(parsed) = parse_async_task_subagent_update(update) else {
        return Vec::new();
    };
    // What a subagent was doing may be told after it has ended, which does not set it to work again.
    let told_late =
        |call: &Call| kind == "async_task_progress" && call.is_subagent_spawn() && !call.is_running_subagent();
    let mut updates: Vec<EmittedStep> = calls
        .values_mut()
        .filter(|call| !told_late(call))
        .filter_map(|call| {
            call.update_subagent_live(
                parsed.id,
                parsed.name,
                parsed.status,
                parsed.activity.clone(),
                parsed.result.clone(),
            )
            .or_else(|| {
                call.update_command_from_async_task(parsed.id, parsed.name, parsed.status, parsed.result.clone())
            })
        })
        .collect();
    let of_subagent = update["taskType"].as_str().is_some_and(is_subagent_task_type);
    if updates.is_empty() && parsed.status != StepStatus::Running && !of_subagent {
        let unbound: Vec<String> =
            calls.iter().filter(|(_, call)| call.is_unbound_running_command()).map(|(k, _)| k.clone()).collect();
        if unbound.len() == 1
            && let Some(call) = calls.get_mut(&unbound[0])
            && let Some(step) = call.finish_command_with(parsed.status, parsed.result)
        {
            updates.push(step);
        }
    }
    updates
}

fn parse_async_task_subagent_update(update: &Value) -> Option<AsyncSubagentUpdate<'_>> {
    let kind = update["sessionUpdate"].as_str()?;
    if !matches!(kind, "async_task_progress" | "async_task_state_update") {
        return None;
    }
    let id = update["asyncTaskId"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let name = update["name"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let summary = update["summary"]
        .as_str()
        .or_else(|| update["description"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let status = if kind == "async_task_state_update" {
        match update["state"].as_str().unwrap_or_default() {
            "running" | "paused" | "in_progress" => StepStatus::Running,
            "failed" | "error" => StepStatus::Failed,
            _ => StepStatus::Done,
        }
    } else {
        StepStatus::Running
    };
    let (activity, result) = if status == StepStatus::Running { (summary, None) } else { (None, summary) };
    Some(AsyncSubagentUpdate { id, name, status, activity, result })
}

#[derive(Default)]
pub(super) struct Turn {
    calls: HashMap<String, Call>,
    /// Tool call IDs belonging to todo-list tools (`update_steps`, `todowrite`) whose follow-up
    /// updates may omit `name`/`title` and should stay folded into `Shown::Todos` rather than steps.
    todo_calls: HashSet<String>,
    doing: String,
    listed: Vec<Todo>,
    /// Active ACP `planId` backing `listed` when populated via `plan_update` (`type: "items"`).
    items_plan_id: Option<String>,
    /// Latest markdown plan snapshot per `planId` from `plan_update` (`type: "markdown"`).
    markdown_plans: HashMap<String, String>,
    /// Text already emitted per `messageId` so ACP v2 `agent_message` upserts never duplicate chunks.
    message_seen: HashMap<String, String>,
    /// Thought text already fed per `messageId` so ACP v2 `agent_thought` upserts never duplicate chunks.
    thought_seen: HashMap<String, String>,
    message: super::Words,
    directives: directives::DirectiveStream,
    compactions: HashMap<String, String>,
    thought: ThoughtHeadings,
    thinking: String,
    titled: bool,
    busy: Option<String>,
    /// Whether `busy` is what the turn waits for, to be told again as each command, task, or to-do ends.
    waits: bool,
    /// Tool call whose `pending_busy` label is currently shown (so ending it refreshes `busy`).
    pending_call: Option<String>,
    /// Summary of live background async tasks reported by the agent (`async_task_*`).
    tasks_waiting: Option<String>,
}

fn picture_kind(said: Option<&str>, path: Option<&std::path::Path>) -> Option<&'static str> {
    let named = |kind: &str| match kind {
        "image/png" | "png" => Some("image/png"),
        "image/jpeg" | "image/jpg" | "jpeg" | "jpg" => Some("image/jpeg"),
        "image/gif" | "gif" => Some("image/gif"),
        "image/webp" | "webp" => Some("image/webp"),
        _ => None,
    };
    let ending = path.and_then(|path| path.extension()).map(|ending| ending.to_string_lossy().to_lowercase());
    said.and_then(named).or_else(|| named(ending.as_deref()?))
}

fn linked_picture(block: &Value) -> Option<(&'static str, std::path::PathBuf)> {
    let path = crate::attached::path_at(block["uri"].as_str()?)?;
    Some((picture_kind(block["mimeType"].as_str(), Some(&path))?, path))
}

fn bytes_of(data: &Value) -> Option<Vec<u8>> {
    serde_json::from_value::<icebow_proto::Bytes>(data.clone()).ok().map(|bytes| bytes.0)
}

fn inline_picture(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("image") => true,
        Some("resource") => picture_kind(block["resource"]["mimeType"].as_str(), None).is_some(),
        _ => false,
    }
}

/// The picture `block` of a tool call's result gives: `read` is the file the call named, `of` the
/// call, and `opens` whether the call is one that reads what it names.
fn picture(block: &Value, read: Option<&String>, of: &str, opens: bool) -> Option<super::Picture> {
    let mut confined = false;
    let (kind, bytes, read) = match block["type"].as_str()? {
        "image" => {
            let kind = picture_kind(block["mimeType"].as_str(), None)?;
            let bytes = bytes_of(&block["data"])?;
            if bytes.len() as u64 > MOST_PICTURE {
                return None;
            }
            (kind.to_owned(), bytes, read.cloned())
        }
        "resource" => {
            let resource = &block["resource"];
            let kind = picture_kind(resource["mimeType"].as_str(), None)?;
            let bytes = bytes_of(&resource["blob"])?;
            if bytes.len() as u64 > MOST_PICTURE {
                return None;
            }
            let named = resource["uri"].as_str().and_then(crate::attached::path_at);
            let read = named.map(|path| path.to_string_lossy().into_owned()).or_else(|| read.cloned());
            (kind.to_owned(), bytes, read)
        }
        "resource_link" => {
            let (kind, path) = linked_picture(block)?;
            std::fs::metadata(&path).ok().filter(|about| about.is_file() && about.len() <= MOST_PICTURE)?;
            let bytes = std::fs::read(&path).ok()?;
            if !crate::attached::looks_like_image(kind, &bytes) {
                return None;
            }
            let same_read = read.and_then(|read| crate::attached::path_at(read)).is_some_and(|named| {
                named == path
                    || std::fs::canonicalize(&named)
                        .ok()
                        .zip(std::fs::canonicalize(&path).ok())
                        .is_some_and(|(a, b)| a == b)
            });
            confined = !(opens && same_read);
            (kind.to_owned(), bytes, Some(path.to_string_lossy().into_owned()))
        }
        _ => return None,
    };
    (!bytes.is_empty()).then(|| super::Picture { kind, bytes, read, of: Some(of.to_owned()), confined })
}

/// Reads an image file directly when a completed file-reading tool call viewed it without echoing
/// the image bytes or a `resource_link` in ACP `content`.
fn picture_from_read(read: &str, cwd: Option<&str>, of: &str) -> Option<super::Picture> {
    let path =
        crate::attached::path_at(read).or_else(|| cwd.and_then(crate::attached::path_at).map(|dir| dir.join(read)))?;
    let kind = picture_kind(None, Some(&path))?;
    std::fs::metadata(&path).ok().filter(|about| about.is_file() && about.len() <= MOST_PICTURE)?;
    let bytes = std::fs::read(&path).ok()?;
    if !crate::attached::looks_like_image(kind, &bytes) {
        return None;
    }
    (!bytes.is_empty()).then(|| super::Picture {
        kind: kind.to_owned(),
        bytes,
        read: Some(path.to_string_lossy().into_owned()),
        of: Some(of.to_owned()),
        confined: false,
    })
}

/// Tracks a streaming thought line-by-line so only standalone bold heading lines (`**Heading**`)
/// become `StepKind::Think` steps, while inline `**bold**` spans in chain-of-thought prose (even
/// when streamed token-by-token or split across `**` markers) are never misread as headings.
#[derive(Default)]
struct ThoughtHeadings {
    line: String,
    skip: bool,
    message_id: Option<String>,
}

impl ThoughtHeadings {
    fn reset(&mut self) {
        self.line.clear();
        self.skip = false;
        self.message_id = None;
    }

    fn push(&mut self, message_id: Option<&str>, delta: &str) -> Option<String> {
        if message_id.is_some() && self.message_id.as_deref() != message_id {
            self.line.clear();
            self.skip = false;
            self.message_id = message_id.map(str::to_owned);
        }
        let mut found = None;
        let mut rest = delta;
        while let Some(nl) = rest.find('\n') {
            let segment = &rest[..nl];
            if !self.skip {
                self.push_segment(segment);
                if !self.skip
                    && let Some(heading) = parse_thought_heading(&self.line)
                {
                    found = Some(heading);
                }
            }
            self.line.clear();
            self.skip = false;
            rest = &rest[nl + 1..];
        }
        if !rest.is_empty() && !self.skip {
            self.push_segment(rest);
        }
        found
    }

    fn push_segment(&mut self, segment: &str) {
        if self.line.is_empty() {
            let trimmed = segment.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() {
                return;
            }
            if !trimmed.starts_with('*') {
                self.skip = true;
                return;
            }
            self.line.push_str(trimmed);
        } else {
            self.line.push_str(segment);
        }
        if self.line.len() >= 2 && !self.line.starts_with("**") {
            self.line.clear();
            self.skip = true;
            return;
        }
        if self.line.len() > MAX_THOUGHT_LINE {
            self.line.clear();
            self.skip = true;
        }
    }
}

fn parse_thought_heading(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix("**")?.strip_suffix("**")?;
    if inner.contains("**") || inner.starts_with('*') || inner.ends_with('*') {
        return None;
    }
    let heading = line(inner, STEP);
    (!heading.is_empty()).then_some(heading)
}

fn line(text: &str, most: usize) -> String {
    let one = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= most {
        return one;
    }
    let cut: String = one.chars().take(most).collect();
    let kept = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}…", kept.trim_end_matches([',', ';', ':', '.']))
}

fn going_todos(items: &[Todo]) -> Option<String> {
    let mut going = items.iter().filter(|item| item.state == TodoState::Going && !item.text.trim().is_empty());
    let first = going.next()?;
    let rest = going.count();
    if rest == 0 {
        Some(line(&first.text, STEP))
    } else {
        Some(line(&format!("{} in progress \u{00b7} {}", rest + 1, first.text), STEP))
    }
}

/// What the agent's adapter tells of its own, such as a plugin it could not update, as a moment of
/// the work: it is not the agent's words, and it does not cut them where it lands among them.
fn notice(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "notice" {
        return None;
    }
    let text = |key: &str| update[key].as_str().map(str::trim).filter(|text| !text.is_empty());
    let told = match (text("title"), text("description")) {
        (Some(title), Some(about)) => format!("{}: {about}", title.trim_end_matches(':')),
        (Some(told), None) | (None, Some(told)) => told.to_owned(),
        (None, None) => return None,
    };
    Some(line(&told.replace("**", "").replace('`', ""), STEP))
}

/// Extracts plain text from an ACP content payload, accepting both a single content block
/// (`{ "type": "text", "text": "..." }`) and an array of content blocks (ACP v2 upserts).
fn content_text(content: &Value) -> String {
    if let Some(text) = content["text"].as_str() {
        return text.to_owned();
    }
    let Some(blocks) = content.as_array() else {
        return String::new();
    };
    let mut out = String::new();
    for block in blocks {
        if let Some(text) = block["text"].as_str() {
            out.push_str(text);
        }
    }
    out
}

/// Returns the checklist entries array for either legacy ACP `plan` or ACP v1/v2 `plan_update`
/// (`type: "items"`).
fn plan_entries(update: &Value) -> Option<&[Value]> {
    match update["sessionUpdate"].as_str()? {
        "plan" => update["entries"].as_array().map(Vec::as_slice),
        "plan_update" if update["plan"]["type"] == "items" => update["plan"]["entries"].as_array().map(Vec::as_slice),
        _ => None,
    }
}

/// Whether an update of a call says what the call is or does, as against only what its command prints:
/// one that goes on from an earlier turn is no step of this one.
fn announces(update: &Value) -> bool {
    ["name", "title", "kind", "status", "content", "rawInput", "rawOutput"].iter().any(|key| !update[*key].is_null())
}

fn parse_plan_entries(entries: &[Value]) -> Vec<Todo> {
    // ACP's plan says a step is completed or cancelled; Antigravity's steps say done, skipped or failed.
    let item = |entry: &Value| {
        let text = line(entry["content"].as_str()?, SENTENCE);
        let state = match entry["status"].as_str() {
            Some("completed" | "done") => TodoState::Done,
            Some("in_progress") => TodoState::Going,
            Some("skipped" | "cancelled") => TodoState::Skipped,
            Some("failed") => TodoState::Failed,
            _ => TodoState::Waiting,
        };
        (!text.is_empty()).then_some(Todo { text, state })
    };
    entries.iter().filter_map(item).collect()
}

/// Antigravity (`update_steps`) and OpenCode (`todowrite`) keep their to-do lists with a tool of
/// their own, each call carrying the whole list: such calls are read as ACP's plan update, which
/// carries to-dos, and are never steps.
fn is_todo_tool_call(update: &Value, known_todo: bool) -> bool {
    let call = matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update"));
    if !call {
        return false;
    }
    if known_todo {
        return true;
    }
    let name = update["name"].as_str().unwrap_or_default().trim();
    if matches!(name, "update_steps" | "todo_write" | "update_todo") || name.eq_ignore_ascii_case("todowrite") {
        return true;
    }
    let title = update["title"].as_str().unwrap_or_default().trim();
    let bare = update["_meta"]["opencode/child-session"]["title"]
        .as_str()
        .and_then(|prefix| title.strip_prefix(prefix)?.strip_prefix(": "))
        .unwrap_or(title)
        .trim();
    bare.eq_ignore_ascii_case("todowrite") || matches!(bare, "todo_write" | "update_todo")
}

fn todo_entries_from_call(update: &Value) -> Option<Vec<Value>> {
    if let Some(steps) = update["rawInput"]["steps"].as_array() {
        return Some(steps.iter().map(|step| json!({ "content": step["title"], "status": step["status"] })).collect());
    }
    let todos = update["rawInput"]["todos"]
        .as_array()
        .or_else(|| update["args"]["todos"].as_array())
        .or_else(|| update["rawOutput"]["metadata"]["todos"].as_array())?;
    Some(todos.iter().map(|todo| json!({ "content": todo["content"], "status": todo["status"] })).collect())
}

/// The plan Antigravity writes for the person to review, its implementation plan: a file of its
/// own it asks for their feedback on, before it asks in words for their approval.
fn proposed(update: &Value) -> Option<String> {
    let input = &update["rawInput"];
    let asks = input["ArtifactMetadata"]["RequestFeedback"] == true && input["ArtifactMetadata"]["UserFacing"] == true;
    let plan = input["Content"].as_str().map(str::trim).filter(|plan| asks && !plan.is_empty())?;
    Some(plan.to_owned())
}

impl Turn {
    #[cfg(test)]
    pub(super) fn with_words(words: super::Words) -> Self {
        Self { message: words, ..Self::default() }
    }

    pub(super) fn with_words_and_subagents(words: super::Words, carried: RunningSubagents) -> Self {
        Self { message: words, calls: carried.calls, ..Self::default() }
    }

    pub(super) fn has_running_non_swarm_subagent(&self) -> bool {
        self.calls.values().any(Call::is_running_non_swarm_subagent)
    }

    pub(super) fn has_in_flight_calls(&self) -> bool {
        self.calls.values().any(Call::is_in_flight)
    }

    pub(super) fn take_running_subagents(&mut self) -> RunningSubagents {
        let calls = std::mem::take(&mut self.calls).into_iter().filter(|(_, call)| call.is_running_carried()).collect();
        RunningSubagents { calls }
    }

    pub(super) fn finish_running_subagents(&mut self) -> Vec<Shown> {
        self.calls
            .values_mut()
            .filter_map(Call::finish_running_step)
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect()
    }

    pub(super) fn finish_non_subagent_steps(&mut self) -> Vec<Shown> {
        self.calls
            .values_mut()
            .filter_map(|call| call.finish_command_with(StepStatus::Done, None))
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect()
    }

    pub(super) fn finish_non_swarm_subagents(&mut self) -> Vec<Shown> {
        self.calls
            .values_mut()
            .filter(|call| !call.is_swarm_worker())
            .filter_map(Call::finish_async_subagent)
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect()
    }

    pub(super) fn bind_subagent_id(&mut self, agent_id: &str, role: Option<&str>) -> Option<Shown> {
        bind_subagent_id_in_calls(&mut self.calls, agent_id, role, role.is_none()).map(|step| Shown::Step {
            text: step.text,
            detail: step.detail,
            update: step.update,
        })
    }

    pub(super) fn complete_subagent(
        &mut self,
        agent_id: &str,
        role: Option<&str>,
        status: StepStatus,
        result: Option<String>,
    ) -> Vec<Shown> {
        let mut out: Vec<Shown> = complete_subagent_in_calls(&mut self.calls, agent_id, role, status, result)
            .into_iter()
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .collect();
        if !out.is_empty()
            && self.waits
            && let Some(busy) = self.wait()
        {
            out.push(busy);
        }
        out
    }

    /// The agent's words since its last step, kept as a note of their own: once it goes on to a
    /// step, or once the person speaks into its turn.
    pub(super) fn said(&mut self) -> Option<Shown> {
        self.message.take().map(Shown::Said)
    }

    pub(super) fn saying(&self) -> Option<String> {
        self.message.snapshot()
    }

    /// Whether [`Self::saying`] gives any, which every chunk of a long message asks.
    pub(super) fn is_saying(&self) -> bool {
        self.message.has_prose()
    }

    fn steps_as_todos(&mut self, update: &Value) -> Option<Value> {
        let id = update["toolCallId"].as_str();
        let known = id.is_some_and(|id| self.todo_calls.contains(id));
        if !is_todo_tool_call(update, known) {
            return None;
        }
        if let Some(id) = id {
            self.todo_calls.insert(id.to_owned());
        }
        Some(json!({ "sessionUpdate": "plan", "entries": todo_entries_from_call(update) }))
    }

    pub(super) fn shown(&mut self, update: &Value) -> Vec<Shown> {
        let as_todos = self.steps_as_todos(update);
        let update = as_todos.as_ref().unwrap_or(update);
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if matches!(kind, "agent_message_chunk" | "agent_message") {
            self.thought.reset();
            let chunk = self.message_delta(kind, update);
            let mut out = if chunk.is_empty() { Vec::new() } else { self.hear_message(&chunk) };
            let stepped = out.iter().any(|item| matches!(item, Shown::Step { .. } | Shown::Proposal(_)));
            if let Some(busy) = self.busy(update, stepped, false) {
                out.push(busy);
            }
            return out;
        }
        let is_new_call =
            kind == "tool_call_update" && update["toolCallId"].as_str().is_some_and(|id| !self.calls.contains_key(id));
        if is_new_call && !announces(update) {
            return Vec::new();
        }
        if kind == "tool_call" || is_new_call {
            self.thought.reset();
        }
        let (step, extra_steps) = self.steps_for(update);
        let new_step = step.as_ref().is_some_and(|s| !s.update);
        let has_new_extra = extra_steps.iter().any(|s| !s.update);
        let compaction = self.compaction(update);
        let went_on = match kind {
            "tool_call" => true,
            "compaction_update" => update["status"] != "cancelled",
            "tool_call_update" => is_new_call || new_step || has_new_extra,
            "plan" | "plan_update" | "agent_thought_chunk" | "agent_thought" => new_step || has_new_extra,
            _ => false,
        };
        let said = if went_on { self.said() } else { None };
        let todos = self.todos(update);
        let proposal = self.proposal(update);
        let pictures = self.pictures(update);
        let busy = self.busy(update, new_step, is_new_call);
        let noticed = notice(update).map(Shown::Moment);
        let steps = step
            .into_iter()
            .chain(extra_steps)
            .map(|step| Shown::Step { text: step.text, detail: step.detail, update: step.update })
            .chain(noticed);
        said.into_iter()
            .chain(todos)
            .chain(proposal)
            .chain(steps)
            .chain(compaction.map(Shown::Compaction))
            .chain(pictures)
            .chain(busy)
            .collect()
    }

    fn message_delta(&mut self, kind: &str, update: &Value) -> String {
        let text = content_text(&update["content"]);
        let Some(id) = update["messageId"].as_str().filter(|id| !id.is_empty()) else {
            return text;
        };
        if kind == "agent_message_chunk" {
            self.message_seen.entry(id.to_owned()).or_default().push_str(&text);
            return text;
        }
        // `agent_message` is an ACP v2 whole-message upsert keyed by `messageId`.
        let seen = self.message_seen.entry(id.to_owned()).or_default();
        if text == *seen {
            return String::new();
        }
        let delta = text.strip_prefix(seen.as_str()).map_or_else(|| text.clone(), str::to_owned);
        *seen = text;
        delta
    }

    fn thought_delta(&mut self, kind: &str, update: &Value) -> String {
        let text = content_text(&update["content"]);
        let Some(id) = update["messageId"].as_str().filter(|id| !id.is_empty()) else {
            return text;
        };
        if kind == "agent_thought_chunk" {
            self.thought_seen.entry(id.to_owned()).or_default().push_str(&text);
            return text;
        }
        let seen = self.thought_seen.entry(id.to_owned()).or_default();
        if text == *seen {
            return String::new();
        }
        let delta = text.strip_prefix(seen.as_str()).map_or_else(|| text.clone(), str::to_owned);
        *seen = text;
        delta
    }

    /// A plan the agent wrote for the person to review, once written, and once only (or updated
    /// via ACP `plan_update` with `type: "markdown"`).
    fn proposal(&mut self, update: &Value) -> Option<Shown> {
        if update["sessionUpdate"] == "plan_update" && update["plan"]["type"] == "markdown" {
            let plan_id = update["plan"]["planId"].as_str().unwrap_or("default");
            let content = update["plan"]["content"]
                .as_str()
                .or_else(|| update["plan"]["markdown"].as_str())
                .map(str::trim)
                .filter(|plan| !plan.is_empty())?;
            if self.markdown_plans.get(plan_id).map(String::as_str) == Some(content) {
                return None;
            }
            self.markdown_plans.insert(plan_id.to_owned(), content.to_owned());
            return Some(Shown::Proposal(content.to_owned()));
        }
        let plan = proposed(update).filter(|_| update["status"] == "completed")?;
        let call = self.calls.get_mut(update["toolCallId"].as_str()?)?;
        call.mark_proposed().then_some(Shown::Proposal(plan))
    }

    fn busy(&mut self, update: &Value, stepped: bool, is_new_call: bool) -> Option<Shown> {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let words = !content_text(&update["content"]).trim().is_empty();
        let busy = match kind {
            "agent_message_chunk" | "agent_message" => {
                self.titled = false;
                if self.is_saying() || self.message.pending_starts_with(directives::PROPOSED_PLAN_OPEN) {
                    Some(WRITING.to_owned())
                } else if stepped {
                    None
                } else {
                    return None;
                }
            }
            "agent_thought_chunk" | "agent_thought" => {
                self.titled |= stepped;
                match (self.titled, words) {
                    (true, _) => None,
                    (false, true) => Some(THINKING.to_owned()),
                    (false, false) => return None,
                }
            }
            "tool_call" | "tool_call_update" => {
                let first_seen = kind == "tool_call" || is_new_call;
                self.titled &= !first_seen;
                let call_id = update["toolCallId"].as_str();
                let call = call_id.and_then(|id| self.calls.get(id));
                let own = call.and_then(Call::own_busy).map(str::to_owned);
                let ended = matches!(update["status"].as_str(), Some("completed" | "failed"))
                    || update["_meta"]["terminal_exit"].is_object();
                match own {
                    Some(own) if !ended => Some(own),
                    Some(_) => return self.wait(),
                    None if stepped => None,
                    None if first_seen && !ended => match call.and_then(Call::pending_busy) {
                        Some(pending) => {
                            let shown = self.become_busy(Some(pending.to_owned()));
                            self.pending_call = call_id.map(str::to_owned);
                            return shown;
                        }
                        None => return self.wait(),
                    },
                    None if ended
                        && (self.waits
                            || self.has_waiting_call()
                            || (call_id.is_some() && self.pending_call.as_deref() == call_id)) =>
                    {
                        return self.wait();
                    }
                    None => return None,
                }
            }
            "plan" | "plan_update" | "plan_removed" => {
                if stepped {
                    None
                } else if self.waits || self.busy.as_deref() == Some(WORKING) {
                    return self.wait();
                } else {
                    return None;
                }
            }
            "compaction_update" => match update["status"].as_str() {
                Some("in_progress") => Some(COMPACTING.to_owned()),
                Some("completed" | "failed" | "cancelled") => None,
                _ => return None,
            },
            "async_task_state_update" if self.waits => return self.wait(),
            _ if stepped => None,
            _ => return None,
        };
        self.become_busy(busy)
    }

    /// What the agent is busy with once it has gone quiet after writing or thinking: waiting for
    /// the first command of the turn that still runs, if one does.
    pub(super) fn quiet(&mut self) -> Option<Shown> {
        if !matches!(self.busy.as_deref(), Some(WRITING | THINKING)) {
            return None;
        }
        self.wait()
    }

    /// Updates the summary of live background async tasks. If the turn is waiting (or showing the
    /// generic `Working…` label), refreshes the busy label right away.
    pub(super) fn set_tasks_waiting(&mut self, label: Option<String>) -> Option<Shown> {
        self.tasks_waiting = label.map(|text| line(&text, STEP)).filter(|text| !text.is_empty());
        if self.waits || self.busy.as_deref() == Some(WORKING) { self.wait() } else { None }
    }

    fn has_waiting_call(&self) -> bool {
        self.calls.values().any(|call| call.waiting_label().is_some_and(|(_, solo, _)| !solo.is_empty()))
    }

    /// Says the turn is busy with what it waits for, and says it again as each command, task, or to-do ends.
    fn wait(&mut self) -> Option<Shown> {
        let waiting = self.waiting();
        let shown = self.become_busy(Some(waiting));
        self.waits = true;
        shown
    }

    /// What the turn waits for while nothing newer says what it does:
    /// 1. In-flight tool calls (commands, subagents, workflows, fetches, etc.),
    /// 2. Live background async tasks,
    /// 3. Active (`in_progress`) to-dos from the plan,
    /// 4. `Working…` while nothing more specific is known.
    fn waiting(&self) -> String {
        let mut active: Vec<(usize, String, String)> = self.calls.values().filter_map(Call::waiting_label).collect();
        active.sort_by_key(|(order, _, _)| *order);
        match active.as_slice() {
            [] => {}
            [(_, solo, _)] => {
                if !solo.is_empty() {
                    return solo.clone();
                }
            }
            many => {
                let first = many.iter().find(|(_, _, short)| !short.is_empty()).map(|(_, _, short)| short.as_str());
                return match first {
                    Some(first) => line(&format!("{} running \u{00b7} {first}", many.len()), STEP),
                    None => format!("{} running\u{2026}", many.len()),
                };
            }
        }
        if let Some(tasks) = self.tasks_waiting.as_deref().filter(|text| !text.is_empty()) {
            return tasks.to_owned();
        }
        if let Some(todos) = going_todos(&self.listed) {
            return todos;
        }
        let mut subagents: Vec<(usize, String)> =
            self.calls.values().filter_map(Call::running_async_subagent_label).collect();
        subagents.sort_by_key(|(order, _)| *order);
        match subagents.as_slice() {
            [] => {}
            [(_, solo)] => return solo.clone(),
            many => return format!("{} subagents running", many.len()),
        }
        WORKING.to_owned()
    }

    fn become_busy(&mut self, busy: Option<String>) -> Option<Shown> {
        self.waits = false;
        self.pending_call = None;
        (busy != self.busy).then(|| {
            self.busy.clone_from(&busy);
            Shown::Busy(busy)
        })
    }

    pub(super) fn ours(&mut self, id: &str, busy: &str) -> Option<String> {
        let announced = self.calls.contains_key(id);
        let call = self.calls.entry(id.to_owned()).or_default();
        call.claim_own(busy, announced)
    }

    fn todos(&mut self, update: &Value) -> Option<Shown> {
        if update["sessionUpdate"] == "plan_removed" {
            let plan_id = update["planId"].as_str().unwrap_or_default();
            if !plan_id.is_empty() {
                self.markdown_plans.remove(plan_id);
            }
            let clears_items =
                plan_id.is_empty() || self.items_plan_id.as_deref().is_some_and(|active| active == plan_id);
            if clears_items {
                self.items_plan_id = None;
                if !self.listed.is_empty() {
                    self.listed.clear();
                    return Some(Shown::Todos(Vec::new()));
                }
            }
            return None;
        }
        let entries = plan_entries(update)?;
        if update["sessionUpdate"] == "plan_update" {
            self.items_plan_id = Some(update["plan"]["planId"].as_str().unwrap_or("default").to_owned());
        }
        let items = parse_plan_entries(entries);
        (items != self.listed).then(|| {
            self.listed.clone_from(&items);
            Shown::Todos(items)
        })
    }

    fn pictures(&mut self, update: &Value) -> Vec<Shown> {
        let Some(call) = update["toolCallId"].as_str().and_then(|id| self.calls.get_mut(id)) else {
            return Vec::new();
        };
        let blocks: Vec<&Value> =
            update["content"].as_array().into_iter().flatten().map(|part| &part["content"]).collect();
        let inline = blocks.iter().any(|block| inline_picture(block));
        let shows = |block: &&Value| match inline {
            true => inline_picture(block),
            false => block["type"] == "resource_link" && linked_picture(block).is_some(),
        };
        let pictures: Vec<&Value> = blocks.into_iter().filter(shows).collect();
        let fresh = call
            .fresh_pictures(&pictures, |block, read, of, opens| picture(block, read, of, opens).map(Shown::Picture));
        if !fresh.is_empty() {
            return fresh;
        }
        call.take_completed_read_path()
            .and_then(|(id, path, cwd)| picture_from_read(path, cwd, id))
            .map(Shown::Picture)
            .into_iter()
            .collect()
    }

    fn steps_for(&mut self, update: &Value) -> (Option<EmittedStep>, Vec<EmittedStep>) {
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "async_task_spawned" | "async_task_progress" | "async_task_state_update" => {
                let updates = apply_async_task_update_in_calls(&mut self.calls, update);
                (None, updates)
            }
            kind @ ("tool_call" | "tool_call_update") => {
                let Some(id) = update["toolCallId"].as_str() else {
                    return (None, Vec::new());
                };
                let has_tracked_subagents = self.calls.values().any(Call::is_subagent_spawn);
                let awaited = subagent::awaited(update);
                let shown_already = |id: &String| self.calls.values().any(|call| call.subagent_agent_id() == Some(id));
                let awaits_shown = !awaited.is_empty() && awaited.iter().all(shown_already);
                let order = self.calls.len();
                let call = self.calls.entry(id.to_owned()).or_insert_with(|| Call::new(id.to_owned(), order));
                if awaits_shown {
                    call.fold();
                }
                let emitted = call.hear(kind, update, proposed(update).is_some());
                let is_poll = call.is_subagent_poll();
                let poll_raw = if is_poll { call.raw_output().to_owned() } else { String::new() };
                let close = call.take_subagent_close();
                let mut extras = Vec::new();
                if is_poll
                    && !poll_raw.is_empty()
                    && let Some(entries) = subagent::parse_poll_output(&poll_raw)
                {
                    let mut seen_ids = std::collections::HashSet::new();
                    for entry in entries {
                        for (call_id, tracked) in &mut self.calls {
                            if tracked.matches_subagent(Some(entry.id.as_str()), Some(entry.role.as_str())) {
                                seen_ids.insert(call_id.clone());
                                if let Some(updated) = tracked.update_subagent_live(
                                    Some(entry.id.as_str()),
                                    Some(entry.role.as_str()),
                                    entry.status,
                                    entry.activity.clone(),
                                    None,
                                ) {
                                    extras.push(updated);
                                }
                            }
                        }
                    }
                    for (call_id, tracked) in &mut self.calls {
                        if !tracked.is_swarm_worker()
                            && !seen_ids.contains(call_id)
                            && let Some(updated) = tracked.finish_async_subagent()
                        {
                            extras.push(updated);
                        }
                    }
                }
                if let Some(close) = close {
                    for tracked in self.calls.values_mut() {
                        if let Some(updated) = tracked.finish_async_subagent_matching(&close) {
                            extras.push(updated);
                        }
                    }
                }
                let primary = if is_poll && has_tracked_subagents { None } else { emitted };
                (primary, extras)
            }
            _ => (self.step(update), Vec::new()),
        }
    }

    fn step(&mut self, update: &Value) -> Option<EmittedStep> {
        match update["sessionUpdate"].as_str()? {
            "agent_message_chunk" | "agent_message" => {
                self.message.push(&content_text(&update["content"]));
                None
            }
            kind @ ("agent_thought_chunk" | "agent_thought") => {
                let delta = self.thought_delta(kind, update);
                if delta.is_empty() {
                    return None;
                }
                let message_id = update["messageId"].as_str().filter(|id| !id.is_empty());
                let name = self.thought.push(message_id, &delta)?;
                (name != self.thinking).then(|| {
                    self.thinking.clone_from(&name);
                    EmittedStep {
                        text: name,
                        detail: Some(StepDetail { kind: Some(StepKind::Think), ..StepDetail::default() }),
                        update: false,
                    }
                })
            }
            "plan" | "plan_update" => {
                let doing = plan_entries(update)?.iter().find(|entry| entry["status"] == "in_progress")?;
                let doing = line(doing["content"].as_str()?, STEP);
                (doing != self.doing && !doing.is_empty()).then(|| {
                    self.doing.clone_from(&doing);
                    EmittedStep {
                        text: doing,
                        detail: Some(StepDetail { kind: Some(StepKind::Plan), ..StepDetail::default() }),
                        update: false,
                    }
                })
            }
            kind @ ("tool_call" | "tool_call_update") => {
                let order = self.calls.len();
                let id = update["toolCallId"].as_str()?;
                let call = self.calls.entry(id.to_owned()).or_insert_with(|| Call::new(id.to_owned(), order));
                call.hear(kind, update, proposed(update).is_some())
            }
            _ => None,
        }
    }

    fn compaction(&mut self, update: &Value) -> Option<super::CompactionEvent> {
        let kind = update["sessionUpdate"].as_str()?;
        match kind {
            "compaction_summary_chunk" => {
                let id = session::compaction_id(update);
                if let Some(text) = update["content"]["text"].as_str().or_else(|| update["text"].as_str()) {
                    self.compactions.entry(id).or_default().push_str(text);
                }
                None
            }
            "compaction_update" => {
                let status = match update["status"].as_str()? {
                    "in_progress" => CompactionStatus::InProgress,
                    "completed" => CompactionStatus::Completed,
                    "failed" => CompactionStatus::Failed,
                    "cancelled" => CompactionStatus::Cancelled,
                    _ => return None,
                };
                let id = session::compaction_id(update);
                let buffered = match status {
                    CompactionStatus::InProgress => String::new(),
                    _ => self.compactions.remove(&id).unwrap_or_default(),
                };
                let summary = match status {
                    CompactionStatus::Completed => {
                        let explicit = extract_compaction_summary(&update["summary"]);
                        if !explicit.is_empty() { explicit } else { buffered.trim().to_owned() }
                    }
                    _ => String::new(),
                };
                let error = match status {
                    CompactionStatus::Failed => {
                        update["error"].as_str().map(str::trim).filter(|why| !why.is_empty()).map(str::to_owned)
                    }
                    _ => None,
                };
                Some(super::CompactionEvent { id, status, trigger: CompactionTrigger::Auto, summary, error })
            }
            _ => None,
        }
    }

    fn hear_message(&mut self, chunk: &str) -> Vec<Shown> {
        let (mut pending, generation, ends_non_ws) = self.message.begin_chunk();
        self.directives.sync_generation(generation);
        let pieces = self.directives.push(chunk, &mut pending, ends_non_ws);
        let mut out = Vec::new();
        for piece in pieces {
            match piece {
                directives::Piece::Text(text) => self.message.push(&text),
                directives::Piece::Step(step) => {
                    if let Some(before) = self.message.take_committed() {
                        out.push(Shown::Said(before));
                    }
                    out.push(Shown::Step { text: step.text, detail: Some(step.detail), update: false });
                }
                directives::Piece::Proposal(plan) => {
                    if let Some(before) = self.message.take_committed() {
                        out.push(Shown::Said(before));
                    }
                    out.push(Shown::Proposal(plan));
                }
            }
        }
        self.message.set_pending(pending);
        out
    }

    pub(super) fn message(&self) -> String {
        self.message.snapshot_all().unwrap_or_default()
    }

    pub(super) fn take_message(&mut self) -> String {
        self.message.take().unwrap_or_default()
    }
}

pub(crate) fn opening(message: &str) -> String {
    let parts = || message.split("\n\n").map(str::trim).filter(|part| !part.is_empty() && !part.starts_with("```"));
    let Some(first) = parts().find(|part| !part.starts_with('#')).or_else(|| parts().next()) else {
        return String::new();
    };
    let plain = first.trim_start_matches(['#', '>', '-', '*', ' ']).replace("**", "").replace('`', "");
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut ends = plain
        .match_indices(['.', '!', '?'])
        .filter(|(at, _)| plain[at + 1..].chars().next().is_none_or(char::is_whitespace));
    let cut = ends.nth(1).map_or(plain.len(), |(at, _)| at + 1);
    line(&plain[..cut], SENTENCE)
}
