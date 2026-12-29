//! What Kimi Code's subagents do, which it tells nothing of over ACP: read from the log it keeps of each
//! agent of a session (`<home>/sessions/<workspace>/<session>/agents/<agent>/wire.jsonl`), and said as
//! the updates an ACP v2 agent tells of its own with. The log of the agent that starts a subagent says
//! when that one starts and ends, and the subagent's own log says what it is asked and does.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};

use super::{
    super::journal::{self, Tail},
    told::{self, Held, Told},
};

/// The agent of the session itself.
const MAIN: &str = "main";
const LOG: &str = "wire.jsonl";

pub(super) struct Logs {
    /// Where each session has a folder, in one of its workspace.
    kept: PathBuf,
    session: String,
    /// Where the session works, which paths are told from.
    folder: PathBuf,
    /// Only what is written from then on, in milliseconds, is news.
    since: u64,
    /// The folder of the session's agents, once there is one.
    agents: Option<PathBuf>,
    /// By its name, which stands for the session of a subagent here.
    known: BTreeMap<String, Agent>,
    launches: Held,
    /// The calls that are known to have started a subagent.
    started: HashSet<String>,
}

struct Agent {
    log: Tail,
    /// The agent that started it.
    by: String,
    /// When it was started, before which its log is of an earlier time.
    since: u64,
    works: bool,
    /// Whether the one that started it goes on only once it ends.
    waited_for: bool,
}

/// Where Kimi Code keeps its sessions, run with `home` as what its environment says of that.
pub(super) fn sessions(home: Option<PathBuf>) -> Option<PathBuf> {
    let home = home.or_else(|| std::env::var_os("KIMI_CODE_HOME").map(PathBuf::from));
    let home = home.or_else(|| crate::projects::home_dir().map(|home| home.join(".kimi-code")))?;
    Some(home.join("sessions"))
}

impl Logs {
    /// Those of `session` kept in `kept`, which works in `folder`, from `now_ms` on.
    pub(super) fn new(kept: PathBuf, session: &str, folder: &Path, now_ms: u64) -> Self {
        let mut logs = Self {
            kept,
            session: session.to_owned(),
            folder: folder.to_owned(),
            since: now_ms,
            agents: None,
            known: BTreeMap::new(),
            launches: Held::default(),
            started: HashSet::new(),
        };
        if logs.found()
            && let Some(main) = logs.known.get_mut(MAIN)
        {
            main.log.skip_to_end();
        }
        logs
    }

    /// Whether the session has logs, which it may get only with its first message.
    fn found(&mut self) -> bool {
        if self.agents.is_some() {
            return true;
        }
        let workspaces = std::fs::read_dir(&self.kept).into_iter().flatten().flatten();
        let mut agents =
            workspaces.filter_map(|at| Some(journal::folder_of(&at.path(), &self.session)?.join("agents")));
        let Some(agents) = agents.find(|agents| agents.join(MAIN).join(LOG).is_file()) else { return false };
        let log = Tail::new(agents.join(MAIN).join(LOG));
        let main = Agent { log, by: String::new(), since: self.since, works: false, waited_for: false };
        self.known.insert(MAIN.to_owned(), main);
        self.agents = Some(agents);
        true
    }

    /// Whether there may be news in them.
    pub(super) fn growing(&self) -> bool {
        !self.launches.is_empty() || self.known.values().any(|agent| agent.works)
    }

    /// What there is to hear in place of `update`, when it is of a call that starts subagents: nothing,
    /// for the logs tell of those. A call they tell nothing of is shown as it is, once it has ended.
    pub(super) fn hear(&mut self, update: &Value) -> Option<Vec<Told>> {
        if !self.found() {
            return None;
        }
        self.launches.hold(update, starts)?;
        if told::ending(update).is_none() {
            return Some(Vec::new());
        }
        let id = update["toolCallId"].as_str()?;
        let mut told = self.read();
        let mut call = self.launches.release(id)?;
        // Kimi Code puts the turn before what the call goes by in its logs.
        if !self.started.remove(id.split_once(':').map_or(id, |(_, id)| id)) {
            call["name"] = json!("Agent");
            told.push(Told::new(None, call));
        }
        Some(told)
    }

