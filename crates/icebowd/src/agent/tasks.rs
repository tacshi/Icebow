use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use icebow_proto::{Bytes, Task, TaskState};
use serde_json::{Value, json};

const KEPT: usize = 8;
const CALLS: usize = 64;
const STOP_TASK: &str = "_session/async_task/stop";
const PRINTED: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub task: Task,
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Noticed {
    Nothing,
    Listed,
    Woke(String),
    Rested,
}

/// What the agent has running beside its turns, however it tells of it: ACP v1 agents announce each
/// task (`async_task_*`), and ACP v2 agents list them all in the `background` of each `state_update`.
#[derive(Default)]
pub(super) struct Tasks {
    all: Vec<Listed>,
    own_turn: Option<String>,
    /// The tasks that came from an ACP v2 `background` list, by id.
    background: HashMap<String, Background>,
    /// What recent tool calls were, as a `background` list names its tasks by their calls alone.
    calls: VecDeque<Call>,
    /// Whether the agent's last ACP v2 state was a working one.
    working: bool,
    /// How the last task of a `background` list ended, which is why an agent wakes.
    ended: Option<String>,
}

/// Where a listed ACP v2 task runs, and how it is called off.
struct Background {
    /// The subagent's session that lists it, or none for the agent's own.
    child: Option<String>,
    cancel: &'static str,
    key: &'static str,
    stopping: bool,
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    output: Option<PathBuf>,
    failed: bool,
}

pub(crate) fn printed(file: &Path) -> Result<(String, bool)> {
    let mut opened = std::fs::File::open(file).with_context(|| format!("could not open {}", file.display()))?;
    let length = opened.metadata()?.len();
    let cut = length > PRINTED;
    if cut {
        opened.seek(SeekFrom::Start(length - PRINTED))?;
    }
    let mut kept = Vec::new();
    opened.take(PRINTED).read_to_end(&mut kept)?;
    let text = String::from_utf8_lossy(&kept).into_owned();
    let text = match text.split_once('\n') {
        Some((_, whole)) if cut => whole.to_owned(),
        _ => text,
    };
    Ok((text, cut))
}

pub(crate) fn live(state: TaskState) -> bool {
    matches!(state, TaskState::Running | TaskState::Paused)
}

fn state(said: &Value) -> TaskState {
    serde_json::from_value(said.clone()).unwrap_or(TaskState::Unknown)
}

fn text(said: &Value) -> Option<String> {
    said.as_str().map(str::trim).filter(|said| !said.is_empty()).map(str::to_owned)
}

/// What a `terminal_update` says its terminal printed.
fn terminal_output(update: &Value) -> String {
    let data = update["output"]["data"].as_str().and_then(Bytes::from_base64);
    data.map(|Bytes(data)| String::from_utf8_lossy(&data).into_owned()).unwrap_or_default()
}

/// The file a command sent to the background prints to, as Claude Code's result for it says.
fn output_path(printed: &str) -> Option<PathBuf> {
    let (_, path) = printed.split_once("Output is being written to: ")?;
    let (path, _) = path.lines().next()?.split_once(".output")?;
    Some(PathBuf::from(format!("{path}.output")))
}

/// Whether a command failed, as Claude Code's last line for it says: its `exitStatus` is left empty.
fn failed(printed: &str) -> bool {
    let code = printed.trim_end().rsplit_once("[exited with code ").and_then(|(_, code)| code.strip_suffix(']'));
    code.is_some_and(|code| code != "0")
}

impl Tasks {
    /// Tracks activity emitted on a non-main child session ID (such as OpenCode background
    /// subagents) so it surfaces in Background Tasks and keeps the session visibly Working.
    pub(super) fn hear_child_session(&mut self, child_id: &str, update: &Value, now_ms: u64) -> Noticed {
        let child_id = child_id.trim();
        if child_id.is_empty() {
            return Noticed::Nothing;
        }
        self.note_call(update);
        let listed = self.hear_background(Some(child_id), update, now_ms);
        match self.hear_child(child_id, update, now_ms) {
            Noticed::Nothing => listed,
            noticed => noticed,
        }
    }

