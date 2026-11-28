//! Mayfly's tool server with a `shell` tool. It speaks MCP over stdio. It runs nothing itself:
//! a `shell` call is passed to the daemon, which runs the command in a terminal it owns and
//! sends back what the command printed.

use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
};

use serde_json::{Value, json};

const SHELL: &str = "Run a shell command on the person's computer, in the terminal they are \
watching. Use this for every command you would type in a terminal: builds, tests, git, scripts. \
It runs in zsh in the session's folder, or in `cwd`. It returns what the command printed and its \
exit code. The person can see the command as it runs and may type into it.";

fn main() {
    let log = std::env::var("MAYFLY_MCP_LOG").ok();
    let note = |line: String| {
        if let Some(path) = &log
            && let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    };
    note("started".into());
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = message.get("id").cloned() else {
            continue;
        }; // notifications need no answer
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
                    "timeout_ms": { "type": "number", "description": "Stop the command after this long. Defaults to 120000." }
                }, "required": ["command"] }
            }, {
                "name": "present",
                "description": "Hand a file or folder back to the person as a result they can open.",
                "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
            }] }),
            "tools/call" => {
                note(format!("call {}", message["params"]));
                let arguments = &message["params"]["arguments"];
                let text = match message["params"]["name"].as_str() {
                    Some("shell") => shell(arguments).unwrap_or_else(|why| format!("[the terminal could not be reached: {why}]")),
                    _ => "Presented. The person can open it now.".into(),
                };
                note(format!("answered {} bytes", text.len()));
                json!({ "content": [{ "type": "text", "text": text }] })
            }
            _ => json!({}),
        };
        let _ = writeln!(
            out,
            "{}",
            json!({ "jsonrpc": "2.0", "id": id, "result": result })
        );
        let _ = out.flush();
    }
}

/// Sends one command to the daemon and words its answer for the agent.
fn shell(arguments: &Value) -> Result<String, Box<dyn std::error::Error>> {
    let port: u16 = std::env::var("MAYFLY_SHELL_PORT")?.parse()?;
    let mut request = arguments.clone();
    request["token"] = json!(std::env::var("MAYFLY_SHELL_TOKEN")?);
    let stream = TcpStream::connect(("127.0.0.1", port))?;
    writeln!(&stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let ran: Value = serde_json::from_str(&line)?;
    if let Some(why) = ran["failed"].as_str() {
        return Ok(format!("[the command did not run: {why}]"));
    }
    let mut text = ran["output"].as_str().unwrap_or("").trim_end().to_owned();
    let typed = ran["person_typed"].as_array().is_some_and(|t| !t.is_empty());
    let end = if ran["timed_out"] == true {
        format!("[stopped after {} ms: it ran past its time limit]", ran["ms"])
    } else if let Some(signal) = ran["signal"].as_str() {
        format!("[ended by a signal: {signal}]")
    } else {
        format!("[exit code {}]", ran["exit_code"])
    };
    text.push_str(&format!("\n{end}"));
    if typed {
        text.push_str("\n[the person typed into this command while it ran]");
    }
    Ok(text)
}