    /// What the logs say since they were last read.
    pub(super) fn read(&mut self) -> Vec<Told> {
        let mut told = Vec::new();
        if !self.found() {
            return told;
        }
        let mut read = HashSet::new();
        // Reading one may tell of others.
        while let Some(next) =
            self.known.iter().find(|(name, agent)| (agent.works || *name == MAIN) && !read.contains(*name))
        {
            let name = next.0.clone();
            self.read_log(&name, &mut told);
            read.insert(name);
        }
        told
    }

    /// What the logs say once the agent's turn is over, with which the subagents it waited for end too.
    pub(super) fn turn_over(&mut self) -> Vec<Told> {
        let mut told = self.read();
        let waited: Vec<String> = self.known.keys().filter(|name| self.turn_waits_for(name)).cloned().collect();
        for name in waited {
            self.ended(&name, told::idle("cancelled", None), &mut told);
        }
        told
    }

    fn turn_waits_for(&self, name: &str) -> bool {
        self.known.get(name).is_some_and(|agent| {
            agent.works && agent.waited_for && (agent.by == MAIN || self.turn_waits_for(&agent.by))
        })
    }

    fn read_log(&mut self, name: &str, told: &mut Vec<Told>) {
        let Some(agent) = self.known.get_mut(name) else { return };
        let since = agent.since;
        for line in agent.log.lines() {
            let Ok(record) = serde_json::from_str::<Value>(&line) else { continue };
            if record["time"].as_u64().is_none_or(|time| time >= since) {
                self.hear_record(name, &record, told);
            }
        }
    }

    fn hear_record(&mut self, name: &str, record: &Value, told: &mut Vec<Told>) {
        let of = Some(name).filter(|name| *name != MAIN);
        match (record["type"].as_str().unwrap_or_default(), record["subagentId"].as_str(), of) {
            ("subagent.spawned", Some(subagent), _) => self.spawned(name, subagent, record, told),
            ("subagent.started", Some(subagent), _) => {
                let Some(agent) = self.known.get_mut(subagent).filter(|agent| !agent.works) else { return };
                agent.works = true;
                told.push(Told::new(of, told::subagent(subagent, &Value::Null, &Value::Null, told::running())));
            }
            ("subagent.completed", Some(subagent), _) => {
                self.read_log(subagent, told);
                let answer = record["resultSummary"].as_str().filter(|answer| !answer.trim().is_empty());
                told.extend(answer.map(|answer| Told::new(of, told::answered(subagent, answer))));
                self.ended(subagent, told::idle("end_turn", None), told);
            }
            ("subagent.failed", Some(subagent), _) => {
                self.read_log(subagent, told);
                self.ended(subagent, told::idle("error", record["error"].as_str()), told);
            }
            ("subagent.cancelled", Some(subagent), _) => {
                self.read_log(subagent, told);
                self.ended(subagent, told::idle("cancelled", None), told);
            }
            ("turn.prompt", _, Some(own)) => {
                let task = told::words(&record["input"]);
                told.extend(task.map(|task| Told::new(of, told::asked(own, &task))));
            }
            ("context.append_loop_event", _, Some(_)) if record["event"]["type"] == "tool.call" => {
                told.push(Told::new(of, self.call(&record["event"])));
            }
            _ => {}
        }
    }

    fn spawned(&mut self, by: &str, subagent: &str, record: &Value, told: &mut Vec<Told>) {
        let Some(home) = self.agents.as_deref().and_then(|agents| journal::folder_of(agents, subagent)) else { return };
        let since = record["time"].as_u64().unwrap_or(self.since);
        let agent = self.known.entry(subagent.to_owned()).or_insert_with(|| Agent {
            log: Tail::new(home.join(LOG)),
            by: String::new(),
            since,
            works: false,
            waited_for: false,
        });
        agent.by = by.to_owned();
        agent.works = true;
        agent.waited_for = record["runInBackground"] != true;
        self.started.extend(record["parentToolCallId"].as_str().map(str::to_owned));
        let role = &record["subagentName"];
        let title = if record["description"].is_string() { &record["description"] } else { role };
        let of = Some(by).filter(|by| *by != MAIN);
        told.push(Told::new(of, told::subagent(subagent, title, role, told::running())));
    }

