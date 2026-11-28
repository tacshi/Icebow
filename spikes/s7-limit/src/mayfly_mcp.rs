//! Mayfly's `shell` tool with the write limit on. It speaks MCP over stdio and, for the spike,
//! runs the command itself. `S7_PERSON` (allow or deny) is what a person answers when a command
//! asks to run without the limit. Every call is written to the file `S7_LOG` names.

mod limit;

use std::{
    io::{BufRead, Write},
    path::PathBuf,
};

use limit::{Limit, Runner, caches, git_dirs, short};
use serde_json::{Value, json};

const SHELL: &str = "Run a shell command on the person's computer, in the terminal they are \
watching. Use this for every command you would type in a terminal. It runs in zsh in the \
session's folder, or in `cwd`, and returns what the command printed and its exit code. A command \
may write only inside the session's folders and temporary folders. If it has to write anywhere \
else, call again with `outside_limit` set to true and a one-sentence `reason`: the person is \
asked, and the command runs only if they agree.";

fn main() {
    let work = std::env::var("S7_WORK")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap());
    let person_allows = std::env::var("S7_PERSON").is_ok_and(|answer| answer == "allow");
    let log = std::env::var("S7_LOG").ok();
    let note = |line: Value| {
        if let Some(path) = &log
            && let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    };
    let runner = Runner::start().expect("the limit could not start");
    let limit = Limit {
        work: vec![work.clone()],
        extra: caches().into_iter().chain(git_dirs(&work)).collect(),
    };
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let result = match message["method"].as_str().unwrap_or("") {
            "initialize" => json!({
                "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "mayfly", "version": "0.0.0-spike" }
            }),
            "tools/list" => json!({ "tools": [{
                "name": "shell",
                "description": SHELL,
                "annotations": { "title": "Shell", "readOnlyHint": false, "destructiveHint": true, "openWorldHint": true },
                "inputSchema": { "type": "object", "properties": {
                    "command": { "type": "string", "description": "One shell line." },
                    "cwd": { "type": "string", "description": "The folder to run in. Defaults to the session's folder." },
                    "outside_limit": { "type": "boolean", "description": "Ask the person to let this command write outside the session's folders." },
                    "reason": { "type": "string", "description": "Why it has to, in one sentence. Shown to the person." }
                }, "required": ["command"] }
            }] }),
            "tools/call" => {
                let arguments = &message["params"]["arguments"];
                let command = arguments["command"].as_str().unwrap_or("");
                let cwd = arguments["cwd"].as_str().map_or_else(|| work.clone(), PathBuf::from);
                let outside = arguments["outside_limit"] == true;
                let text = if outside && !person_allows {
                    note(json!({ "command": command, "asked_person": arguments["reason"], "person": "no" }));
                    "[The person was asked and said no. The command did not run.]".to_owned()
                } else {
                    match runner.run(command, &cwd, if outside { None } else { Some(&limit) }) {
                        Err(why) => format!("[the command did not run: {why}]"),
                        Ok(ran) => {
                            let stopped: Vec<String> = ran
                                .denials
                                .iter()
                                .map(|d| format!("{} ({}, by {})", short(&d.path), d.operation.trim_start_matches("file-write-"), d.process))
                                .collect();
                            note(json!({ "command": command, "limited": !outside, "asked_person": if outside { arguments["reason"].clone() } else { Value::Null }, "exit": ran.exit, "ms": ran.ms, "stopped": stopped }));
                            let mut text = format!("{}\n[exit code {}]", ran.output.trim_end(), ran.exit.unwrap_or(-1));
                            if outside {
                                text.push_str("\n[ran without the write limit: the person agreed]");
                            } else if ran.exit != Some(0) && !stopped.is_empty() {
                                // A command that succeeded is not told about writes it did not need.
                                text.push_str(&format!(
                                    "\n[Mayfly's write limit stopped this command from writing: {}. It may write only in {} and temporary folders. If it must write there, call shell again with outside_limit true and a reason. The person will be asked.]",
                                    stopped.join("; "),
                                    short(&work.display().to_string())
                                ));
                            }
                            text
                        }
                    }
                };
                json!({ "content": [{ "type": "text", "text": text }] })
            }
            _ => json!({}),
        };
        let _ = writeln!(out, "{}", json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        let _ = out.flush();
    }
}
