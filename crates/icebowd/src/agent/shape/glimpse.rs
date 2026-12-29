//! What goes on in a session that is not the one shown, such as a subagent's: a line for each thing
//! done there, worded as the timeline would word it, and the last that was said.

use std::collections::HashMap;

use serde_json::Value;

use super::{Shown, Turn};

#[derive(Default)]
pub(in crate::agent) struct Glimpse {
    turn: Turn,
    /// How each call reads so far, until its line is given.
    calls: HashMap<String, Option<String>>,
}

impl Glimpse {
    /// What `update` says is done now, when that is something new. A call is worth one line, given
    /// once its input is known: it is often announced by its tool alone, and what is added to its
    /// words when it ends, such as how many lines it changed, is nothing new done.
    pub(in crate::agent) fn doing(&mut self, update: &Value) -> Option<String> {
        let line = self.turn.shown(update).into_iter().rev().find_map(|shown| match shown {
            Shown::Step { text, .. } => Some(text),
            _ => None,
        });
        let Some(call) = update["toolCallId"].as_str() else { return line };
        let held = self.calls.entry(call.to_owned()).or_insert_with(|| Some(String::new()));
        let reads = held.as_mut()?;
        if let Some(line) = line {
            *reads = line;
        }
        let known = matches!(update["status"].as_str(), Some("in_progress" | "completed" | "failed"))
            || update["rawInput"].as_object().is_some_and(|input| !input.is_empty());
        if known && !reads.is_empty() { held.take() } else { None }
    }

    /// What was said since the last thing done, which is the answer once the work ends.
    pub(in crate::agent) fn said(&self) -> Option<String> {
        Some(self.turn.message().trim().to_owned()).filter(|said| !said.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_call_is_one_line_given_once_its_input_is_known() {
        let mut glimpse = Glimpse::default();
        let call = |rest: Value| {
            let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1" });
            update.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
            update
        };
        let announced = call(json!({ "title": "Edit", "kind": "edit", "status": "pending", "rawInput": {} }));
        assert_eq!(glimpse.doing(&announced), None);
        let named = call(json!({ "title": "Edit tides.rs", "rawInput": { "file_path": "tides.rs" } }));
        assert_eq!(glimpse.doing(&named).as_deref(), Some("Edit tides.rs"));
        let ended = call(json!({ "status": "completed", "content": [
            { "type": "diff", "path": "tides.rs", "oldText": "low\n", "newText": "high\n" }
        ] }));
        assert_eq!(glimpse.doing(&ended), None);
    }

    #[test]
    fn what_was_said_is_the_words_since_the_last_thing_done() {
        let mut glimpse = Glimpse::default();
        let say = |id: &str, text: &str| json!({ "sessionUpdate": "agent_message_chunk", "messageId": id, "content": { "type": "text", "text": text } });
        assert_eq!(glimpse.said(), None);
        glimpse.doing(&say("m1", "I'll read the tables."));
        let read = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "kind": "read",
            "title": "Read tides.csv", "status": "in_progress", "rawInput": { "file_path": "tides.csv" } });
        assert_eq!(glimpse.doing(&read).as_deref(), Some("Read tides.csv"));
        glimpse.doing(&say("m2", "High water is "));
        glimpse.doing(&say("m2", "at noon."));
        assert_eq!(glimpse.said().as_deref(), Some("High water is at noon."));
    }
}