    fn hear_child(&mut self, child_id: &str, update: &Value, now_ms: u64) -> Noticed {
        let task_id = format!("child:{child_id}");
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        let meta_title = text(&update["_meta"]["opencode/child-session"]["title"]);
        match kind {
            "state_update" => {
                let st = update["state"].as_str().unwrap_or_default();
                if matches!(st, "running" | "busy" | "requires_action") {
                    if let Some(known) = self.all.iter_mut().find(|k| k.task.id == task_id) {
                        known.task.state = TaskState::Running;
                        known.task.ended_ms = 0;
                        if let Some(title) = meta_title {
                            known.task.name = title;
                        }
                    } else {
                        let name = meta_title.unwrap_or_else(|| format!("Subagent {child_id}"));
                        self.all.push(Listed {
                            task: Task {
                                id: task_id,
                                name,
                                kind: "subagent".to_owned(),
                                state: TaskState::Running,
                                says: String::new(),
                                since_ms: now_ms,
                                ended_ms: 0,
                                can_stop: false,
                            },
                            output: None,
                        });
                    }
                    self.trim();
                    return Noticed::Listed;
                }
                if st == "idle" {
                    let Some(known) = self.all.iter_mut().find(|k| k.task.id == task_id) else {
                        return Noticed::Nothing;
                    };
                    if !live(known.task.state) {
                        return Noticed::Nothing;
                    }
                    known.task.state = if update["stopReason"] == "error" {
                        TaskState::Failed
                    } else {
                        TaskState::Completed
                    };
                    known.task.ended_ms = now_ms;
                    known.task.can_stop = false;
                    self.trim();
                    return Noticed::Listed;
                }
                Noticed::Nothing
            }
            "tool_call" | "tool_call_update" => {
                let says = text(&update["title"]).or_else(|| text(&update["name"]));
                if let Some(known) = self.all.iter_mut().find(|k| k.task.id == task_id) {
                    if let Some(title) = meta_title {
                        known.task.name = title;
                    }
                    if let Some(says) = says {
                        known.task.says = says;
                    }
                    if !live(known.task.state) {
                        known.task.state = TaskState::Running;
                        known.task.ended_ms = 0;
                    }
                } else {
                    let name = meta_title.unwrap_or_else(|| format!("Subagent {child_id}"));
                    self.all.push(Listed {
                        task: Task {
                            id: task_id,
                            name,
                            kind: "subagent".to_owned(),
                            state: TaskState::Running,
                            says: says.unwrap_or_default(),
                            since_ms: now_ms,
                            ended_ms: 0,
                            can_stop: false,
                        },
                        output: None,
                    });
                }
                self.trim();
                Noticed::Listed
            }
            _ => Noticed::Nothing,
        }
    }

    pub(super) fn hear(&mut self, update: &Value, now_ms: u64) -> Noticed {
        let Some(id) = update["asyncTaskId"].as_str() else {
            self.note_call(update);
            return self.hear_background(None, update, now_ms);
        };
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if self.own_turn.as_deref() == Some(id) {
            if kind == "async_task_state_update" && !live(state(&update["state"])) {
                self.own_turn = None;
                return Noticed::Rested;
            }
            return Noticed::Nothing;
        }
        match kind {
            "async_task_spawned" if update["taskType"] == "turn" => {
                self.own_turn = Some(id.to_owned());
                Noticed::Woke(text(&update["description"]).unwrap_or_default())
            }
            "async_task_spawned" => {
                let name = text(&update["name"]).or_else(|| text(&update["description"])).unwrap_or_default();
                let is_daemon =
                    update["isDaemon"].as_bool().unwrap_or(false) || update["daemon"].as_bool().unwrap_or(false);
                let kind = if is_daemon { "daemon".to_owned() } else { text(&update["taskType"]).unwrap_or_default() };
                let task = Task {
                    id: id.to_owned(),
                    name,
                    kind,
                    state: TaskState::Running,
                    says: String::new(),
                    since_ms: now_ms,
                    ended_ms: 0,
                    can_stop: update["canStop"].as_bool().unwrap_or(false),
                };
                self.all.retain(|known| known.task.id != id);
                self.all.push(Listed { task, output: text(&update["outputFilePath"]).map(PathBuf::from) });
                self.trim();
                Noticed::Listed
            }
            "async_task_progress" | "async_task_state_update" => {
                let Some(known) = self.all.iter_mut().find(|known| known.task.id == id) else {
                    return Noticed::Nothing;
                };
                if let Some(output) = text(&update["outputFilePath"]) {
                    known.output = Some(PathBuf::from(output));
                }
                if let Some(says) = text(&update["summary"]).or_else(|| text(&update["description"])) {
                    known.task.says = says;
                }
                if kind == "async_task_state_update" {
                    known.task.state = state(&update["state"]);
                    if !live(known.task.state) {
                        known.task.ended_ms = now_ms;
                        known.task.can_stop = false;
                    }
                }
                self.trim();
                Noticed::Listed
            }
            _ => Noticed::Nothing,
        }
    }

