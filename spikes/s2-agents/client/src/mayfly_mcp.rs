//! The tool server Mayfly would add to every agent session, cut down to one tool. It speaks MCP
//! over stdio and writes each call to the file `MAYFLY_MCP_LOG` names, so the spike can see
//! that an agent reached it.

use std::io::{BufRead, Write};

use serde_json::{Value, json};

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
                "name": "present",
                "description": "Hand a file or folder back to the person as a result they can open.",
                "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }
            }] }),
            "tools/call" => {
                note(format!("call {}", message["params"]));
                json!({ "content": [{ "type": "text", "text": "Presented. The person can open it now." }] })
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
