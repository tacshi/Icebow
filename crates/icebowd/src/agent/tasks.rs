use std::{
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use icebow_proto::{Task, TaskState};
use serde_json::Value;

const KEPT: usize = 8;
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

#[derive(Default)]
pub(super) struct Tasks {
    all: Vec<Listed>,
    own_turn: Option<String>,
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

impl Tasks {
    /// Tracks activity emitted on a non-main child session ID (such as OpenCode background
    /// subagents) so it surfaces in Background Tasks and keeps the session visibly Working.
    pub(super) fn hear_child_session(&mut self, child_id: &str, update: &Value, now_ms: u64) -> Noticed {
        let child_id = child_id.trim();
        if child_id.is_empty() {
            return Noticed::Nothing;
        }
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
        let Some(id) = update["asyncTaskId"].as_str() else { return Noticed::Nothing };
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

    fn trim(&mut self) {
        self.all.sort_by_key(|known| (!live(known.task.state), std::cmp::Reverse(known.task.since_ms)));
        let live = self.all.iter().filter(|known| live(known.task.state)).count();
        self.all.truncate(live.max(KEPT));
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
    use serde_json::json;

    use super::*;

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