    /// Whether an ACP v2 agent began or ended work of its own accord or ours. Only a change counts:
    /// it repeats its state whenever its `background` list changes.
    pub(super) fn turned(&mut self, update: &Value) -> Noticed {
        if update["sessionUpdate"] != "state_update" {
            return Noticed::Nothing;
        }
        let working = match update["state"].as_str() {
            Some("running" | "requires_action") => true,
            Some("idle") => false,
            _ => return Noticed::Nothing,
        };
        if std::mem::replace(&mut self.working, working) == working {
            return Noticed::Nothing;
        }
        let ended = self.ended.take().unwrap_or_default();
        if working { Noticed::Woke(ended) } else { Noticed::Rested }
    }

    fn note_call(&mut self, update: &Value) {
        let (id, named) = match update["sessionUpdate"].as_str() {
            Some("tool_call" | "tool_call_update") => {
                let input = &update["rawInput"];
                let named = text(&input["description"]).or_else(|| text(&update["title"]));
                (&update["toolCallId"], named.or_else(|| text(&input["command"])))
            }
            Some("terminal_update") => (&update["terminalId"], None),
            _ => return,
        };
        let Some(id) = id.as_str() else { return };
        let printed = terminal_output(update);
        let known = self.calls.iter().position(|call| call.id == id);
        let at = known.unwrap_or_else(|| {
            if self.calls.len() == CALLS {
                self.calls.pop_front();
            }
            self.calls.push_back(Call { id: id.to_owned(), ..Call::default() });
            self.calls.len() - 1
        });
        let call = &mut self.calls[at];
        if let Some(named) = named {
            call.name = named;
        } else if call.name.is_empty() {
            call.name = text(&update["command"]).unwrap_or_default();
        }
        if let Some(output) = output_path(&printed) {
            call.output.get_or_insert(output);
        }
        call.failed |= failed(&printed);
    }

    /// Takes an ACP v2 `background` list, which is always whole: what it no longer names has ended.
    /// Subagents in it are left to [`Self::hear_child_session`], which hears their own sessions.
    fn hear_background(&mut self, child: Option<&str>, update: &Value, now_ms: u64) -> Noticed {
        if update["sessionUpdate"] != "state_update" {
            return Noticed::Nothing;
        }
        let Some(items) = update["background"].as_array() else { return Noticed::Nothing };
        let mut changed = false;
        let mut named = Vec::new();
        for item in items {
            let (key, cancel, kind) = match item["type"].as_str() {
                Some("terminal") => ("terminalId", "terminal/cancel", "shell"),
                Some("tool_call") => ("toolCallId", "tool_call/cancel", "task"),
                _ => continue,
            };
            let Some(id) = item[key].as_str() else { continue };
            named.push(id);
            if self.all.iter().any(|known| known.task.id == id && live(known.task.state)) {
                continue;
            }
            let call = self.calls.iter().find(|call| call.id == id);
            let name = call.map(|call| call.name.clone()).filter(|name| !name.is_empty());
            let task = Task {
                id: id.to_owned(),
                name: name.unwrap_or_else(|| "Background task".to_owned()),
                kind: kind.to_owned(),
                state: TaskState::Running,
                says: String::new(),
                since_ms: now_ms,
                ended_ms: 0,
                can_stop: true,
            };
            let output = call.and_then(|call| call.output.clone());
            self.all.retain(|known| known.task.id != id);
            self.all.push(Listed { task, output });
            let child = child.map(str::to_owned);
            self.background.insert(id.to_owned(), Background { child, cancel, key, stopping: false });
            changed = true;
        }
        for Listed { task, .. } in self.all.iter_mut().filter(|known| live(known.task.state)) {
            let Some(from) = self.background.get(&task.id) else { continue };
            if from.child.as_deref() != child || named.contains(&task.id.as_str()) {
                continue;
            }
            let (state, how) = if from.stopping {
                (TaskState::Stopped, "Stopped")
            } else if self.calls.iter().any(|call| call.id == task.id && call.failed) {
                (TaskState::Failed, "Failed")
            } else {
                (TaskState::Completed, "Finished")
            };
            task.state = state;
            task.ended_ms = now_ms;
            task.can_stop = false;
            self.ended = Some(format!("{how}: {}", task.name));
            changed = true;
        }
        if !changed {
            return Noticed::Nothing;
        }
        self.trim();
        Noticed::Listed
    }

