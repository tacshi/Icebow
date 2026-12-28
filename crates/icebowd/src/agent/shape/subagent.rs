//! Shaping subagent and multi-agent tool calls across ACP providers (Antigravity, Claude Code,
//! Codex, OpenCode) into readable timeline labels and expandable prompt/brief details.

use icebow_proto::{StepStatus, StepSubagent};
use serde_json::Value;

pub(super) enum SubagentClose {
    AllSubagents,
    Ids(Vec<String>),
    SwarmWorker(String),
    AllSwarm,
}

pub(super) struct Subagent {
    pub(super) label: Option<String>,
    pub(super) fallback: &'static str,
    pub(super) brief: Option<String>,
    /// Structured metadata when this tool call launches a subagent or swarm worker.
    pub(super) detail: Option<StepSubagent>,
    /// True for routine status polls (`manage_subagents(list)`) folded into active subagent cards.
    pub(super) is_poll: bool,
    /// True when the tool call only spawns background work and returns immediately upon launch
    /// (Antigravity `invoke_subagent`, Codex `spawn_agent`, `swarm(add)`, or Claude Code
    /// `Agent`/`Task` with `run_in_background: true`).
    pub(super) async_launch: bool,
    /// Completion target when this call stops or waits on tracked async subagents / swarm workers.
    pub(super) close: Option<SubagentClose>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TaskStopKind {
    Subagent,
    Command,
    Other,
}

pub(super) struct TaskStopReceipt {
    pub(super) kind: TaskStopKind,
    pub(super) label: &'static str,
    pub(super) command: Option<String>,
    pub(super) output: String,
}

pub(super) struct PollEntry {
    pub(super) id: String,
    pub(super) role: String,
    pub(super) status: StepStatus,
    pub(super) activity: Option<String>,
}

fn input_str<'a>(update: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for container in [&update["rawInput"], &update["args"]] {
        for key in keys {
            if let Some(value) = container[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(value);
            }
        }
    }
    None
}

/// The tool Grok Build starts a subagent with, and the one it waits for commands and subagents with.
const GROK_SPAWN: &str = "spawn_subagent";
const GROK_AWAIT: &str = "get_command_or_subagent_output";

fn grok_tool(call: &Value) -> Option<&str> {
    call["_meta"]["x.ai/tool"]["name"].as_str()
}

/// What the agent calls the tool of `call`, when it says so beside the title. Grok Build does for
/// every tool, but only a subagent's title does not read as what the call does.
pub(super) fn tool_name(call: &Value) -> Option<&str> {
    call["name"]
        .as_str()
        .or_else(|| call["_meta"]["claudeCode"]["toolName"].as_str())
        .or_else(|| grok_tool(call).filter(|tool| *tool == GROK_SPAWN))
}

/// The ids of the commands and subagents whose results Grok Build waits for with `call`.
pub(super) fn awaited(call: &Value) -> Vec<String> {
    if grok_tool(call) == Some(GROK_AWAIT) { input_str_list(call, &["task_ids"]) } else { Vec::new() }
}

/// What the subagents and commands that Grok Build waited for gave, without its notes to itself on
/// how to go on with a subagent.
pub(super) fn answer(update: &Value) -> Option<String> {
    let raw = &update["rawOutput"];
    match raw["type"].as_str()? {
        "SubagentCompleted" => raw["output"].as_str().map(str::to_owned),
        "TaskOutput" => {
            let results = raw["MultiResult"]["results"].as_array()?;
            let without_notes = |text: &str| text.split("\n\n<subagent_meta>").next().unwrap_or_default().to_owned();
            let outputs = results.iter().filter_map(|result| result["output"].as_str()).map(without_notes);
            Some(outputs.collect::<Vec<_>>().join("\n\n"))
        }
        _ => None,
    }
}

fn canonical_tool<'a>(name: &'a str, title: &'a str) -> &'a str {
    let trimmed = name.trim();
    if !trimmed.is_empty() {
        return trimmed;
    }
    let title = title.trim();
    title.strip_prefix("Run ").map(str::trim).unwrap_or(title)
}

fn first_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn looks_like_opaque_id(text: &str) -> bool {
    let text = text.trim();
    if text.len() >= 16 && text.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-' || b == b'_') {
        return true;
    }
    text.contains('/') && text.len() > 24
}

fn prefixed_subagent(label: &str) -> String {
    let clean = label.trim();
    if clean.to_ascii_lowercase().starts_with("subagent") {
        clean.to_owned()
    } else {
        format!("Subagent \u{00b7} {clean}")
    }
}

