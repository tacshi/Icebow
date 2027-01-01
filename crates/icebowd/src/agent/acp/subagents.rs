//! Subagents that work in sessions of their own, as ACP v2 agents tell of them: each is announced in
//! the session that started it (`subagent_update`), gets its task and answers through messages between
//! the two (`session_message`), and shows its work in its own session. All of it is said here as the
//! `tool_call` that starts a subagent and the `async_task_*` updates other agents tell of theirs with.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::retelling::words;
use crate::agent::shape::Glimpse;

#[derive(Default)]
pub(super) struct Subagents {
    /// By the session each works in.
    known: HashMap<String, Subagent>,
    /// What was sent to a session that nothing else is known of yet.
    early: HashMap<String, String>,
}

#[derive(Default)]
struct Subagent {
    /// The subagent that started it, or none for the agent itself.
    parent: Option<String>,
    title: Option<String>,
    role: Option<String>,
    can_stop: bool,
    /// What its next run is asked to do, when that is told before it begins.
    asked: Option<String>,
    /// Its latest run: a finished subagent goes on when it is sent another message.
    run: Option<Run>,
    /// When that run began, or just after if another began in the same instant.
    begun_ms: u64,
}

struct Run {
    /// Its own for each run, so that the card of an earlier one is left as it ended.
    id: String,
    brief: Option<String>,
    work: Glimpse,
    doing: Option<String>,
    answer: Option<String>,
    /// How it ended, and what went wrong if anything did.
    ended: Option<(&'static str, Option<String>)>,
}

/// Whether `state` is that of a session at work.
fn works(state: &Value) -> bool {
    matches!(state["state"].as_str(), Some("running" | "busy" | "requires_action"))
}

fn text(said: &Value) -> Option<String> {
    said.as_str().map(str::trim).filter(|said| !said.is_empty()).map(str::to_owned)
}

impl Run {
    fn progress(&self, subagent: &Subagent) -> Value {
        json!({
            "sessionUpdate": "async_task_progress",
            "asyncTaskId": self.id,
            "taskType": "subagent",
            "name": subagent.title,
            "canStop": subagent.can_stop,
            "description": self.doing,
        })
    }

    /// How it ended, once it has.
    fn end(&self) -> Option<Value> {
        let (state, why) = self.ended.as_ref()?;
        Some(json!({
            "sessionUpdate": "async_task_state_update",
            "asyncTaskId": self.id,
            "taskType": "subagent",
            "state": state,
            "summary": why.as_ref().or(self.answer.as_ref()),
        }))
    }
}

impl Subagent {
    /// The call that starts it, as `kind`, which goes on while the subagent works.
    fn call(&self, kind: &str, run: &Run) -> Value {
        json!({
            "sessionUpdate": kind,
            "toolCallId": format!("subagent:{}", run.id),
            "name": "subagent",
            "title": "subagent",
            // Told that its call completed, a card goes on: one that ended is told nothing of that.
            "status": run.ended.is_none().then_some("completed"),
            "rawInput": { "description": self.title, "subagent_type": self.role, "prompt": run.brief },
            "rawOutput": { "agentId": run.id },
        })
    }

    fn working(&self) -> Option<&Run> {
        self.run.as_ref().filter(|run| run.ended.is_none())
    }

    /// Says anew what its latest run is of, which may be told only once that has ended.
    fn told_again(&self) -> Vec<Value> {
        let Some(run) = &self.run else { return Vec::new() };
        vec![self.call("tool_call_update", run), run.end().unwrap_or_else(|| run.progress(self))]
    }

    /// Told of in the session of the subagent `by`, or in the agent's own: that one started it.
    fn told_of(&mut self, by: Option<&str>, session: &str, update: &Value, now_ms: u64) -> Vec<Value> {
        self.parent = by.map(str::to_owned);
        let renamed = self.announced(update);
        let begins = self.working().is_none() && works(&update["state"]);
        let mut told = if renamed && !begins { self.told_again() } else { Vec::new() };
        told.extend(self.turned(session, &update["state"], now_ms));
        told
    }

