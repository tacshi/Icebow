//! What OpenCode tells of its subagents beside ACP v1 to a client that asks for it, said as the updates
//! an ACP v2 agent tells of its own with.

use serde_json::{Value, json};

use super::told::{self, Held, Told};

/// How OpenCode tells what a subagent does.
const TELLS: &str = "opencode/session/child_update";
const CHILD: &str = "opencode/child-session";

/// OpenCode shows each call that starts a subagent beside the session of that subagent.
#[derive(Default)]
pub(super) struct Subagents {
    launches: Held,
}

impl Subagents {
    /// What there is to hear when `method` tells `params`, if that is of a subagent.
    pub(super) fn beside(&mut self, method: &str, params: &Value) -> Vec<Told> {
        let Some(child) = params["childSessionId"].as_str().filter(|_| method == TELLS) else { return Vec::new() };
        let parent = params["parentSessionId"].as_str().filter(|parent| params["rootSessionId"] != *parent);
        let announced = |state| Told::new(parent, told::subagent(child, &params["title"], &Value::Null, state));
        if params["type"] == "update" {
            let update = in_its_own_words(&params["update"], &params["title"]);
            let shown = self.hear(Some(child), &update).unwrap_or_else(|| vec![Told::new(Some(child), update)]);
            return std::iter::once(announced(Value::Null)).chain(shown).collect();
        }
        let state = match params["status"].as_str() {
            Some("created") => Value::Null,
            Some("running") => told::running(),
            Some("completed") => told::idle("end_turn", None),
            Some("interrupted") => told::idle("cancelled", None),
            Some("failed") => told::idle("error", params["error"]["message"].as_str()),
            _ => return Vec::new(),
        };
        vec![announced(state)]
    }

    /// What there is to hear in place of `update`, told in the session of the subagent `of` or in the
    /// agent's own, when it is of a call that starts a subagent: once it has, what the subagent is asked
    /// to do and as which agent. A call that starts none is shown as it is.
    pub(super) fn hear(&mut self, of: Option<&str>, update: &Value) -> Option<Vec<Told>> {
        let starts = |call: &Value| {
            let named = |name: &Value| matches!(name.as_str(), Some("subagent" | "task"));
            named(&call["name"]) || named(&call["title"])
        };
        self.launches.hold(update, starts)?;
        if told::ending(update).is_none() {
            return Some(Vec::new());
        }
        let call = self.launches.release(update["toolCallId"].as_str()?)?;
        let started = &call["rawOutput"]["metadata"];
        let child = started["sessionID"].as_str().or_else(|| started["sessionId"].as_str());
        let Some(child) = child.filter(|_| update["status"] == "completed") else {
            return Some(vec![Told::new(of, call)]);
        };
        let given = &call["rawInput"];
        let role = if given["agent"].is_string() { &given["agent"] } else { &given["subagent_type"] };
        let asked = given["prompt"].as_str().map(|task| told::asked(child, task));
        let announced = told::subagent(child, &Value::Null, role, Value::Null);
        Some(asked.into_iter().chain([announced]).map(|update| Told::new(of, update)).collect())
    }
}

