//! Tern's own tools for a session's agent, over MCP on standard input and output
//! (`docs/agent-adapter.md`, "Tools"). The host names this program to each agent it starts.
//! The agent runs it and calls its tools, and each call is passed to the host on this machine,
//! which does the work and asks the person what is theirs to decide.
//!
//! With them an agent has work done in another session: a new one, on this computer or another
//! of the person's, in folders it names and with an agent it names, or one that is there
//! already, which it messages. It hears what that session's agent says back.
//!
//! The messages are written by hand, as the agent's own are (`acp`): a few of MCP's, as JSON.

use std::{
    io::{BufRead, Write},
    path::Path,
};

use serde_json::{Value, json};
use tern_proto::{Call, Described, Errand, ErrandState, SessionId, SessionState};

/// What the tools are called together: an agent names each with this in front.
pub(super) const SERVER: &str = "tern";

/// The tools, as an agent calls them.
const LIST: &str = "list_computers";
const START: &str = "start_session";
const MESSAGE: &str = "message_session";
const WAIT: &str = "wait_for_session";

/// The version of MCP this speaks when an agent names none.
const MCP: &str = "2025-06-18";

/// Whether `title` is how an agent names one of these tools when it reports a call of it or
/// asks to be allowed it: the server, then the tool, as Claude Code writes the two.
pub(super) fn is_named(title: &str) -> bool {
    [LIST, START, MESSAGE, WAIT].iter().any(|tool| title.trim() == format!("mcp__{SERVER}__{tool}"))
}

/// The tools as an agent is told of them. What each says is all an agent knows of when to
/// reach for it.
fn tools() -> Value {
    let seconds = json!({
        "type": "integer",
        "description": "How long to wait before returning, in seconds: 50 if left out, 600 at most. \
                        Keep it under your own time limit for one tool call."
    });
    let computer = json!({
        "type": "string",
        "description": "The computer, by its name as list_computers gives it. Leave it out for this computer."
    });
    json!([
        {
            "name": LIST,
            "description": "Lists the computers where work can be done in Tern: this one, and this person's \
                            other computers paired with it, whatever system each runs. For each: its operating \
                            system, the agents installed on it, its projects (folders, with their paths there) \
                            and its latest sessions, each with its id and where it stands.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": START,
            "description": "Starts a new session to do something, in plain words: a piece of work done by an \
                            agent of its own, with that computer's files and programs. Use it to have work done \
                            on another computer (building, running or testing something on its operating \
                            system), in other folders, or by another agent (Claude Code, Codex: any installed \
                            there). That agent knows nothing of this conversation, so say everything it needs, \
                            and ask it to hand over any file you need back: such files then arrive on this \
                            computer, and the answer says where. The person may be asked to allow this first. \
                            Returns when that session's agent has finished, with what it said, or after \
                            `seconds` with where things stand and an errand id for wait_for_session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "request": { "type": "string", "description": "What to do, in full." },
                    "computer": computer,
                    "folders": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "The folders the session works in, by their whole paths on that computer: \
                                        one or several, the first its working folder. Each becomes one of its \
                                        projects if it is not yet. Leave it out for a folder of its own."
                    },
                    "agent": {
                        "type": "string",
                        "description": "The agent that does it, by its name as list_computers gives it (Claude \
                                        Code, Codex). Leave it out for the one that computer uses."
                    },
                    "seconds": seconds
                },
                "required": ["request"]
            }
        },
        {
            "name": MESSAGE,
            "description": "Says something to a session that is there already, on this computer or another, as \
                            the person would: its agent takes it as its next turn, once any turn it is in has \
                            ended. Use it to ask another piece of work a question, tell it something it needs, \
                            or answer it. Its agent is told that the message is yours, and from which session. \
                            The person may be asked to allow this first. Returns when that turn has ended, with \
                            what its agent said, or after `seconds` with where it stands and an errand id for \
                            wait_for_session.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "session": { "type": "string", "description": "The session's id, as list_computers gives it." },
                    "message": { "type": "string", "description": "What to say to it, in full." },
                    "computer": computer,
                    "seconds": seconds
                },
                "required": ["session", "message"]
            }
        },
        {
            "name": WAIT,
            "description": "Waits for something asked with start_session or message_session that had not \
                            finished: returns when it has, or after `seconds` with where it stands.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "errand": { "type": "string", "description": "The errand id given back." },
                    "seconds": seconds
                },
                "required": ["errand"]
            }
        }
    ])
}