    /// Told of in its own session, where a call is the first sign of a run that nothing announced.
    fn showed(&mut self, session: &str, update: &Value, now_ms: u64) -> Vec<Value> {
        // Some agents never announce one: it goes by its session then.
        self.title.get_or_insert_with(|| format!("Subagent {session}"));
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind == "state_update" {
            return self.turned(session, update, now_ms);
        }
        let begins = self.run.is_none() && matches!(kind, "tool_call" | "tool_call_update");
        let mut told = if begins { self.begin(session, now_ms) } else { Vec::new() };
        told.extend(self.worked(update));
        told
    }

    /// Whether what it sends to the subagent `to`, or to the agent itself, goes to the one that started it.
    fn answers(&self, to: Option<&str>) -> bool {
        self.parent.as_deref() == to
    }

    /// Takes what `update` says it is, and gives whether that is something new.
    fn announced(&mut self, update: &Value) -> bool {
        let before = (self.title.clone(), self.role.clone(), self.can_stop);
        self.title = text(&update["title"]).or_else(|| self.title.take());
        self.role = text(&update["description"]).or_else(|| self.role.take());
        if let Some(cancel) = update["capabilities"].get("cancel") {
            self.can_stop = !cancel.is_null();
        }
        before != (self.title.clone(), self.role.clone(), self.can_stop)
    }

    fn turned(&mut self, session: &str, said: &Value, now_ms: u64) -> Vec<Value> {
        if works(said) && self.working().is_none() {
            return self.begin(session, now_ms);
        }
        if said["state"] == "idle" { self.rest(said) } else { Vec::new() }
    }

    fn begin(&mut self, session: &str, now_ms: u64) -> Vec<Value> {
        self.begun_ms = now_ms.max(self.begun_ms + 1);
        let run = Run {
            id: format!("{session}:{}", self.begun_ms),
            brief: self.asked.take(),
            work: Glimpse::default(),
            doing: None,
            answer: None,
            ended: None,
        };
        let spawned = json!({
            "sessionUpdate": "async_task_spawned",
            "asyncTaskId": run.id,
            "taskType": "subagent",
            "name": self.title,
            "canStop": self.can_stop,
        });
        let told = vec![self.call("tool_call", &run), spawned];
        self.run = Some(run);
        told
    }

    /// Told that it is idle, which it may be told more than once: only the first is its end, but a
    /// later one may be the first to say what went wrong.
    fn rest(&mut self, said: &Value) -> Vec<Value> {
        let Some(run) = &mut self.run else { return Vec::new() };
        let why = text(&said["error"]["message"]);
        let state = match said["stopReason"].as_str() {
            Some("cancelled") => "stopped",
            Some("error") => "failed",
            _ if why.is_some() => "failed",
            _ => "completed",
        };
        match &run.ended {
            Some((_, known)) if known.is_some() || why.is_none() => return Vec::new(),
            Some(_) => {}
            None => {
                // The last it said is its answer when it sends none, unless it was cut short.
                let said = std::mem::take(&mut run.work).said().filter(|_| state != "stopped");
                run.answer = run.answer.take().or(said);
            }
        }
        run.ended = Some((state, why));
        run.end().into_iter().collect()
    }

    /// Asked to do `task`, which some agents tell of a run only once it has begun, or even ended. What
    /// else it hears while it works is no task of its own.
    fn asked(&mut self, task: String) -> Vec<Value> {
        match &mut self.run {
            Some(run) if run.brief.is_none() => run.brief = Some(task),
            Some(run) if run.ended.is_none() => return Vec::new(),
            _ => {
                self.asked = Some(task);
                return Vec::new();
            }
        }
        self.told_again()
    }

    fn answered(&mut self, answer: String) -> Vec<Value> {
        let Some(run) = &mut self.run else { return Vec::new() };
        if run.answer.replace(answer) == run.answer { Vec::new() } else { run.end().into_iter().collect() }
    }

