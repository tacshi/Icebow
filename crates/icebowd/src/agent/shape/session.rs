//! Parsing ACP session-level payloads: slash commands, config options (and legacy modes/models),
//! session titles, replay cursors, prompt suggestions, compaction summaries, and context usage.

use std::collections::HashMap;

use icebow_proto::{AgentCommand, AgentOption, ContextUsage, OptionChoice, Point};
use serde_json::Value;

pub(super) const LONGEST_NAME: usize = 80;

pub(in crate::agent) fn commands(said: &Value) -> Vec<AgentCommand> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let command = |offered: &Value| {
        let name = text(&offered["name"]);
        let name = name.trim_start_matches('/').to_owned();
        (!name.is_empty()).then(|| AgentCommand {
            name,
            about: text(&offered["description"]),
            hint: text(&offered["input"]["hint"]),
        })
    };
    said["availableCommands"].as_array().map(|all| all.iter().filter_map(command).collect()).unwrap_or_default()
}

pub(in crate::agent) fn is_mode_option(options: &[AgentOption], id: &str) -> bool {
    options.iter().find(|option| option.id == id).map_or_else(
        || id.eq_ignore_ascii_case("mode"),
        |option| option.id == "mode" || option.category.eq_ignore_ascii_case("mode"),
    )
}

pub(in crate::agent) fn is_model_option(options: &[AgentOption], id: &str) -> bool {
    options.iter().find(|option| option.id == id).map_or_else(
        || id.eq_ignore_ascii_case("model"),
        |option| option.id == "model" || option.category.eq_ignore_ascii_case("model"),
    )
}

pub(in crate::agent) fn options(said: &Value) -> Vec<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let choice = |offered: &Value| {
        let value = offered["value"].as_str()?.to_owned();
        Some(OptionChoice { name: text(&offered["name"]), about: text(&offered["description"]), value })
    };
    let option = |declared: &Value| {
        if declared["type"].as_str().is_some_and(|kind| kind != "select") {
            return None;
        }
        let listed = declared["options"].as_array()?;
        let choices: Vec<OptionChoice> = listed
            .iter()
            .flat_map(|entry| match entry["options"].as_array() {
                Some(group) => group.iter().filter_map(choice).collect::<Vec<_>>(),
                None => choice(entry).into_iter().collect(),
            })
            .collect();
        let id =
            declared["id"].as_str().or_else(|| declared["configId"].as_str()).filter(|id| !id.is_empty())?.to_owned();
        (!choices.is_empty()).then(|| {
            let mut opt = AgentOption {
                id,
                name: text(&declared["name"]),
                about: text(&declared["description"]),
                category: text(&declared["category"]),
                choices,
                current: text(&declared["currentValue"]),
                chosen: String::new(),
            };
            opt.normalize_effort_names();
            opt
        })
    };
    let mut all: Vec<AgentOption> =
        said["configOptions"].as_array().map(Vec::as_slice).unwrap_or_default().iter().filter_map(option).collect();
    let has_category = |all: &[AgentOption], kind: &str| {
        all.iter().any(|opt| opt.id.eq_ignore_ascii_case(kind) || opt.category.eq_ignore_ascii_case(kind))
    };
    if !has_category(&all, "model")
        && let Some(models) = legacy_models(&said["models"])
    {
        all.push(models);
    }
    if !has_category(&all, "mode")
        && let Some(modes) = legacy_modes(&said["modes"])
    {
        all.push(modes);
    }
    all
}

/// Whether `said` fell back to legacy ACP v1 `modes` / `models` blocks (rather than `configOptions`),
/// so the client knows whether to use `session/set_mode` / `session/set_model`.
pub(in crate::agent) fn legacy_option_kinds(said: &Value) -> (bool, bool) {
    let config = said["configOptions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let has_config = |kind: &str| {
        config.iter().any(|declared| {
            declared["id"]
                .as_str()
                .or_else(|| declared["configId"].as_str())
                .is_some_and(|id| id.eq_ignore_ascii_case(kind))
                || declared["category"].as_str().is_some_and(|cat| cat.eq_ignore_ascii_case(kind))
        })
    };
    let modes = !has_config("mode") && legacy_modes(&said["modes"]).is_some();
    let models = !has_config("model") && legacy_models(&said["models"]).is_some();
    (modes, models)
}