/// An errand as its agent is told of it: where it stands, and what to do next.
fn told(errand: &Errand) -> String {
    let Errand { id, computer, says, .. } = errand;
    let again = format!("Call {WAIT} with errand \"{id}\" to go on waiting for it.");
    let session = match &errand.session {
        Some(session) => format!(" The session is {} on {computer}.", session.0),
        None => String::new(),
    };
    match errand.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this, and has not answered yet. Nothing has been passed \
             on. {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached. {again}"),
        ErrandState::Working | ErrandState::Unknown => {
            format!("It is being worked on, on {computer}. It says: {says}{session} {again}")
        }
        ErrandState::NeedsYou => format!(
            "The agent there is waiting for the person to allow something: {says} They can answer it in Tern, \
             where {computer}'s sessions are listed.{session} {again}"
        ),
        ErrandState::Refused | ErrandState::Failed => says.clone(),
        ErrandState::Done => {
            let said = errand.answer.as_deref().unwrap_or(says).trim();
            let mut all = format!("It is done, on {computer}.{session} Its agent said:\n\n{said}");
            if !errand.files.is_empty() {
                all.push_str("\n\nThe files it handed over are now on this computer:");
                for file in &errand.files {
                    all.push_str(&format!("\n- {file}"));
                }
            }
            all
        }
    }
}