    fn ended(&mut self, subagent: &str, state: Value, told: &mut Vec<Told>) {
        let Some(agent) = self.known.get_mut(subagent) else { return };
        agent.works = false;
        let of = Some(agent.by.as_str()).filter(|by| *by != MAIN);
        told.push(Told::new(of, told::subagent(subagent, &Value::Null, &Value::Null, state)));
    }

    /// A call that a subagent made.
    fn call(&self, made: &Value) -> Value {
        let given = made["args"].as_object().into_iter().flatten();
        let given: Map<String, Value> =
            given.map(|(key, arg)| (key.clone(), journal::from_folder(arg, &self.folder))).collect();
        json!({ "sessionUpdate": "tool_call", "toolCallId": made["toolCallId"], "name": made["name"],
            "title": made["name"], "status": "in_progress", "rawInput": given })
    }
}

/// Whether `call` starts subagents, which are told by what they are given: only the first Kimi Code tells of
/// a call may name its tool.
fn starts(call: &Value) -> bool {
    let given = |key: &str| call["rawInput"][key].is_string();
    matches!(call["title"].as_str(), Some("Agent" | "AgentSwarm"))
        || call["kind"] == "other" && given("description") && (given("prompt") || given("prompt_template"))
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    /// A session of Kimi Code's, which works in `work`.
    struct Kept {
        home: PathBuf,
        now_ms: u64,
    }

    impl Kept {
        fn new(name: &str) -> Self {
            let home = std::env::temp_dir().join(format!("icebow-kimi-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            Self { home, now_ms: 1000 }
        }

        fn write(&mut self, agent: &str, mut record: Value) {
            self.now_ms += 1;
            record["time"] = json!(self.now_ms);
            let folder = self.home.join("sessions").join("wd_tides").join("s1").join("agents").join(agent);
            std::fs::create_dir_all(&folder).unwrap();
            let mut log = std::fs::OpenOptions::new().create(true).append(true).open(folder.join(LOG)).unwrap();
            writeln!(log, "{record}").unwrap();
        }

        fn spawn(&mut self, by: &str, subagent: &str, call: &str, background: bool) {
            self.write(
                by,
                json!({ "type": "subagent.spawned", "subagentId": subagent, "subagentName": "explore",
                "parentToolCallId": call, "description": "Count tides", "runInBackground": background }),
            );
        }

        fn ask(&mut self, subagent: &str, task: &str) {
            self.write(subagent, json!({ "type": "turn.prompt", "input": [{ "type": "text", "text": task }] }));
        }

        fn work(&self) -> PathBuf {
            self.home.join("work")
        }

        fn logs(&self) -> Logs {
            Logs::new(sessions(Some(self.home.clone())).unwrap(), "s1", &self.work(), self.now_ms)
        }
    }

    impl Drop for Kept {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.home);
        }
    }

    fn launch(status: &str) -> Value {
        let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "2:call_1", "status": status });
        if status == "pending" {
            update["sessionUpdate"] = json!("tool_call");
            update["title"] = json!("Agent");
        }
        update
    }

    /// What is told, in short: the session, and what is said there of which one.
    fn short(told: &[Told]) -> Vec<String> {
        let line = |told: &Told| {
            let (of, update) = (told.of.as_deref().unwrap_or("-"), &told.update);
            let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
            let said = match update["sessionUpdate"].as_str().unwrap() {
                "subagent_update" => {
                    let (who, state) = (text(&update["sessionId"]), &update["state"]);
                    format!("{who} {} {}", text(&state["state"]), text(&state["stopReason"]))
                }
                "session_message" => {
                    let who = format!("{}>{}", text(&update["senderSessionId"]), text(&update["recipientSessionId"]));
                    format!("{who} {}", text(&update["content"][0]["text"]))
                }
                _ => format!("{} {}", text(&update["title"]), text(&update["rawInput"]["file_path"])),
            };
            format!("{of}: {}", said.trim())
        };
        told.iter().map(line).collect()
    }

    #[test]
    fn a_subagent_is_told_of_from_the_logs_and_not_by_its_call() {
        let mut kept = Kept::new("told");
        kept.write(MAIN, json!({ "type": "subagent.spawned", "subagentId": "agent-0", "parentToolCallId": "old" }));
        kept.ask("agent-1", "An earlier task.");
        let mut logs = kept.logs();
        assert!(!logs.growing());
        assert_eq!(logs.hear(&launch("pending")), Some(Vec::new()));
        assert!(logs.growing());
        kept.spawn(MAIN, "agent-1", "call_1", false);
        kept.ask("agent-1", "Count them.");
        let path = kept.work().join("tides.csv");
        let read = json!({ "type": "tool.call", "toolCallId": "r1", "name": "Read", "args": { "file_path": path } });
        kept.write("agent-1", json!({ "type": "context.append_loop_event", "event": read }));
        let told = logs.read();
        assert_eq!(short(&told), ["-: agent-1 running", "agent-1: >agent-1 Count them.", "agent-1: Read tides.csv"]);
        assert_eq!(
            (&told[0].update["title"], &told[0].update["description"]),
            (&json!("Count tides"), &json!("explore"))
        );
        kept.write(MAIN, json!({ "type": "subagent.completed", "subagentId": "agent-1", "resultSummary": "Three." }));
        let ended = logs.hear(&launch("completed")).unwrap();
        assert_eq!(short(&ended), ["-: agent-1> Three.", "-: agent-1 idle end_turn"]);
        assert!(!logs.growing());
    }

    #[test]
    fn subagents_that_others_start_and_those_that_fail_are_told_of_where_they_were_started() {
        let mut kept = Kept::new("nested");
        kept.write(MAIN, json!({ "type": "metadata" }));
        let mut logs = kept.logs();
        kept.spawn(MAIN, "agent-1", "call_1", false);
        kept.spawn("agent-1", "agent-2", "call_9", false);
        kept.write("agent-1", json!({ "type": "subagent.failed", "subagentId": "agent-2", "error": "Overloaded" }));
        let told = logs.read();
        assert_eq!(short(&told), ["-: agent-1 running", "agent-1: agent-2 running", "agent-1: agent-2 idle error"]);
        assert_eq!(told[2].update["state"]["error"]["message"], "Overloaded");
    }

    #[test]
    fn a_turn_that_ends_takes_the_subagents_it_waited_for_with_it_and_no_other() {
        let mut kept = Kept::new("over");
        // Its logs may be there only once it is asked something.
        let mut logs = kept.logs();
        kept.spawn(MAIN, "agent-1", "call_1", false);
        kept.spawn(MAIN, "agent-2", "call_2", true);
        kept.spawn("agent-2", "agent-3", "call_3", false);
        let told = short(&logs.turn_over());
        assert_eq!(told.last().map(String::as_str), Some("-: agent-1 idle cancelled"));
        assert_eq!(told.len(), 4, "{told:?}");
        assert!(logs.growing());
        kept.write(MAIN, json!({ "type": "subagent.cancelled", "subagentId": "agent-2" }));
        assert_eq!(short(&logs.read()), ["-: agent-2 idle cancelled"]);
    }

    #[test]
    fn a_call_the_logs_say_nothing_of_is_shown_once_it_has_ended_or_as_it_is_without_logs() {
        let mut kept = Kept::new("silent");
        let mut logs = kept.logs();
        assert_eq!(logs.hear(&launch("pending")), None);
        kept.write(MAIN, json!({ "type": "metadata" }));
        assert_eq!(logs.hear(&launch("pending")), Some(Vec::new()));
        let given = json!({ "prompt": "Count them.", "description": "Count tides" });
        let mut called = launch("in_progress");
        called["title"] = json!("Launching explore agent: Count tides");
        called["rawInput"] = given.clone();
        assert_eq!(logs.hear(&called), Some(Vec::new()));
        let shown = logs.hear(&launch("failed")).unwrap();
        let [Told { of: None, update }] = &shown[..] else { panic!("the call: {shown:?}") };
        assert_eq!(
            (&update["name"], &update["status"], &update["rawInput"]),
            (&json!("Agent"), &json!("failed"), &given)
        );
        called["kind"] = json!("other");
        assert!(logs.hear(&called).is_some(), "it is known by what it is given");
        let other = json!({ "sessionUpdate": "tool_call", "toolCallId": "2:r", "title": "Read", "kind": "read" });
        assert_eq!(logs.hear(&other), None);
    }
}