/// `update` of a subagent as its own session would have it: OpenCode puts the subagent's name before
/// what each call is titled.
fn in_its_own_words(update: &Value, name: &Value) -> Value {
    let mut update = update.clone();
    let title = update["title"].as_str().zip(name.as_str());
    if let Some(title) = title.and_then(|(title, name)| title.strip_prefix(name)?.strip_prefix(": ")) {
        update["title"] = json!(title);
    }
    if let Some(meta) = update["_meta"].as_object_mut() {
        meta.remove(CHILD);
    }
    update
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(more: Value) -> Vec<Told> {
        let mut told = json!({ "rootSessionId": "root", "childSessionId": "child", "parentSessionId": "root",
            "depth": 1, "title": "Count tides" });
        told.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        Subagents::default().beside(TELLS, &told)
    }

    #[test]
    fn how_a_subagent_is_doing_is_told_in_the_session_that_started_it() {
        let state = |status: &str| {
            let told = told(json!({ "type": "status", "status": status, "error": { "message": "Overloaded" } }));
            let [Told { of: None, update }] = &told[..] else { panic!("one update of the agent's own: {told:?}") };
            assert_eq!((&update["sessionId"], &update["title"]), (&json!("child"), &json!("Count tides")));
            (update["state"]["state"].clone(), update["state"]["stopReason"].clone())
        };
        assert_eq!(state("created"), (Value::Null, Value::Null));
        assert_eq!(state("running"), (json!("running"), Value::Null));
        assert_eq!(state("completed"), (json!("idle"), json!("end_turn")));
        assert_eq!(state("interrupted"), (json!("idle"), json!("cancelled")));
        assert_eq!(state("failed"), (json!("idle"), json!("error")));
        assert!(told(json!({ "type": "status", "status": "dreaming" })).is_empty());
        let nested = told(json!({ "type": "status", "status": "running", "parentSessionId": "other" }));
        assert_eq!(nested[0].of.as_deref(), Some("other"));
        assert!(Subagents::default().beside("opencode/other", &json!({ "childSessionId": "child" })).is_empty());
    }

    #[test]
    fn what_a_subagent_does_is_told_in_its_own_session_without_its_name_before_it() {
        let told = told(json!({ "type": "update", "update": {
            "sessionUpdate": "tool_call_update", "toolCallId": "child:c1", "title": "Count tides: read",
            "_meta": { "opencode/child-session": { "id": "child", "title": "Count tides" }, "kept": 1 }
        } }));
        let own = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "child:c1", "title": "read",
            "_meta": { "kept": 1 } });
        assert_eq!(told[0].update["title"], "Count tides", "it may never have been announced");
        assert_eq!(told[1], Told::new(Some("child"), own));
    }

    /// What there is to hear once the call `name` ends as `ended` says.
    fn launched(name: &str, given: Value, ended: Value) -> Vec<Told> {
        let mut subagents = Subagents::default();
        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "a", "name": name, "title": name,
            "status": "pending", "rawInput": {} });
        let called = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "a", "title": name,
            "status": "in_progress", "rawInput": given });
        let mut end = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "a" });
        end.as_object_mut().unwrap().extend(ended.as_object().unwrap().clone());
        assert_eq!(subagents.hear(None, &call), Some(Vec::new()));
        assert_eq!(subagents.hear(None, &called), Some(Vec::new()));
        let instead = subagents.hear(None, &end).unwrap();
        assert_eq!(subagents.hear(None, &end), None, "it is let go of");
        instead
    }

    #[test]
    fn a_call_that_starts_a_subagent_comes_to_what_it_asks_of_it() {
        for (name, role, session) in [("subagent", "agent", "sessionID"), ("task", "subagent_type", "sessionId")] {
            let given = json!({ (role): "explore", "prompt": "Count them all." });
            let done = json!({ "status": "completed", "rawOutput": { "metadata": { (session): "child" } } });
            let instead = launched(name, given, done);
            assert_eq!(instead[0].update["recipientSessionId"], "child");
            assert_eq!(instead[0].update["content"][0]["text"], "Count them all.");
            let (who, role) = (&instead[1].update["sessionId"], &instead[1].update["description"]);
            assert_eq!((who, role), (&json!("child"), &json!("explore")));
        }
        let other = json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "name": "read", "title": "read" });
        assert_eq!(Subagents::default().hear(None, &other), None);
    }

    #[test]
    fn a_call_that_starts_none_is_shown_with_all_that_was_held_back_of_it() {
        for ended in [json!({ "status": "failed" }), json!({ "status": "completed", "rawOutput": {} })] {
            let instead = launched("task", json!({ "prompt": "Count them all." }), ended.clone());
            let [Told { of: None, update }] = &instead[..] else { panic!("the call alone: {instead:?}") };
            assert_eq!((&update["sessionUpdate"], &update["title"]), (&json!("tool_call"), &json!("task")));
            assert_eq!(
                (&update["status"], &update["rawInput"]["prompt"]),
                (&ended["status"], &json!("Count them all."))
            );
        }
    }
}
