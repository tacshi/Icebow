//! What Qwen Code tells of its subagents, said as the updates an ACP v2 agent tells of its own with. It
//! tells of everything in its one session: what a subagent does is marked with the call that started
//! it, which stands for the session of that subagent here.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::told::{self, Held, Told};

#[derive(Default)]
pub(super) struct Subagents {
    /// The calls that are to start one and have not said what it is to do.
    launches: Held,
    /// By the call that started each.
    started: HashMap<String, Started>,
}

struct Started {
    /// The subagent that started it, or none for the agent itself.
    by: Option<String>,
    /// Whether the one that started it goes on only once it ends.
    waited_for: bool,
}

impl Subagents {
    /// What there is to hear in place of `update`, when it is of a subagent.
    pub(super) fn hear(&mut self, update: &Value) -> Option<Vec<Told>> {
        let meta = &update["_meta"];
        let by = meta["parentToolCallId"].as_str().filter(|by| update["toolCallId"] != *by);
        if let Some(told) = self.background_end(update).or_else(|| self.launch(by, update)) {
            return Some(told);
        }
        by.map(|by| vec![Told::new(Some(by), update.clone())])
    }

    /// The subagents that ended with the turn that waited for them, which was cut short.
    pub(super) fn turn_over(&mut self) -> Vec<Told> {
        let waited: Vec<String> = self.started.keys().filter(|id| self.turn_waits_for(id)).cloned().collect();
        waited.iter().flat_map(|id| self.ended(id, told::idle("cancelled", None))).collect()
    }

    fn turn_waits_for(&self, id: &str) -> bool {
        self.started
            .get(id)
            .is_some_and(|started| started.waited_for && started.by.as_deref().is_none_or(|by| self.turn_waits_for(by)))
    }

    /// A subagent in the background ends in words of the agent's own, said twice.
    fn background_end(&mut self, update: &Value) -> Option<Vec<Told>> {
        let task = &update["_meta"]["backgroundTask"];
        let id = task["toolUseId"].as_str().filter(|id| self.started.contains_key(*id))?;
        let state = match task["status"].as_str()? {
            "completed" => told::idle("end_turn", None),
            "cancelled" => told::idle("cancelled", None),
            _ => told::idle("error", update["content"]["text"].as_str()),
        };
        Some(self.ended(id, state).into_iter().collect())
    }

    /// What `update` of a call that starts a subagent comes to, made by the subagent `by` or by the agent.
    fn launch(&mut self, by: Option<&str>, update: &Value) -> Option<Vec<Told>> {
        let id = update["toolCallId"].as_str()?;
        let mut told = Vec::new();
        if !self.started.contains_key(id) {
            let call = self.launches.hold(update, |call| call["_meta"]["toolName"] == "agent")?;
            let given = call["rawInput"].clone();
            let task = given["prompt"].as_str();
            if task.is_none() && told::ending(update).is_none() {
                return Some(Vec::new());
            }
            let call = self.launches.release(id)?;
            let Some(task) = task else { return Some(vec![Told::new(by, call)]) };
            self.started.insert(id.to_owned(), Started { by: by.map(str::to_owned), waited_for: true });
            let begun = told::subagent(id, &given["description"], &given["subagent_type"], told::running());
            told.extend([told::asked(id, task), begun].map(|update| Told::new(by, update)));
        }
        let Some(ending) = told::ending(update) else { return Some(told) };
        let answer = told::words(&update["content"]);
        let state = match (update["rawOutput"]["status"].as_str(), ending) {
            (Some("background"), _) => {
                self.started.get_mut(id)?.waited_for = false;
                return Some(told);
            }
            (Some("cancelled"), _) => told::idle("cancelled", None),
            _ if update["_meta"]["wasCancelled"] == true => told::idle("cancelled", None),
            (Some("failed"), _) | (_, "failed") => told::idle("error", answer.as_deref()),
            _ => {
                told.extend(answer.map(|answer| Told::new(by, told::answered(id, &answer))));
                told::idle("end_turn", None)
            }
        };
        told.extend(self.ended(id, state));
        Some(told)
    }

