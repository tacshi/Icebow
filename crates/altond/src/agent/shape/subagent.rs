//! Shaping subagent and multi-agent tool calls across ACP providers (Antigravity, Claude Code,
//! Codex) into readable timeline labels and expandable prompt/brief details.

use serde_json::Value;

pub(super) struct Subagent {
    pub(super) label: Option<String>,
    pub(super) fallback: &'static str,
    pub(super) brief: Option<String>,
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

fn spawn_label(update: &Value) -> Option<String> {
    let primary = input_str(update, &["Role", "role", "description", "Description", "name", "Name"])
        .or_else(|| {
            input_str(update, &["subagent_type", "TypeName", "type_name", "agent_type"])
                .filter(|kind| !kind.eq_ignore_ascii_case("self"))
        })
        .or_else(|| {
            input_str(update, &["Prompt", "prompt", "message", "Message", "task", "Task"]).and_then(first_line)
        });
    primary.map(prefixed_subagent)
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
    if let Some(kind) = input_str(update, &["TypeName", "subagent_type", "type_name", "agent_type"])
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

fn has_agent_wait_ids(update: &Value) -> bool {
    for container in [&update["rawInput"], &update["args"]] {
        if container["ids"].is_array() || container["agent_ids"].is_array() {
            return true;
        }
    }
    false
}

/// Shapes a subagent / multi-agent ACP tool call into a human-readable label and optional brief.
pub(super) fn describe(update: &Value, name: &str, title: &str) -> Option<Subagent> {
    match canonical_tool(name, title) {
        "invoke_subagent" | "Agent" | "Task" | "dispatch_agent" | "spawn_agent" => {
            let role_like = input_str(update, &["Role", "role", "description", "Description", "name", "Name"]);
            Some(Subagent {
                label: spawn_label(update),
                fallback: "Start subagent",
                brief: spawn_brief(update, role_like),
            })
        }
        "define_subagent" => {
            let label = input_str(update, &["Name", "name"]).map(|n| format!("Define subagent \u{00b7} {n}"));
            let brief = input_str(update, &["Description", "description"]).map(str::to_owned);
            Some(Subagent { label, fallback: "Define subagent", brief })
        }
        "send_message" | "send_input" => {
            let recipient = input_str(update, &["Recipient", "recipient", "name", "Name", "target"])
                .filter(|r| !looks_like_opaque_id(r));
            let label = recipient.map(|r| format!("Message subagent \u{00b7} {r}"));
            let brief = input_str(update, &["Message", "message", "input", "Input"]).map(str::to_owned);
            Some(Subagent { label, fallback: "Message subagent", brief })
        }
        "manage_subagents" => {
            let label = input_str(update, &["Action", "action"]).map(|action| {
                match action {
                    "kill" | "kill_all" => "Stop subagents",
                    _ => "Check on subagents",
                }
                .to_owned()
            });
            Some(Subagent { label, fallback: "Check on subagents", brief: None })
        }
        "close_agent" => {
            Some(Subagent { label: Some("Stop subagent".to_owned()), fallback: "Stop subagent", brief: None })
        }
        "wait" if has_agent_wait_ids(update) => {
            Some(Subagent { label: Some("Wait for subagents".to_owned()), fallback: "Wait for subagents", brief: None })
        }
        "run_workflow" => {
            let label = input_str(update, &["Description", "description"]).map(|d| format!("Workflow \u{00b7} {d}"));
            Some(Subagent { label, fallback: "Run workflow", brief: None })
        }
        "swarm" => {
            let brief = input_str(update, &["brief", "Brief"]).map(str::to_owned);
            Some(Subagent { label: swarm_label(update), fallback: "Swarm", brief })
        }
        _ => None,
    }
}

/// Human-readable title for a subagent tool call (used by permission approval cards).
pub(super) fn title(call: &Value) -> Option<String> {
    let name = call["name"].as_str().or_else(|| call["_meta"]["claudeCode"]["toolName"].as_str()).unwrap_or_default();
    let raw_title = call["title"].as_str().unwrap_or_default();
    let sub = describe(call, name, raw_title)?;
    Some(sub.label.unwrap_or_else(|| sub.fallback.to_owned()))
}