fn spawn_role(update: &Value) -> Option<String> {
    input_str(update, &["Role", "role", "description", "Description", "name", "Name"])
        .or_else(|| {
            input_str(update, &["subagent_type", "TypeName", "type_name", "agent_type", "agent"])
                .filter(|kind| !kind.eq_ignore_ascii_case("self"))
        })
        .or_else(|| input_str(update, &["Prompt", "prompt", "message", "Message", "task", "Task"]).and_then(first_line))
        .map(str::to_owned)
}

fn spawn_label(update: &Value) -> Option<String> {
    spawn_role(update).as_deref().map(prefixed_subagent)
}

fn spawn_detail(update: &Value, role_like: Option<&str>) -> StepSubagent {
    let role = spawn_role(update).unwrap_or_default();
    let kind = input_str(update, &["TypeName", "subagent_type", "type_name", "agent_type", "agent"])
        .filter(|k| !k.eq_ignore_ascii_case("self"))
        .filter(|k| role_like.is_none_or(|r| !r.eq_ignore_ascii_case(k)))
        .filter(|k| !role.eq_ignore_ascii_case(k))
        .map(str::to_owned);
    let model =
        input_str(update, &["Model", "model"]).filter(|m| !m.eq_ignore_ascii_case("inherit")).map(str::to_owned);
    let workspace = input_str(update, &["Workspace", "workspace", "isolation"])
        .filter(|w| !w.eq_ignore_ascii_case("inherit"))
        .map(str::to_owned);
    let brief =
        input_str(update, &["Prompt", "prompt", "Message", "message", "brief", "task", "Task"]).map(str::to_owned);
    StepSubagent { role, kind, model, workspace, brief, ..StepSubagent::default() }
}

fn spawn_brief(update: &Value, role_like: Option<&str>) -> Option<String> {
    let mut meta = Vec::new();
    if let Some(model) = input_str(update, &["Model", "model"]).filter(|m| !m.eq_ignore_ascii_case("inherit")) {
        meta.push(format!("Model: {model}"));
    }
    if let Some(workspace) =
        input_str(update, &["Workspace", "workspace", "isolation"]).filter(|w| !w.eq_ignore_ascii_case("inherit"))
    {
        meta.push(format!("Workspace: {workspace}"));
    }
    if let Some(kind) = input_str(update, &["TypeName", "subagent_type", "type_name", "agent_type", "agent"])
        .filter(|k| !k.eq_ignore_ascii_case("self"))
        .filter(|k| role_like.is_none_or(|r| !r.eq_ignore_ascii_case(k)))
    {
        meta.push(format!("Type: {kind}"));
    }
    let body = input_str(update, &["Prompt", "prompt", "Message", "message", "brief", "task", "Task"]);
    match (meta.is_empty(), body) {
        (true, None) => None,
        (false, None) => Some(meta.join(" \u{00b7} ")),
        (true, Some(body)) => Some(body.to_owned()),
        (false, Some(body)) => Some(format!("{}\n\n{body}", meta.join(" \u{00b7} "))),
    }
}

fn swarm_count(update: &Value) -> Option<usize> {
    for container in [&update["rawInput"], &update["args"]] {
        if let Some(tasks) = container["tasks"].as_array()
            && tasks.len() > 1
        {
            return Some(tasks.len());
        }
        if let Some(n) = container["n"].as_u64()
            && n > 1
        {
            return usize::try_from(n).ok();
        }
    }
    None
}

fn swarm_label(update: &Value) -> Option<String> {
    let action = input_str(update, &["action", "Action"])?;
    let name = input_str(update, &["name", "Name"]);
    Some(match action {
        "add" => match (name, swarm_count(update)) {
            (Some(name), Some(n)) => format!("Swarm \u{00b7} Start {name} \u{00d7}{n}"),
            (Some(name), None) => format!("Swarm \u{00b7} Start {name}"),
            (None, Some(n)) => format!("Start {n} swarm workers"),
            (None, None) => "Start swarm worker".to_owned(),
        },
        "kill" => match name {
            Some(name) => format!("Swarm \u{00b7} Stop {name}"),
            None => "Stop swarm worker".to_owned(),
        },
        "title" => match input_str(update, &["title", "Title"]) {
            Some(title) => format!("Swarm \u{00b7} {title}"),
            None => "Name swarm".to_owned(),
        },
        "model" => match name {
            Some(name) => format!("Swarm \u{00b7} Switch model for {name}"),
            None => "Switch swarm model".to_owned(),
        },
        "models" => "List swarm models".to_owned(),
        "status" => "Check swarm status".to_owned(),
        _ => "Swarm".to_owned(),
    })
}