    /// The request that calls off `task` in the agent session `session`.
    pub(super) fn stop(&mut self, session: &str, task: &str) -> (&'static str, Value) {
        let Some(from) = self.background.get_mut(task) else {
            return (STOP_TASK, json!({ "sessionId": session, "asyncTaskId": task }));
        };
        from.stopping = true;
        (from.cancel, json!({ "sessionId": from.child.as_deref().unwrap_or(session), from.key: task }))
    }

    fn trim(&mut self) {
        self.all.sort_by_key(|known| (!live(known.task.state), std::cmp::Reverse(known.task.since_ms)));
        let live = self.all.iter().filter(|known| live(known.task.state)).count();
        self.all.truncate(live.max(KEPT));
        let all = &self.all;
        self.background.retain(|id, _| all.iter().any(|known| known.task.id == *id));
    }

    pub(super) fn listed(&self) -> Vec<Listed> {
        self.all.clone()
    }

    pub(super) fn busy(&self) -> bool {
        self.own_turn.is_some() || self.all.iter().any(|known| live(known.task.state))
    }

    pub(super) fn has_live_subagent(&self) -> bool {
        self.all.iter().any(|known| {
            live(known.task.state) && matches!(known.task.kind.as_str(), "agent" | "subagent" | "local_agent")
        })
    }

    pub(super) fn has_live_non_subagent(&self) -> bool {
        self.all.iter().any(|known| {
            live(known.task.state) && !matches!(known.task.kind.as_str(), "agent" | "subagent" | "local_agent")
        })
    }

    pub(super) fn stoppable(&self) -> Vec<String> {
        let live = self.all.iter().filter(|known| live(known.task.state) && known.task.can_stop);
        live.map(|known| known.task.id.clone()).chain(self.own_turn.clone()).collect()
    }