    fn ended(&mut self, id: &str, state: Value) -> Option<Told> {
        let started = self.started.get_mut(id)?;
        started.waited_for = false;
        Some(Told::new(started.by.as_deref(), told::subagent(id, &json!(null), &json!(null), state)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(kind: &str, id: &str, by: Option<&str>, rest: Value) -> Value {
        let mut update = json!({ "sessionUpdate": kind, "toolCallId": id, "_meta": { "toolName": "agent" } });
        if let Some(by) = by {
            update["_meta"]["parentToolCallId"] = json!(by);
        }
        update.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        update
    }

    fn launch(subagents: &mut Subagents, id: &str, by: Option<&str>) -> Vec<Told> {
        let preparing = call("tool_call", id, by, json!({ "title": "Agent", "status": "pending", "rawInput": {} }));
        assert_eq!(subagents.hear(&preparing), Some(Vec::new()));
        let given = json!({ "description": "Count tides", "prompt": "Count them.", "subagent_type": "explore" });
        let begun = json!({ "title": "Agent: Count tides", "status": "pending", "rawInput": given });
        subagents.hear(&call("tool_call_update", id, by, begun)).unwrap()
    }

    fn end(id: &str, by: Option<&str>, status: &str, ran: &str) -> Value {
        let said = json!([{ "type": "content", "content": { "type": "text", "text": "Three tides." } }]);
        let ran = json!({ "type": "task_execution", "status": ran });
        call("tool_call_update", id, by, json!({ "status": status, "content": said, "rawOutput": ran }))
    }

    fn state(told: &Told) -> (&Value, &Value) {
        (&told.update["sessionId"], &told.update["state"]["stopReason"])
    }

    #[test]
    fn a_subagent_is_told_of_by_the_call_that_starts_it_from_what_it_is_asked_to_its_answer() {
        let mut subagents = Subagents::default();
        let begun = launch(&mut subagents, "c1", None);
        assert_eq!((&begun[0].of, &begun[0].update["content"][0]["text"]), (&None, &json!("Count them.")));
        assert_eq!(
            (&begun[1].update["title"], &begun[1].update["description"]),
            (&json!("Count tides"), &json!("explore"))
        );
        let echo = call("tool_call_update", "c1", None, json!({ "status": "in_progress", "content": [] }));
        assert_eq!(subagents.hear(&echo), Some(Vec::new()));
        let ended = subagents.hear(&end("c1", None, "completed", "completed")).unwrap();
        assert_eq!(
            (&ended[0].update["senderSessionId"], &ended[0].update["content"][0]["text"]),
            (&json!("c1"), &json!("Three tides."))
        );
        assert_eq!(state(&ended[1]), (&json!("c1"), &json!("end_turn")));
        assert!(subagents.turn_over().is_empty());
    }

    #[test]
    fn what_a_subagent_does_is_told_in_its_session_and_so_are_those_it_starts() {
        let mut subagents = Subagents::default();
        launch(&mut subagents, "c1", None);
        let said = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Counting." },
            "_meta": { "parentToolCallId": "c1", "subagentType": "explore" } });
        assert_eq!(subagents.hear(&said), Some(vec![Told::new(Some("c1"), said.clone())]));
        assert!(launch(&mut subagents, "c2", Some("c1")).iter().all(|told| told.of.as_deref() == Some("c1")));
        let own = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done." } });
        assert_eq!(subagents.hear(&own), None);
    }

    #[test]
    fn one_that_failed_or_was_cancelled_says_so_and_one_that_never_began_is_shown_as_its_call() {
        let mut subagents = Subagents::default();
        for (status, ran, reason) in
            [("failed", "failed", "error"), ("completed", "failed", "error"), ("failed", "cancelled", "cancelled")]
        {
            let id = format!("{status}:{ran}");
            launch(&mut subagents, &id, None);
            let ended = subagents.hear(&end(&id, None, status, ran)).unwrap();
            assert_eq!(state(&ended[0]), (&json!(id), &json!(reason)));
        }
        let preparing = call("tool_call", "c9", None, json!({ "title": "Agent", "status": "pending", "rawInput": {} }));
        subagents.hear(&preparing);
        let never = subagents.hear(&call("tool_call_update", "c9", None, json!({ "status": "failed" }))).unwrap();
        assert_eq!((&never[0].update["title"], &never[0].update["status"]), (&json!("Agent"), &json!("failed")));
    }

    #[test]
    fn one_in_the_background_goes_on_after_its_call_and_the_turn_until_the_agent_says_it_ended() {
        let mut subagents = Subagents::default();
        launch(&mut subagents, "waited", None);
        launch(&mut subagents, "left", None);
        launch(&mut subagents, "nested", Some("left"));
        assert_eq!(subagents.hear(&end("left", None, "completed", "background")), Some(Vec::new()));
        let over = subagents.turn_over();
        assert_eq!(over.iter().map(state).collect::<Vec<_>>(), [(&json!("waited"), &json!("cancelled"))]);
        let notice = |id: &str| {
            let task = json!({ "taskId": "t1", "kind": "agent", "status": "completed", "toolUseId": id });
            json!({ "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Background agent \"Count tides\" completed." },
                "_meta": { "source": "background_task_completed", "backgroundTask": task } })
        };
        let ended = subagents.hear(&notice("left")).unwrap();
        assert_eq!(state(&ended[0]), (&json!("left"), &json!("end_turn")));
        assert_eq!(subagents.hear(&notice("other")), None, "a command's end is the agent's to tell");
    }
}