fn input_str_list(update: &Value, keys: &[&str]) -> Vec<String> {
    for container in [&update["rawInput"], &update["args"]] {
        for key in keys {
            if let Some(items) = container[key].as_array() {
                let ids: Vec<String> = items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                    .collect();
                if !ids.is_empty() {
                    return ids;
                }
            }
        }
    }
    Vec::new()
}

fn is_background_launch(update: &Value) -> bool {
    for container in [&update["rawInput"], &update["args"]] {
        if ["run_in_background", "runInBackground", "background"].iter().any(|key| container[key] == true) {
            return true;
        }
    }
    false
}

fn has_agent_wait_ids(update: &Value) -> bool {
    for container in [&update["rawInput"], &update["args"]] {
        if container["ids"].is_array() || container["agent_ids"].is_array() || container["receiverThreadIds"].is_array()
        {
            return true;
        }
    }
    false
}

/// Shapes a subagent / multi-agent ACP tool call into a human-readable label and optional brief.
pub(super) fn describe(update: &Value, name: &str, title: &str) -> Option<Subagent> {
    let tool = canonical_tool(name, title);
    match tool {
        "invoke_subagent" | "Agent" | "Task" | "task" | "subagent" | "dispatch_agent" | "spawn_agent"
        | "spawnAgent" | GROK_SPAWN => {
            let role_like = input_str(update, &["Role", "role", "description", "Description", "name", "Name"]);
            let async_launch =
                matches!(tool, "invoke_subagent" | "spawn_agent" | "spawnAgent") || is_background_launch(update);
            Some(Subagent {
                label: spawn_label(update),
                fallback: "Start subagent",
                brief: spawn_brief(update, role_like),
                detail: Some(spawn_detail(update, role_like)),
                is_poll: false,
                async_launch,
                close: None,
            })
        }
        "define_subagent" => {
            let label = input_str(update, &["Name", "name"]).map(|n| format!("Define subagent \u{00b7} {n}"));
            let brief = input_str(update, &["Description", "description"]).map(str::to_owned);
            Some(Subagent {
                label,
                fallback: "Define subagent",
                brief,
                detail: None,
                is_poll: false,
                async_launch: false,
                close: None,
            })
        }
        "send_message" | "SendMessage" | "send_input" | "sendInput" => {
            let recipient = input_str(update, &["Recipient", "recipient", "to", "name", "Name", "target"])
                .filter(|r| !looks_like_opaque_id(r));
            let label = recipient.map(|r| format!("Message subagent \u{00b7} {r}"));
            let brief = input_str(update, &["Message", "message", "input", "Input", "prompt"]).map(str::to_owned);
            Some(Subagent {
                label,
                fallback: "Message subagent",
                brief,
                detail: None,
                is_poll: false,
                async_launch: false,
                close: None,
            })
        }
        "resumeAgent" | "resume_agent" => Some(Subagent {
            label: Some("Resume subagent".to_owned()),
            fallback: "Resume subagent",
            brief: input_str(update, &["prompt", "Prompt"]).map(str::to_owned),
            detail: None,
            is_poll: false,
            async_launch: false,
            close: None,
        }),
        "manage_subagents" | "ListAgents" => {
            let action = input_str(update, &["Action", "action"]);
            let is_poll = tool == "ListAgents" || !matches!(action, Some("kill" | "kill_all"));
            let close = match action {
                Some("kill_all") => Some(SubagentClose::AllSubagents),
                Some("kill") => {
                    let ids = input_str_list(update, &["ConversationIds", "conversationIds", "ids", "agent_ids"]);
                    Some(if ids.is_empty() { SubagentClose::AllSubagents } else { SubagentClose::Ids(ids) })
                }
                _ => None,
            };
            let label = action.map(|action| {
                match action {
                    "kill" | "kill_all" => "Stop subagents",
                    _ => "Check on subagents",
                }
                .to_owned()
            });
            Some(Subagent {
                label,
                fallback: "Check on subagents",
                brief: None,
                detail: None,
                is_poll,
                async_launch: false,
                close,
            })
        }
        "close_agent" | "closeAgent" | "TaskStop" => {
            let mut ids = input_str_list(update, &["receiverThreadIds", "ids", "agent_ids"]);
            if ids.is_empty()
                && let Some(id) = input_str(update, &["id", "agent_id", "agentId", "task_id", "conversationId"])
            {
                ids.push(id.to_owned());
            }
            let close = Some(if ids.is_empty() { SubagentClose::AllSubagents } else { SubagentClose::Ids(ids) });
            let fallback = if tool == "TaskStop" { "Stop task" } else { "Stop subagent" };
            Some(Subagent {
                label: Some(fallback.to_owned()),
                fallback,
                brief: None,
                detail: None,
                is_poll: false,
                async_launch: false,
                close,
            })
        }
        "wait" if has_agent_wait_ids(update) => {
            let ids = input_str_list(update, &["ids", "agent_ids", "receiverThreadIds"]);
            let close = (!ids.is_empty()).then_some(SubagentClose::Ids(ids));
            Some(Subagent {
                label: Some("Wait for subagents".to_owned()),
                fallback: "Wait for subagents",
                brief: None,
                detail: None,
                is_poll: false,
                async_launch: false,
                close,
            })
        }
        "run_workflow" => {
            let label = input_str(update, &["Description", "description"]).map(|d| format!("Workflow \u{00b7} {d}"));
            Some(Subagent {
                label,
                fallback: "Run workflow",
                brief: None,
                detail: None,
                is_poll: false,
                async_launch: false,
                close: None,
            })
        }
        "swarm" => {
            let action = input_str(update, &["action", "Action"]);
            let brief = input_str(update, &["brief", "Brief"]).map(str::to_owned);
            let async_launch = action == Some("add");
            let detail = async_launch.then(|| StepSubagent {
                role: input_str(update, &["name", "Name"]).unwrap_or("worker").to_owned(),
                kind: Some("swarm".to_owned()),
                model: input_str(update, &["model", "Model"]).map(str::to_owned),
                workspace: input_str(update, &["workspace", "Workspace"])
                    .filter(|w| !w.eq_ignore_ascii_case("inherit"))
                    .map(str::to_owned),
                brief: brief.clone(),
                count: swarm_count(update).and_then(|n| u32::try_from(n).ok()),
                ..StepSubagent::default()
            });
            let close = (action == Some("kill")).then(|| {
                input_str(update, &["name", "Name"])
                    .map(|name| SubagentClose::SwarmWorker(name.to_owned()))
                    .unwrap_or(SubagentClose::AllSwarm)
            });
            Some(Subagent {
                label: swarm_label(update),
                fallback: "Swarm",
                brief,
                detail,
                is_poll: false,
                async_launch,
                close,
            })
        }
        _ => None,
    }
}