    /// Concise summary of live background tasks for the turn's busy line, oldest first.
    pub(super) fn waiting_label(&self) -> Option<String> {
        let mut running: Vec<&Task> =
            self.all.iter().map(|known| &known.task).filter(|task| live(task.state)).collect();
        if running.is_empty() {
            return None;
        }
        running.sort_by_key(|task| task.since_ms);
        let is_subagent = |task: &Task| matches!(task.kind.as_str(), "agent" | "subagent" | "local_agent");
        let described = |task: &Task| -> Option<String> {
            let name = task.name.trim();
            let says = task.says.trim();
            match (!name.is_empty(), !says.is_empty() && says != name) {
                (true, true) => Some(format!("{name} \u{00b7} {says}")),
                (true, false) => Some(name.to_owned()),
                (false, true) => Some(says.to_owned()),
                (false, false) => None,
            }
        };
        match running.as_slice() {
            [one] => Some(described(one).unwrap_or_else(|| {
                if is_subagent(one) {
                    "Running a subagent\u{2026}".to_owned()
                } else {
                    "Running a background task\u{2026}".to_owned()
                }
            })),
            many => {
                let first = many.iter().find_map(|task| {
                    let name = task.name.trim();
                    let says = task.says.trim();
                    if !name.is_empty() {
                        Some(name)
                    } else if !says.is_empty() {
                        Some(says)
                    } else {
                        None
                    }
                });
                Some(match first {
                    Some(first) => format!("{} running \u{00b7} {first}", many.len()),
                    None if many.iter().all(|task| is_subagent(task)) => {
                        format!("{} subagents running\u{2026}", many.len())
                    }
                    None => format!("{} background tasks running\u{2026}", many.len()),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(state: &str, background: &Value) -> Value {
        json!({ "sessionUpdate": "state_update", "state": state, "background": background })
    }

    fn printed(text: &str) -> Value {
        let data = Bytes(text.as_bytes().to_vec()).base64();
        json!({ "sessionUpdate": "terminal_update", "terminalId": "t1", "output": { "data": data } })
    }

    #[test]
    fn a_v2_background_list_is_followed_from_start_to_end() {
        let mut tasks = Tasks::default();
        let called = json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "cargo build",
            "rawInput": { "command": "cargo build", "description": "Build the app" } });
        assert_eq!(tasks.hear(&called, 1), Noticed::Nothing);
        tasks.hear(&printed("Command running in background with ID: b1. Output is being written to: C:\\a b\\tasks\\b1.output. You will be notified when it completes."), 2);
        let building = json!([{ "type": "terminal", "terminalId": "t1" }]);
        assert_eq!(tasks.hear(&states("running", &building), 3), Noticed::Listed);
        assert_eq!(tasks.hear(&states("idle", &building), 4), Noticed::Nothing);
        assert!(tasks.busy() && tasks.has_live_non_subagent());
        assert_eq!(tasks.waiting_label().as_deref(), Some("Build the app"));
        let listed = tasks.listed();
        assert_eq!((listed[0].task.kind.as_str(), listed[0].task.can_stop), ("shell", true));
        assert_eq!(listed[0].output, Some(PathBuf::from("C:\\a b\\tasks\\b1.output")));

        assert_eq!(tasks.hear(&json!({ "sessionUpdate": "state_update", "state": "idle" }), 5), Noticed::Nothing);
        assert!(tasks.busy(), "a state without a list says nothing of the tasks");
        tasks.hear(&printed("error: could not compile\n\n[exited with code 101]\r\n"), 6);
        assert_eq!(tasks.hear(&states("idle", &json!([])), 6), Noticed::Listed);
        assert!(!tasks.busy());
        let task = &tasks.listed()[0].task;
        assert_eq!((task.state, task.ended_ms, task.can_stop), (TaskState::Failed, 6, false));
        assert_eq!(tasks.turned(&states("running", &json!([]))), Noticed::Woke("Failed: Build the app".into()));
    }

    #[test]
    fn a_v2_agent_wakes_and_rests_only_when_its_state_changes() {
        let mut tasks = Tasks::default();
        let none = json!([]);
        assert_eq!(tasks.turned(&states("idle", &none)), Noticed::Nothing);
        assert_eq!(tasks.turned(&states("running", &none)), Noticed::Woke(String::new()));
        assert_eq!(tasks.turned(&states("requires_action", &none)), Noticed::Nothing);
        assert_eq!(tasks.turned(&states("running", &none)), Noticed::Nothing);
        assert_eq!(tasks.turned(&states("idle", &none)), Noticed::Rested);
    }

    #[test]
    fn a_task_is_called_off_where_and_how_it_was_listed() {
        let mut tasks = Tasks::default();
        tasks.hear(&states("running", &json!([{ "type": "tool_call", "toolCallId": "own" }])), 1);
        let theirs = states("running", &json!([{ "type": "terminal", "terminalId": "theirs" }]));
        assert_eq!(tasks.hear_child_session("child", &theirs, 1), Noticed::Listed);
        assert_eq!(
            tasks.stop("main", "theirs"),
            ("terminal/cancel", json!({ "sessionId": "child", "terminalId": "theirs" }))
        );
        assert_eq!(
            tasks.stop("main", "own"),
            ("tool_call/cancel", json!({ "sessionId": "main", "toolCallId": "own" }))
        );
        assert_eq!(tasks.stop("main", "v1"), (STOP_TASK, json!({ "sessionId": "main", "asyncTaskId": "v1" })));
        tasks.hear(&states("idle", &json!([])), 2);
        let state = |id: &str| tasks.listed().into_iter().find(|known| known.task.id == id).unwrap().task.state;
        assert_eq!((state("own"), state("theirs")), (TaskState::Stopped, TaskState::Running));
    }

    #[test]
    fn a_background_command_is_listed_while_it_runs_and_kept_once_it_ends() {
        let mut tasks = Tasks::default();
        let spawned = json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "b1", "name": "Build for the simulator", "taskType": "shell", "canStop": true, "outputFilePath": "/tmp/b1.output" });
        assert_eq!(tasks.hear(&spawned, 1_000), Noticed::Listed);
        assert!(tasks.busy());
        assert_eq!(tasks.stoppable(), ["b1"]);
        let listed = tasks.listed();
        assert_eq!((listed[0].task.name.as_str(), listed[0].task.kind.as_str()), ("Build for the simulator", "shell"));
        assert_eq!(listed[0].output, Some(PathBuf::from("/tmp/b1.output")));
        let ended = json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "b1", "state": "completed", "summary": "Built in 3 min" });
        assert_eq!(tasks.hear(&ended, 4_000), Noticed::Listed);
        assert!(!tasks.busy());
        let listed = tasks.listed();
        assert_eq!((listed[0].task.state, listed[0].task.says.as_str()), (TaskState::Completed, "Built in 3 min"));
        assert_eq!(listed[0].task.ended_ms, 4_000);
        assert!(tasks.stoppable().is_empty());
    }

    #[test]
    fn the_agent_working_on_its_own_is_a_turn_and_not_a_listed_task() {
        let mut tasks = Tasks::default();
        let woke = json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "autonomous-turn-1", "name": "Claude is working", "taskType": "turn", "description": "Build finished" });
        assert_eq!(tasks.hear(&woke, 1), Noticed::Woke("Build finished".into()));
        assert!(tasks.listed().is_empty());
        assert!(tasks.busy());
        let progress = json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": "autonomous-turn-1", "description": "Reading" });
        assert_eq!(tasks.hear(&progress, 2), Noticed::Nothing);
        let rested = json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "autonomous-turn-1", "state": "completed" });
        assert_eq!(tasks.hear(&rested, 3), Noticed::Rested);
        assert!(!tasks.busy());
        assert_eq!(tasks.hear(&json!({ "sessionUpdate": "plan", "entries": [] }), 4), Noticed::Nothing);
    }

    #[test]
    fn finished_tasks_beyond_a_few_are_forgotten_and_running_ones_never_are() {
        let mut tasks = Tasks::default();
        for at in 0..12_u64 {
            let id = format!("b{at}");
            let spawned =
                json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": id, "name": id, "taskType": "shell" });
            tasks.hear(&spawned, at);
            if at < 10 {
                tasks.hear(
                    &json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": id, "state": "failed" }),
                    at,
                );
            }
        }
        let listed = tasks.listed();
        assert_eq!(listed.len(), KEPT);
        assert_eq!(listed[0].task.id, "b11");
        assert_eq!(listed[1].task.id, "b10");
        assert!(listed[2..].iter().all(|known| known.task.state == TaskState::Failed));
    }

    #[test]
    fn waiting_label_summarizes_one_or_many_live_background_tasks() {
        let mut tasks = Tasks::default();
        assert_eq!(tasks.waiting_label(), None);
        tasks.hear(
            &json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "a1", "name": "Split desk", "taskType": "subagent" }),
            10,
        );
        assert_eq!(tasks.waiting_label().as_deref(), Some("Split desk"));
        tasks.hear(
            &json!({ "sessionUpdate": "async_task_progress", "asyncTaskId": "a1", "description": "Running tests" }),
            15,
        );
        assert_eq!(tasks.waiting_label().as_deref(), Some("Split desk \u{00b7} Running tests"));
        tasks.hear(
            &json!({ "sessionUpdate": "async_task_spawned", "asyncTaskId": "a2", "name": "Split github", "taskType": "subagent" }),
            20,
        );
        assert_eq!(tasks.waiting_label().as_deref(), Some("2 running \u{00b7} Split desk"));
        tasks.hear(
            &json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "a1", "state": "completed" }),
            30,
        );
        assert_eq!(tasks.waiting_label().as_deref(), Some("Split github"));
        tasks.hear(
            &json!({ "sessionUpdate": "async_task_state_update", "asyncTaskId": "a2", "state": "completed" }),
            40,
        );
        assert_eq!(tasks.waiting_label(), None);
    }

    #[test]
    fn daemon_flagged_tasks_are_recorded_with_daemon_kind() {
        let mut tasks = Tasks::default();
        tasks.hear(
            &json!({
                "sessionUpdate": "async_task_spawned",
                "asyncTaskId": "d1",
                "name": "Dev watcher",
                "taskType": "shell",
                "isDaemon": true
            }),
            10,
        );
        assert_eq!(tasks.listed()[0].task.kind, "daemon");
    }

    #[test]
    fn child_session_updates_surface_in_background_tasks_until_idle() {
        let mut tasks = Tasks::default();
        let started = json!({
            "sessionUpdate": "tool_call",
            "title": "Build iOS archive",
            "_meta": { "opencode/child-session": { "title": "iOS Release Agent" } }
        });
        assert_eq!(tasks.hear_child_session("ses_child_1", &started, 100), Noticed::Listed);
        assert!(tasks.busy());
        assert!(tasks.has_live_subagent());
        assert_eq!(tasks.waiting_label().as_deref(), Some("iOS Release Agent \u{00b7} Build iOS archive"));

        let idle = json!({ "sessionUpdate": "state_update", "state": "idle" });
        assert_eq!(tasks.hear_child_session("ses_child_1", &idle, 250), Noticed::Listed);
        assert!(!tasks.busy());
        let listed = tasks.listed();
        assert_eq!(listed[0].task.state, TaskState::Completed);
        assert_eq!(listed[0].task.ended_ms, 250);
    }
}
