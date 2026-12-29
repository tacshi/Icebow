//! What there is to hear in place of what an agent tells in a way of its own: updates in the words
//! ACP v2 has for subagents, for [`super::super::subagents`] to follow.

use std::collections::HashMap;

use serde_json::{Value, json};

/// An update, and the session of the subagent it is told in, or none for the agent's own.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::agent::acp) struct Told {
    pub(in crate::agent::acp) of: Option<String>,
    pub(in crate::agent::acp) update: Value,
}

impl Told {
    pub(super) fn new(of: Option<&str>, update: Value) -> Self {
        Self { of: of.map(str::to_owned), update }
    }
}

/// The subagent of `session` is `state`, and goes by `title` and `role`: null says nothing new of either.
pub(super) fn subagent(session: &str, title: &Value, role: &Value, state: Value) -> Value {
    json!({ "sessionUpdate": "subagent_update", "sessionId": session, "title": title, "description": role,
        "state": state })
}

pub(super) fn running() -> Value {
    json!({ "state": "running" })
}

/// At rest because of `reason`, with what went wrong if anything did.
pub(super) fn idle(reason: &str, why: Option<&str>) -> Value {
    let error = why.map(|why| json!({ "message": why }));
    json!({ "state": "idle", "stopReason": reason, "error": error })
}

/// The subagent of `session` is asked to do `task`.
pub(super) fn asked(session: &str, task: &str) -> Value {
    let content = json!([{ "type": "text", "text": task }]);
    json!({ "sessionUpdate": "session_message", "recipientSessionId": session, "content": content })
}

/// The subagent of `session` answers the one that started it.
pub(super) fn answered(session: &str, answer: &str) -> Value {
    let content = json!([{ "type": "text", "text": answer }]);
    json!({ "sessionUpdate": "session_message", "senderSessionId": session, "content": content })
}

/// Calls kept from being shown while a subagent they start may be shown in their place.
#[derive(Default)]
pub(super) struct Held {
    calls: HashMap<String, Value>,
}

impl Held {
    /// Keeps `update` back when it is of a call that is, or that `starts` a subagent, and gives all that
    /// was told of that call so far as one.
    pub(super) fn hold(&mut self, update: &Value, starts: impl FnOnce(&Value) -> bool) -> Option<&Value> {
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return None;
        }
        let id = update["toolCallId"].as_str()?;
        if !self.calls.contains_key(id) && !starts(update) {
            return None;
        }
        let call = self.calls.entry(id.to_owned()).or_insert_with(|| json!({}));
        for (key, said) in update.as_object()? {
            let says = match said {
                Value::Null => false,
                Value::Object(input) if key == "rawInput" => !input.is_empty(),
                _ => true,
            };
            if says {
                call[key] = said.clone();
            }
        }
        call["sessionUpdate"] = json!("tool_call");
        Some(call)
    }

    /// The call `id` as all that was told of it, which is no longer kept back.
    pub(super) fn release(&mut self, id: &str) -> Option<Value> {
        self.calls.remove(id)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }
}

/// How the call that `update` is of ended, if it did.
pub(super) fn ending(update: &Value) -> Option<&str> {
    update["status"].as_str().filter(|status| matches!(*status, "completed" | "failed"))
}

/// The words among `content` of a call or a message.
pub(in crate::agent::acp) fn words(content: &Value) -> Option<String> {
    let parts = content.as_array()?.iter();
    let texts: Vec<&str> =
        parts.filter_map(|part| part["text"].as_str().or_else(|| part["content"]["text"].as_str())).collect();
    Some(texts.join("\n").trim().to_owned()).filter(|words| !words.is_empty())
}