fn id_from_json(value: &Value) -> Option<String> {
    for key in ["conversationId", "agent_id", "agentId", "subagentId"] {
        if let Some(id) = value[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(id.to_owned());
        }
    }
    None
}

/// Detects an asynchronous subagent creation receipt (e.g. Antigravity's
/// `"Created At: ...\nCreated the following subagent:\n{ \"conversationId\": ... }"`, Codex's
/// `{"agent_id": "..."}` or Grok Build's `"Subagent started in background.\nsubagent_id: ..."`) and
/// returns its agent/conversation ID.
pub(in crate::agent) fn parse_spawn_receipt(output: &str) -> Option<String> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(marker) = trimmed.find("Created the following subagent") {
        let rest = &trimmed[marker..];
        let start = rest.find('{')?;
        let end = rest.rfind('}')?;
        if end > start
            && let Ok(parsed) = serde_json::from_str::<Value>(&rest[start..=end])
            && let Some(id) = id_from_json(&parsed)
        {
            return Some(id);
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("Subagent started in background.") {
        let id = rest.lines().find_map(|line| line.trim().strip_prefix("subagent_id:")).map(str::trim)?;
        return (!id.is_empty()).then(|| id.to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("Launched subagent")
        && let Some((_, tail)) = rest.split_once("conversationId=")
    {
        let id = tail.split_whitespace().next().unwrap_or_default().trim_matches(|c: char| ",;\"'".contains(c));
        if !id.is_empty() {
            return Some(id.to_owned());
        }
    }
    if trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        return id_from_json(&parsed);
    }
    None
}

/// Extracts an async subagent ID from either extracted text output or structured ACP `rawOutput`.
pub(super) fn parse_spawn_receipt_from(update: &Value, output: &str) -> Option<String> {
    if let Some(id) = parse_spawn_receipt(output) {
        return Some(id);
    }
    let raw = &update["rawOutput"];
    if let Some(id) = id_from_json(raw) {
        return Some(id);
    }
    if raw.is_object() {
        for key in ["result", "message", "content", "output", "text"] {
            if let Some(text) = raw[key].as_str()
                && let Some(id) = parse_spawn_receipt(text)
            {
                return Some(id);
            }
            if let Some(id) = id_from_json(&raw[key]) {
                return Some(id);
            }
        }
    }
    None
}

fn clean_activity(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("thinking") {
        return Some("Thinking\u{2026}".to_owned());
    }
    if let Some((_, detail)) = trimmed.split_once(": ") {
        let clean = detail.trim();
        if !clean.is_empty() {
            return Some(clean.to_owned());
        }
    }
    Some(trimmed.to_owned())
}

/// Parses `manage_subagents(list)` output into live subagent status entries.
/// Returns `Some(entries)` when the output is a recognized listing (including an empty list),
/// or `None` when the output cannot be parsed as a listing.
pub(super) fn parse_poll_output(output: &str) -> Option<Vec<PollEntry>> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let (Some(start), Some(end)) = (trimmed.find('['), trimmed.rfind(']'))
        && end > start
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&trimmed[start..=end])
    {
        let entries = items
            .into_iter()
            .filter_map(|item| {
                let id = item["conversationId"].as_str().unwrap_or_default().trim().to_owned();
                let role = item["role"].as_str().unwrap_or_default().trim().to_owned();
                if id.is_empty() && role.is_empty() {
                    return None;
                }
                let state = item["state"].as_str().unwrap_or_default().to_ascii_lowercase();
                let status = match state.as_str() {
                    "running" | "working" | "in_progress" | "pending" => StepStatus::Running,
                    "failed" | "error" => StepStatus::Failed,
                    _ => StepStatus::Done,
                };
                let activity = (status == StepStatus::Running)
                    .then(|| item["stateDetail"].as_str().and_then(clean_activity))
                    .flatten();
                Some(PollEntry { id, role, status, activity })
            })
            .collect();
        return Some(entries);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("0 active subagent") || lower.contains("no active subagent") {
        return Some(Vec::new());
    }
    None
}

fn strip_trailing_parenthesized_command(message: &str, command: &str) -> String {
    let trimmed = message.trim();
    if let Some(prefix) = trimmed
        .strip_suffix(')')
        .map(str::trim_end)
        .and_then(|s| s.strip_suffix(command))
        .map(str::trim_end)
        .and_then(|s| s.strip_suffix('('))
    {
        let head = prefix.trim_end();
        if !head.is_empty() {
            return head.to_owned();
        }
    }
    trimmed.to_owned()
}

fn task_stop_receipt_from_value(value: &Value) -> Option<TaskStopReceipt> {
    let obj = value.as_object()?;
    let str_field = |key: &str| obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
    let task_id = str_field("task_id");
    let task_type = str_field("task_type");
    let command = str_field("command");
    let message = str_field("message");
    if task_id.is_none() && task_type.is_none() && command.is_none() {
        return None;
    }
    let kind = match task_type.map(str::to_ascii_lowercase).as_deref() {
        Some(t) if t.contains("agent") || t.contains("teammate") => TaskStopKind::Subagent,
        Some("local_bash" | "bash" | "shell" | "local_shell" | "command" | "powershell") => TaskStopKind::Command,
        None if command.is_some() => TaskStopKind::Command,
        _ => TaskStopKind::Other,
    };
    let label = match kind {
        TaskStopKind::Subagent => "Stop subagent",
        TaskStopKind::Command => "Stop background command",
        TaskStopKind::Other => "Stop task",
    };
    let summary = match (message, command) {
        (Some(msg), Some(cmd)) if kind == TaskStopKind::Command => strip_trailing_parenthesized_command(msg, cmd),
        (Some(msg), _) => msg.to_owned(),
        (None, _) => match task_id {
            Some(id) => format!("Stopped task: {id}"),
            None => "Stopped task".to_owned(),
        },
    };
    let (command, output) = match kind {
        TaskStopKind::Command => (command.map(str::to_owned), summary),
        TaskStopKind::Subagent | TaskStopKind::Other => (None, summary),
    };
    Some(TaskStopReceipt { kind, label, command, output })
}

/// Parses a structured `TaskStop` JSON receipt (either from `rawOutput` or serialized text output),
/// deduplicating the repeated command inside `message` and classifying shell vs. subagent tasks.
pub(super) fn parse_task_stop_receipt(update: &Value, output: &str) -> Option<TaskStopReceipt> {
    if let Some(receipt) = task_stop_receipt_from_value(&update["rawOutput"]) {
        return Some(receipt);
    }
    let trimmed = output.trim();
    if trimmed.starts_with('{')
        && trimmed.ends_with('}')
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        return task_stop_receipt_from_value(&parsed);
    }
    None
}

/// Human-readable title for a subagent tool call (used by permission approval cards).
pub(super) fn title(call: &Value) -> Option<String> {
    let name = tool_name(call).unwrap_or_default();
    let raw_title = call["title"].as_str().unwrap_or_default();
    let sub = describe(call, name, raw_title)?;
    Some(sub.label.unwrap_or_else(|| sub.fallback.to_owned()))
}