    fn worked(&mut self, update: &Value) -> Vec<Value> {
        let Some(run) = self.run.as_mut().filter(|run| run.ended.is_none()) else { return Vec::new() };
        let Some(doing) = run.work.doing(update) else { return Vec::new() };
        run.doing = Some(doing);
        self.working().map(|run| run.progress(self)).into_iter().collect()
    }
}

impl Subagents {
    /// What `update` tells of a subagent, in the session of the subagent `of`, or in the agent's own,
    /// which is `own`.
    pub(super) fn hear(&mut self, own: Option<&str>, of: Option<&str>, update: &Value, now_ms: u64) -> Vec<Value> {
        match (update["sessionUpdate"].as_str().unwrap_or_default(), of) {
            ("subagent_update", _) => {
                let Some(session) = update["sessionId"].as_str() else { return Vec::new() };
                self.at(session).told_of(of, session, update, now_ms)
            }
            ("session_message", _) => self.message(own, of, update),
            (_, Some(session)) => self.at(session).showed(session, update, now_ms),
            _ => Vec::new(),
        }
    }

    fn at(&mut self, session: &str) -> &mut Subagent {
        let early = &mut self.early;
        self.known
            .entry(session.to_owned())
            .or_insert_with(|| Subagent { asked: early.remove(session), ..Subagent::default() })
    }

    /// A message between two sessions, which each of them shows: what a subagent sends the one that
    /// started it is its answer, and any other is what the one it goes to is asked to do.
    fn message(&mut self, own: Option<&str>, of: Option<&str>, update: &Value) -> Vec<Value> {
        let Some(said) = words(&update["content"]) else { return Vec::new() };
        let from = update["senderSessionId"].as_str();
        let to = update["recipientSessionId"].as_str().or(of);
        // It may be one that is not told of yet.
        let to_subagent = to.filter(|to| own.is_some_and(|own| own != *to) || self.known.contains_key(*to));
        if let Some(sender) = from.and_then(|from| self.known.get_mut(from))
            && sender.answers(to_subagent)
        {
            return sender.answered(said);
        }
        let Some(to) = to else { return Vec::new() };
        match self.known.get_mut(to) {
            Some(asked) => asked.asked(said),
            None => {
                self.early.insert(to.to_owned(), said);
                Vec::new()
            }
        }
    }