/// Where a session stands, in a word or two.
fn standing(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "working",
        SessionState::Waiting => "waiting for the person",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

/// The computers as an agent is told of them.
fn listed(computers: &[Described]) -> String {
    let mut all = Vec::new();
    for computer in computers {
        let who = if computer.here { format!("{} (this computer)", computer.name) } else { computer.name.clone() };
        let Some(why) = &computer.unreached else {
            let mut told = vec![format!("{who}, {}", if computer.system.is_empty() { "?" } else { &computer.system })];
            let agents: Vec<String> = computer
                .agents
                .iter()
                .map(|agent| {
                    if computer.usual.as_ref() == Some(agent) { format!("{agent} (its usual)") } else { agent.clone() }
                })
                .collect();
            told.push(match agents.as_slice() {
                [] => "  Agents: none installed".to_owned(),
                agents => format!("  Agents: {}", agents.join(", ")),
            });
            if computer.projects.is_empty() {
                told.push("  Projects: none".to_owned());
            } else {
                told.push("  Projects:".to_owned());
                told.extend(computer.projects.iter().map(|project| format!("  - {}: {}", project.name, project.path)));
            }
            if !computer.sessions.is_empty() {
                told.push("  Latest sessions:".to_owned());
                told.extend(computer.sessions.iter().map(|session| {
                    let title = session.title.split_whitespace().collect::<Vec<_>>().join(" ");
                    let says = session.says.split_whitespace().collect::<Vec<_>>().join(" ");
                    let by = if session.agent.is_empty() { String::new() } else { format!(", {}", session.agent) };
                    format!("  - {} \u{201c}{title}\u{201d} ({}{by}): {says}", session.id.0, standing(session.state))
                }));
            }
            all.push(told.join("\n"));
            continue;
        };
        all.push(format!("{who}: not reached. {why}"));
    }
    let more = if computers.iter().any(|computer| !computer.here) {
        String::new()
    } else {
        "\n\nNo other computer is paired with this one. The person pairs one in Tern's Settings, under Devices."
            .to_owned()
    };
    format!("{}{more}\n\nStart work with {START}, or say something to a session with {MESSAGE}.", all.join("\n\n"))
}

/// One call of a tool, passed to the host whose folder is `home` for the agent of `session`: what
/// the agent is told, and the errand it is about, if it is about one. `Err` is why it could
/// not be done.
fn call(home: &Path, session: &SessionId, name: &str, given: &Value) -> Result<(String, Option<Errand>), String> {
    let text =
        |key: &str| given[key].as_str().map(str::to_owned).ok_or_else(|| format!("{name} needs `{key}`, as text."));
    let maybe = |key: &str| given[key].as_str().map(str::to_owned).filter(|value| !value.trim().is_empty());
    let wait = given["seconds"].as_u64().unwrap_or(0);
    let errand = |answer: Value| {
        let errand: Errand = serde_json::from_value(answer["errand"].clone()).map_err(|why| why.to_string())?;
        Ok((told(&errand), Some(errand)))
    };
    let asked = |text: String, to: Option<SessionId>, folders: Vec<String>, agent: Option<String>| Call::Errand {
        session: session.clone(),
        computer: maybe("computer").unwrap_or_default(),
        text,
        to,
        folders,
        agent,
        wait,
    };
    match name {
        LIST => {
            let answer = tern_client::ask_once(home, Call::Survey {})?;
            let computers: Vec<Described> = serde_json::from_value(answer["computers"].clone()).unwrap_or_default();
            Ok((listed(&computers), None))
        }
        START => {
            // One folder named as text is taken as a list of one.
            let folders = match &given["folders"] {
                Value::Array(all) => all.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Value::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            errand(tern_client::ask_once(home, asked(text("request")?, None, folders, maybe("agent")))?)
        }
        MESSAGE => {
            let to = SessionId(text("session")?.trim().to_owned());
            errand(tern_client::ask_once(home, asked(text("message")?, Some(to), Vec::new(), None))?)
        }
        WAIT => errand(tern_client::ask_once(home, Call::AwaitErrand { errand: text("errand")?, wait })?),
        other => Err(format!("Tern has no tool called {other}.")),
    }
}

/// The answer to one message from the agent, if it wants one. `call` does a tool's work.
fn answer(message: &Value, call: impl Fn(&str, &Value) -> Result<(String, Option<Errand>), String>) -> Option<Value> {
    let method = message["method"].as_str()?;
    // What it only tells us (`notifications/initialized`) wants no answer.
    let id = message.get("id").filter(|id| !id.is_null())?;
    let result = match method {
        "initialize" => json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(MCP),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": SERVER, "title": "Tern", "version": env!("CARGO_PKG_VERSION") }
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let (name, given) =
                (message["params"]["name"].as_str().unwrap_or_default(), &message["params"]["arguments"]);
            // A tool that could not do its work says so as its result: the agent reads why.
            let (text, errand, failed) = match call(name, given) {
                Ok((text, errand)) => (text, errand, false),
                Err(why) => (why, None, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": failed, "_meta": { SERVER: errand } })
        }
        other => {
            let error = json!({ "code": -32601, "message": format!("Tern\u{2019}s tools do not offer {other}") });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// Serves Tern's tools to the agent of `session` on standard input and output, a message a
/// line, until the agent closes its end. Each call is passed to the host whose folder is `home`.
pub fn serve_tools(home: &Path, session: &str) {
    let session = SessionId(session.to_owned());
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(reply) = answer(&message, |name, given| call(home, &session, name, given)) {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tern_proto::{Project, ProjectId, SessionSummary};

    use super::*;

    fn errand(state: ErrandState, says: &str) -> Errand {
        Errand {
            id: "e3".into(),
            computer: "The studio PC".into(),
            session: None,
            state,
            says: says.into(),
            answer: None,
            files: Vec::new(),
        }
    }

    fn none(_: &str, _: &Value) -> Result<(String, Option<Errand>), String> {
        Err("no host in this test".into())
    }

    #[test]
    fn an_agent_is_greeted_in_the_version_it_names_and_told_the_tools() {
        let hello =
            json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } });
        let greeted = answer(&hello, none).unwrap();
        assert_eq!(greeted["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(greeted["result"]["serverInfo"]["name"], "tern");
        // What it only tells wants no answer.
        assert!(answer(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), none).is_none());
        let listed = answer(&json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }), none).unwrap();
        let names: Vec<&str> =
            listed["result"]["tools"].as_array().unwrap().iter().filter_map(|tool| tool["name"].as_str()).collect();
        assert_eq!(names, [LIST, START, MESSAGE, WAIT]);
        let unknown = answer(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }), none).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn a_call_answers_with_words_and_says_when_it_failed() {
        let asked =
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": START, "arguments": {} } });
        let failed = answer(&asked, none).unwrap();
        assert_eq!(failed["result"]["isError"], true);
        assert_eq!(failed["result"]["content"][0]["text"], "no host in this test");
        let went = |_: &str, _: &Value| {
            let done = errand(ErrandState::Done, "Built.");
            Ok((told(&done), Some(done)))
        };
        let done = answer(&asked, went).unwrap();
        assert_eq!(done["result"]["isError"], false);
        assert_eq!(done["result"]["_meta"]["tern"]["state"], "done");
        assert_eq!(done["result"]["content"][0]["text"], "It is done, on The studio PC. Its agent said:\n\nBuilt.");
    }

    #[test]
    fn an_errand_not_over_says_how_to_go_on_waiting_and_one_that_is_says_what_came_of_it() {
        let again = "Call wait_for_session with errand \"e3\" to go on waiting for it.";
        assert!(told(&errand(ErrandState::Asking, "")).ends_with(again));
        let mut working = errand(ErrandState::Working, "Compiling.");
        working.session = Some(SessionId("w7".into()));
        assert_eq!(
            told(&working),
            format!(
                "It is being worked on, on The studio PC. It says: Compiling. The session is w7 on The studio PC. {again}"
            )
        );
        assert_eq!(told(&errand(ErrandState::Refused, "The person said no.")), "The person said no.");
        let mut done = errand(ErrandState::Done, "Built.");
        done.answer = Some("Built it, in full.".into());
        done.files = vec!["/home/received/w1/setup.exe".into()];
        assert_eq!(
            told(&done),
            "It is done, on The studio PC. Its agent said:\n\nBuilt it, in full.\n\nThe files it handed over are now \
             on this computer:\n- /home/received/w1/setup.exe"
        );
    }

    #[test]
    fn the_tools_are_known_by_the_names_an_agent_gives_them() {
        assert!(is_named("mcp__tern__start_session"));
        assert!(is_named(" mcp__tern__list_computers "));
        assert!(is_named("mcp__tern__message_session"));
        // A command that only mentions one is not one.
        assert!(!is_named("echo mcp__tern__start_session"));
        assert!(!is_named("start_session"));
    }

    #[test]
    fn each_computer_is_told_with_its_agents_projects_and_sessions_and_one_not_reached_says_why() {
        let session = SessionSummary {
            id: SessionId("w2".into()),
            title: "Fix the\ntax totals".into(),
            projects: Vec::new(),
            state: SessionState::Done,
            says: "Fixed them.".into(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: "Codex".into(),
            since_ms: 0,
            turns: 1,
            archived: false,
        };
        let mac = Described {
            name: "The Mac".into(),
            here: true,
            system: "macOS".into(),
            agents: vec!["Claude Code".into(), "Codex".into()],
            usual: Some("Claude Code".into()),
            projects: vec![Project {
                id: ProjectId("p1".into()),
                name: "web".into(),
                path: "/Users/me/web".into(),
                repository: true,
            }],
            sessions: vec![session],
            ..Described::default()
        };
        let pc = Described {
            name: "The studio PC".into(),
            unreached: Some("It did not answer.".into()),
            ..Described::default()
        };
        assert_eq!(
            listed(&[mac.clone(), pc]),
            "The Mac (this computer), macOS\n  Agents: Claude Code (its usual), Codex\n  Projects:\n  - web: \
             /Users/me/web\n  Latest sessions:\n  - w2 \u{201c}Fix the tax totals\u{201d} (done, Codex): Fixed them.\n\n\
             The studio PC: not reached. It did not answer.\n\nStart work with start_session, or say something to \
             a session with message_session."
        );
        assert!(listed(&[mac]).contains("No other computer is paired with this one."));
    }
}
