//! Tern's own tools for a session's agent, over MCP on standard input and output
//! (`docs/agent-adapter.md`, "Tools"). The host names this program to each agent it starts.
//! The agent runs it and calls its tools, and each call is passed to the host on this machine,
//! which does the work and asks the person what is theirs to decide.
//!
//! The messages are written by hand, as the agent's own are (`acp`): a few of MCP's, as JSON.

use std::{
    io::{BufRead, Write},
    path::Path,
};

use serde_json::{Value, json};
use tern_proto::{Call, Computer, Errand, ErrandState, SessionId};

/// What the tools are called together: an agent names each with this in front.
pub(super) const SERVER: &str = "tern";

/// The tools, as an agent calls them.
const LIST: &str = "list_computers";
const ASK: &str = "ask_computer";
const WAIT: &str = "wait_for_computer";

/// The version of MCP this speaks when an agent names none.
const MCP: &str = "2025-06-18";

/// Whether `title` is how an agent names one of these tools when it reports a call of it or
/// asks to be allowed it: the server, then the tool, as Claude Code writes the two.
pub(super) fn is_named(title: &str) -> bool {
    [LIST, ASK, WAIT].iter().any(|tool| title.trim() == format!("mcp__{SERVER}__{tool}"))
}

/// The tools as an agent is told of them. What each says is all an agent knows of when to
/// reach for it.
fn tools() -> Value {
    let seconds = json!({
        "type": "integer",
        "description": "How long to wait before returning, in seconds: 50 if left out, 600 at most. \
                        Keep it under your own time limit for one tool call."
    });
    json!([
        {
            "name": LIST,
            "description": "Lists this person's other computers that are paired with this one in Tern, by the \
                            names they gave them. Any of them can be asked to do work with ask_computer.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": ASK,
            "description": "Asks one of this person's other computers to do something, in plain words. It starts \
                            a piece of work there, done by that computer's own agent with that computer's files \
                            and programs: use it for work that has to happen on that machine, such as building, \
                            running or testing something on its operating system. That agent knows nothing of \
                            this conversation, so say everything it needs, and ask it to hand over any file you \
                            need back: such files then arrive on this computer, and the answer says where. The \
                            person may be asked to allow this first. Returns when that computer has finished, or \
                            after `seconds` with where things stand and an errand id for wait_for_computer.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "computer": { "type": "string", "description": "The computer's name, as list_computers gives it." },
                    "request": { "type": "string", "description": "What to do there, in full." },
                    "seconds": seconds
                },
                "required": ["computer", "request"]
            }
        },
        {
            "name": WAIT,
            "description": "Waits for something asked with ask_computer that had not finished: returns when it \
                            has, or after `seconds` with where it stands.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "errand": { "type": "string", "description": "The errand id ask_computer gave." },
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
    match errand.state {
        ErrandState::Asking => format!(
            "The person is being asked whether {computer} may be asked this, and has not answered yet. Nothing \
             has been sent. {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached. {again}"),
        ErrandState::Working | ErrandState::Unknown => format!("{computer} is working on it. It says: {says} {again}"),
        ErrandState::NeedsYou => format!(
            "{computer}'s agent is waiting for the person to allow something there: {says} They can answer it in \
             Tern, where that computer's sessions are listed. {again}"
        ),
        ErrandState::Refused | ErrandState::Failed => says.clone(),
        ErrandState::Done => {
            let said = errand.answer.as_deref().unwrap_or(says).trim();
            let mut all = format!("{computer} finished. Its agent said:\n\n{said}");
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

/// The computers as an agent is told of them.
fn listed(computers: &[Computer]) -> String {
    if computers.is_empty() {
        return "No other computer is paired with this one. The person pairs one in Tern's Settings, under Devices."
            .to_owned();
    }
    let names: Vec<String> = computers.iter().map(|computer| format!("- {}", computer.name)).collect();
    format!("This person's other computers:\n{}\n\nAsk one with {ASK}.", names.join("\n"))
}

/// One call of a tool, passed to the host whose folder is `home` for the agent of `session`: what
/// the agent is told, and the errand it is about, if it is about one. `Err` is why it could
/// not be done.
fn call(home: &Path, session: &SessionId, name: &str, given: &Value) -> Result<(String, Option<Errand>), String> {
    let text =
        |key: &str| given[key].as_str().map(str::to_owned).ok_or_else(|| format!("{name} needs `{key}`, as text."));
    let wait = given["seconds"].as_u64().unwrap_or(0);
    let errand = |answer: Value| {
        let errand: Errand = serde_json::from_value(answer["errand"].clone()).map_err(|why| why.to_string())?;
        Ok((told(&errand), Some(errand)))
    };
    match name {
        LIST => {
            let answer = tern_client::ask_once(home, Call::Computers {})?;
            let computers: Vec<Computer> = serde_json::from_value(answer["computers"].clone()).unwrap_or_default();
            Ok((listed(&computers), None))
        }
        ASK => {
            let asked =
                Call::Errand { session: session.clone(), computer: text("computer")?, text: text("request")?, wait };
            errand(tern_client::ask_once(home, asked)?)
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
    use super::*;

    fn errand(state: ErrandState, says: &str) -> Errand {
        Errand {
            id: "e3".into(),
            computer: "The studio PC".into(),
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
        assert_eq!(names, [LIST, ASK, WAIT]);
        let unknown = answer(&json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" }), none).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
    }

    #[test]
    fn a_call_answers_with_words_and_says_when_it_failed() {
        let asked =
            json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": ASK, "arguments": {} } });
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
        assert_eq!(done["result"]["content"][0]["text"], "The studio PC finished. Its agent said:\n\nBuilt.");
    }

    #[test]
    fn an_errand_not_over_says_how_to_go_on_waiting_and_one_that_is_says_what_came_of_it() {
        let again = "Call wait_for_computer with errand \"e3\" to go on waiting for it.";
        assert!(told(&errand(ErrandState::Asking, "")).ends_with(again));
        assert_eq!(
            told(&errand(ErrandState::Working, "Compiling.")),
            format!("The studio PC is working on it. It says: Compiling. {again}")
        );
        assert_eq!(told(&errand(ErrandState::Refused, "The person said no.")), "The person said no.");
        let mut done = errand(ErrandState::Done, "Built.");
        done.answer = Some("Built it, in full.".into());
        done.files = vec!["/home/received/w1/setup.exe".into()];
        assert_eq!(
            told(&done),
            "The studio PC finished. Its agent said:\n\nBuilt it, in full.\n\nThe files it handed over are now on \
             this computer:\n- /home/received/w1/setup.exe"
        );
    }

    #[test]
    fn the_tools_are_known_by_the_names_an_agent_gives_them() {
        assert!(is_named("mcp__tern__ask_computer"));
        assert!(is_named(" mcp__tern__list_computers "));
        // A command that only mentions one is not one.
        assert!(!is_named("echo mcp__tern__ask_computer"));
        assert!(!is_named("ask_computer"));
    }

    #[test]
    fn with_no_other_computer_the_list_says_how_one_is_added() {
        assert!(listed(&[]).starts_with("No other computer is paired with this one."));
        let one = [Computer {
            id: tern_proto::HostId("aa".into()),
            name: "The studio PC".into(),
            unasked: false,
            reach: Vec::new(),
        }];
        assert_eq!(listed(&one), "This person's other computers:\n- The studio PC\n\nAsk one with ask_computer.");
    }
}