    /// The session of the subagent whose work is the background task `task`.
    pub(super) fn session_of(&self, task: &str) -> Option<&str> {
        let works = |subagent: &Subagent| subagent.working().is_some_and(|run| run.id == task);
        self.known.iter().find(|(_, subagent)| works(subagent)).map(|(session, _)| session.as_str())
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{StepDetail, StepStatus, TaskState};

    use super::*;
    use crate::agent::{shape, tasks::Tasks};

    /// The cards and the task list that what is told of subagents comes to.
    #[derive(Default)]
    struct Shown {
        subagents: Subagents,
        turn: shape::Turn,
        tasks: Tasks,
        cards: Vec<(String, StepDetail)>,
        now_ms: u64,
    }

    impl Shown {
        fn hear(&mut self, of: Option<&str>, update: &Value) {
            self.now_ms += 1;
            for told in self.subagents.hear(Some("main"), of, update, self.now_ms) {
                self.tasks.hear(&told, self.now_ms);
                for shown in self.turn.shown(&told) {
                    let shape::Shown::Step { text, detail: Some(detail), .. } = shown else { continue };
                    match self.cards.iter_mut().find(|(_, card)| card.id == detail.id) {
                        Some(card) => *card = (text, detail),
                        None => self.cards.push((text, detail)),
                    }
                }
            }
        }

        fn announce(&mut self, of: Option<&str>, session: &str, title: &str) {
            let update = json!({ "sessionUpdate": "subagent_update", "sessionId": session, "title": title });
            self.hear(of, &update);
        }

        fn state(&mut self, of: Option<&str>, session: &str, state: &Value) {
            self.hear(of, &json!({ "sessionUpdate": "subagent_update", "sessionId": session, "state": state }));
            let mut own = state.clone();
            own["sessionUpdate"] = json!("state_update");
            self.hear(Some(session), &own);
        }

        fn message(&mut self, from: &str, to: &str, text: &str) {
            let content = json!([{ "type": "text", "text": text }]);
            self.hear(
                None,
                &json!({ "sessionUpdate": "session_message", "messageId": "m", "senderSessionId": from,
                "recipientSessionId": to, "content": content }),
            );
        }

        fn say(&mut self, session: &str, text: &str) {
            let content = json!({ "type": "text", "text": text });
            self.hear(
                Some(session),
                &json!({ "sessionUpdate": "agent_message_chunk", "messageId": text, "content": content }),
            );
        }

        fn ends(&self) -> Vec<(&str, StepStatus, Option<&str>)> {
            self.cards.iter().map(|(text, card)| (text.as_str(), card.status, card.output.as_deref())).collect()
        }

        fn states(&self) -> Vec<TaskState> {
            self.tasks.listed().into_iter().map(|listed| listed.task.state).collect()
        }
    }

    fn running() -> Value {
        json!({ "state": "running" })
    }

    fn idle() -> Value {
        json!({ "state": "idle", "stopReason": "end_turn" })
    }

    #[test]
    fn an_announced_subagent_is_no_card_until_it_works_and_its_task_may_come_first_or_later() {
        let mut shown = Shown::default();
        shown.announce(None, "early", "Count tides");
        shown.message("main", "early", "Count them all.");
        assert!(shown.cards.is_empty() && !shown.tasks.busy());
        shown.state(None, "early", &running());
        shown.announce(None, "late", "Count ebbs");
        shown.state(None, "late", &running());
        shown.message("main", "late", "Count those too.");
        shown.message("main", "late", "And hurry.");
        let briefs: Vec<_> =
            shown.cards.iter().map(|(_, card)| card.subagent.as_ref().unwrap().brief.as_deref()).collect();
        assert_eq!(briefs, [Some("Count them all."), Some("Count those too.")]);
        assert_eq!(shown.states(), [TaskState::Running, TaskState::Running], "each is listed once");
    }

    #[test]
    fn its_answer_is_what_it_sends_before_or_after_it_ends_or_else_the_last_it_said() {
        let mut shown = Shown::default();
        for session in ["before", "after", "none"] {
            shown.announce(None, session, session);
            shown.state(None, session, &running());
            shown.say(session, "Counted.");
        }
        shown.message("before", "main", "Three tides.");
        for session in ["before", "after", "none"] {
            shown.state(None, session, &idle());
        }
        shown.message("after", "main", "Four tides.");
        assert_eq!(
            shown.ends(),
            [
                ("Subagent \u{b7} before", StepStatus::Done, Some("Three tides.")),
                ("Subagent \u{b7} after", StepStatus::Done, Some("Four tides.")),
                ("Subagent \u{b7} none", StepStatus::Done, Some("Counted.")),
            ]
        );
        assert!(!shown.tasks.busy());
    }

    #[test]
    fn what_went_wrong_may_be_said_once_it_has_ended() {
        let mut shown = Shown::default();
        shown.announce(None, "a", "Count tides");
        shown.state(None, "a", &running());
        shown.state(None, "a", &idle());
        assert_eq!(shown.ends(), [("Subagent \u{b7} Count tides", StepStatus::Done, None)]);
        let why = json!({ "state": "idle", "error": { "code": -32603, "message": "Overloaded" } });
        shown.state(None, "a", &why);
        assert_eq!(shown.ends(), [("Subagent \u{b7} Count tides", StepStatus::Failed, Some("Overloaded"))]);
        assert_eq!(shown.states(), [TaskState::Failed]);
    }

    #[test]
    fn one_that_goes_on_after_it_ended_gets_a_card_of_its_own() {
        let mut shown = Shown::default();
        shown.announce(None, "a", "Count tides");
        shown.message("main", "a", "Count them.");
        shown.state(None, "a", &running());
        shown.say("a", "Three.");
        shown.state(None, "a", &idle());
        shown.message("main", "a", "Count again.");
        // As told in the same instant, which does not make them one.
        shown.now_ms -= 6;
        shown.state(None, "a", &running());
        assert_eq!(
            shown.ends(),
            [
                ("Subagent \u{b7} Count tides", StepStatus::Done, Some("Three.")),
                ("Subagent \u{b7} Count tides", StepStatus::Running, Some("Count again.")),
            ]
        );
    }

    #[test]
    fn what_one_was_asked_may_be_told_before_it_is_announced_or_once_it_has_ended() {
        let mut shown = Shown::default();
        shown.message("main", "early", "Count the tides.");
        shown.state(None, "early", &running());
        shown.announce(None, "late", "Count ebbs");
        shown.state(None, "late", &running());
        shown.say("late", "Four.");
        shown.state(None, "late", &idle());
        shown.message("main", "late", "Count the ebbs.");
        let role = json!({ "sessionUpdate": "subagent_update", "sessionId": "late", "description": "explore" });
        shown.hear(None, &role);
        let cards: Vec<_> = shown
            .cards
            .iter()
            .map(|(_, card)| {
                let of = card.subagent.as_ref().unwrap();
                (of.kind.as_deref(), of.brief.as_deref(), card.status, card.output.as_deref())
            })
            .collect();
        assert_eq!(
            cards,
            [
                (None, Some("Count the tides."), StepStatus::Running, Some("Count the tides.")),
                (Some("explore"), Some("Count the ebbs."), StepStatus::Done, Some("Four.")),
            ]
        );
        assert_eq!(shown.states(), [TaskState::Running, TaskState::Completed]);
    }

    #[test]
    fn a_subagents_own_subagent_answers_it_and_not_the_agent() {
        let mut shown = Shown::default();
        shown.announce(None, "a", "Plan");
        shown.state(None, "a", &running());
        shown.announce(Some("a"), "b", "Look it up");
        shown.state(Some("a"), "b", &running());
        shown.message("a", "b", "Find the tables.");
        shown.message("b", "a", "Found them.");
        shown.state(Some("a"), "b", &idle());
        assert_eq!(
            shown.ends(),
            [
                ("Subagent \u{b7} Plan", StepStatus::Running, None),
                ("Subagent \u{b7} Look it up", StepStatus::Done, Some("Found them.")),
            ]
        );
    }

    #[test]
    fn what_one_asks_of_another_that_is_not_announced_yet_is_no_answer_of_its_own() {
        let mut shown = Shown::default();
        shown.announce(None, "a", "Plan");
        shown.state(None, "a", &running());
        shown.message("a", "b", "Find the tables.");
        shown.announce(Some("a"), "b", "Look it up");
        shown.state(Some("a"), "b", &running());
        shown.state(None, "a", &idle());
        assert_eq!(
            shown.ends(),
            [
                ("Subagent \u{b7} Plan", StepStatus::Done, None),
                ("Subagent \u{b7} Look it up", StepStatus::Running, Some("Find the tables.")),
            ]
        );
    }

    #[test]
    fn one_can_be_called_off_in_its_session_while_it_works() {
        let mut shown = Shown::default();
        shown.announce(None, "a", "Count tides");
        shown.state(None, "a", &running());
        assert!(shown.tasks.stoppable().is_empty());
        shown.hear(
            None,
            &json!({ "sessionUpdate": "subagent_update", "sessionId": "a", "title": "Count ebbs",
            "capabilities": { "cancel": {} } }),
        );
        let [task] = &shown.tasks.stoppable()[..] else { panic!("one can be stopped") };
        assert_eq!(shown.subagents.session_of(task), Some("a"));
        assert_eq!(shown.tasks.listed()[0].task.name, "Count ebbs");
        shown.say("a", "Two so");
        shown.state(None, "a", &json!({ "state": "idle", "stopReason": "cancelled" }));
        assert_eq!(shown.subagents.session_of(task), None);
        assert_eq!(shown.ends(), [("Subagent \u{b7} Count ebbs", StepStatus::Done, None)], "half an answer is none");
        assert_eq!(shown.states(), [TaskState::Stopped]);
    }

    #[test]
    fn one_never_announced_is_known_by_its_session_once_it_works() {
        let mut shown = Shown::default();
        shown.hear(Some("ses_1"), &json!({ "sessionUpdate": "usage_update", "used": 1, "size": 2 }));
        assert!(shown.cards.is_empty());
        shown.hear(
            Some("ses_1"),
            &json!({ "sessionUpdate": "tool_call", "toolCallId": "c", "title": "Read tides.csv",
            "status": "in_progress" }),
        );
        assert_eq!(shown.ends(), [("Subagent ses_1", StepStatus::Running, None)]);
        assert_eq!(shown.tasks.waiting_label().as_deref(), Some("Subagent ses_1 \u{b7} Read tides.csv"));
        shown.hear(Some("ses_1"), &json!({ "sessionUpdate": "state_update", "state": "idle" }));
        assert_eq!(shown.states(), [TaskState::Completed]);
    }
}