fn legacy_modes(modes: &Value) -> Option<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let available = modes["availableModes"].as_array()?;
    let choices: Vec<OptionChoice> = available
        .iter()
        .filter_map(|entry| {
            let value = entry["id"].as_str().or_else(|| entry["value"].as_str())?.trim();
            (!value.is_empty()).then(|| OptionChoice {
                name: Some(text(&entry["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| value.to_owned()),
                about: text(&entry["description"]),
                value: value.to_owned(),
            })
        })
        .collect();
    (!choices.is_empty()).then(|| AgentOption {
        id: "mode".to_owned(),
        name: "Mode".to_owned(),
        about: String::new(),
        category: "mode".to_owned(),
        choices,
        current: text(&modes["currentModeId"]),
        chosen: String::new(),
    })
}

fn legacy_models(models: &Value) -> Option<AgentOption> {
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    let available = models["availableModels"].as_array()?;
    let choices: Vec<OptionChoice> = available
        .iter()
        .filter_map(|entry| {
            let value =
                entry["modelId"].as_str().or_else(|| entry["id"].as_str()).or_else(|| entry["value"].as_str())?.trim();
            (!value.is_empty()).then(|| OptionChoice {
                name: Some(text(&entry["name"])).filter(|n| !n.is_empty()).unwrap_or_else(|| value.to_owned()),
                about: text(&entry["description"]),
                value: value.to_owned(),
            })
        })
        .collect();
    (!choices.is_empty()).then(|| AgentOption {
        id: "model".to_owned(),
        name: "Model".to_owned(),
        about: String::new(),
        category: "model".to_owned(),
        choices,
        current: text(&models["currentModelId"]),
        chosen: String::new(),
    })
}

/// The active mode id carried by a `current_mode_update` session notification.
pub(in crate::agent) fn current_mode_update(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "current_mode_update" {
        return None;
    }
    let id = update["currentModeId"].as_str().or_else(|| update["modeId"].as_str())?.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

pub(in crate::agent) fn session_name(update: &Value) -> Option<String> {
    if update["sessionUpdate"] != "session_info_update" {
        return None;
    }
    let words: Vec<&str> = update["title"].as_str()?.split_whitespace().collect();
    let name = words.join(" ");
    let name = name.trim_matches(|letter: char| matches!(letter, '"' | '\u{201c}' | '\u{201d}' | '.')).trim();
    match name.char_indices().nth(LONGEST_NAME) {
        _ if name.is_empty() => None,
        Some((cut, _)) => Some(format!("{}\u{2026}", name[..cut].trim_end())),
        None => Some(name.to_owned()),
    }
}

pub(in crate::agent) fn point(update: &Value) -> Option<Point> {
    if update["sessionUpdate"] != "cursor_update" {
        return None;
    }
    let cursor = update["cursorId"].as_str().filter(|cursor| !cursor.is_empty())?;
    let can = &update["capabilities"];
    let point = Point { cursor: cursor.to_owned(), fork: can["fork"].is_object(), rewind: can["rewind"].is_object() };
    (point.fork || point.rewind).then_some(point)
}

fn before_said(update: &Value) -> Option<&str> {
    let anchor = &update["anchor"];
    (anchor["type"] == "user_message" && anchor["position"] == "before").then(|| anchor["messageId"].as_str())?
}

#[derive(Default)]
pub(in crate::agent) struct Replay {
    said: Vec<(String, String)>,
    points: HashMap<String, Point>,
}

impl Replay {
    pub(in crate::agent) fn hear(&mut self, update: &Value) {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if matches!(kind, "user_message_chunk" | "user_message")
            && let Some(id) = update["messageId"].as_str().filter(|id| !id.is_empty())
        {
            let text = super::content_text(&update["content"]);
            if !text.is_empty() {
                match self.said.iter_mut().find(|(known, _)| known == id) {
                    Some((_, said)) if kind == "user_message" => *said = text,
                    Some((_, said)) => said.push_str(&text),
                    None => self.said.push((id.to_owned(), text)),
                }
            }
        }
        if let (Some(point), Some(id)) = (point(update), before_said(update)) {
            self.points.insert(id.to_owned(), point);
        }
    }

    pub(in crate::agent) fn points(mut self, unsaid: &str) -> Vec<(String, Point)> {
        let said = self.said.into_iter().filter(|(_, text)| text.trim() != unsaid);
        said.filter_map(|(id, text)| Some((text, self.points.remove(&id)?))).collect()
    }
}

pub(in crate::agent) fn predicted(update: &Value) -> Option<Option<String>> {
    // Codex ACP publishes plain-text suggestions alongside other session metadata.
    if update["sessionUpdate"] == "session_info_update" {
        let suggestions = update["_meta"]["promptSuggestions"]["suggestions"].as_array()?;
        let Some(first) = suggestions.first() else { return Some(None) };
        let text = first["text"].as_str()?.trim();
        return Some((!text.is_empty()).then(|| text.to_owned()));
    }
    if update["sessionUpdate"] != "prompt_suggestions_update" {
        return None;
    }
    let first = update["suggestions"].as_array().and_then(|all| all.first());
    let text = first.and_then(|first| first["prompt"].as_array()).map(|blocks| {
        blocks.iter().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join(" ").trim().to_owned()
    });
    Some(text.filter(|text| !text.is_empty()))
}

pub(super) fn compaction_id(update: &Value) -> String {
    update["compactionId"].as_str().map(str::trim).filter(|id| !id.is_empty()).unwrap_or("compact").to_owned()
}

pub(in crate::agent) fn extract_compaction_summary(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.trim().to_owned();
    }
    let Some(blocks) = value.as_array() else { return String::new() };
    let mut parts = Vec::new();
    for block in blocks {
        if let Some(text) = block["text"].as_str().or_else(|| block["content"]["text"].as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    parts.join("\n\n")
}

fn parse_usage_object(obj: &Value, updated_ms: u64) -> Option<ContextUsage> {
    let used = obj["used"].as_u64().or_else(|| obj["usedTokens"].as_u64())?;
    let size = obj["size"].as_u64().or_else(|| obj["contextWindow"].as_u64()).unwrap_or(0);
    let (cost_micro, currency) = if let Some(cost) = obj["cost"].as_object() {
        let micro = cost
            .get("amount")
            .and_then(Value::as_f64)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .map(|amount| (amount * 1_000_000.0).round() as u64);
        let cur =
            cost.get("currency").and_then(Value::as_str).map(str::trim).filter(|c| !c.is_empty()).map(str::to_owned);
        (micro, cur)
    } else {
        (None, None)
    };
    Some(ContextUsage { used, size, cost_micro, currency, updated_ms })
}

/// Extracts real-time context window utilization from an ACP `usage_update` session notification.
pub(in crate::agent) fn context_usage(update: &Value, updated_ms: u64) -> Option<ContextUsage> {
    if update["sessionUpdate"] != "usage_update" {
        return None;
    }
    parse_usage_object(update, updated_ms)
}

/// Extracts context window utilization from a `session/prompt` or `session/compact` result when it
/// carries explicit context `used` (and optional `size`) fields.
pub(in crate::agent) fn prompt_usage(ended: &Value, updated_ms: u64) -> Option<ContextUsage> {
    parse_usage_object(&ended["usage"], updated_ms)
}
