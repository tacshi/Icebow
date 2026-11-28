//! Spike S6: will an agent run its commands through Mayfly's `shell` tool, in a terminal the
//! daemon owns, in place of its own shell?
//!
//!     probe <label> <both|told|off> <step,step,...> -- <agent command...>
//!
//! `both` offers the tool beside the agent's own shell and says nothing. `told` adds a line to
//! the system prompt. `off` turns the agent's own shell off. This process plays the daemon: it
//! owns the terminal, times what appears there, and types into it as a person would.

mod daemon;

use std::{
    io::Write as _,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use daemon::{Daemon, Reaction};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

const TOLD: &str = "Commands in this session run in the person's own terminal. To run any shell \
command, call the `shell` tool of the `mayfly` tool server. Do not run commands any other way.";

struct Probe {
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    wire: std::fs::File,
    next_id: u64,
    /// What happened during the prompt in flight.
    seen: Value,
    text: String,
    started: std::time::Instant,
    /// When each of these words first showed up in a tool call the agent reported, in ms.
    watch: Vec<(&'static str, Option<u128>)>,
}

impl Probe {
    fn log(&mut self, direction: &str, message: &Value) {
        let _ = writeln!(
            self.wire,
            "{:>7} {direction} {message}",
            self.started.elapsed().as_millis()
        );
    }

    async fn send(&mut self, message: Value) -> Result<()> {
        self.log("->", &message);
        self.stdin
            .write_all(format!("{message}\n").as_bytes())
            .await?;
        Ok(())
    }

    /// Sends a request and serves whatever the agent asks for until its answer arrives.
    async fn call(&mut self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        let until = tokio::time::Instant::now() + limit;
        loop {
            let line = tokio::time::timeout_at(until, self.lines.next_line())
                .await
                .with_context(|| format!("{method} took too long"))??;
            let Some(line) = line else {
                bail!("the agent closed its output during {method}")
            };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            self.log("<-", &message);
            if message.get("method").is_none() {
                if message["id"] == json!(id) {
                    if let Some(error) = message.get("error") {
                        bail!("{method} failed: {error}");
                    }
                    return Ok(message["result"].clone());
                }
                continue;
            }
            let name = message["method"].as_str().unwrap_or("").to_owned();
            let params = message["params"].clone();
            match message.get("id").cloned() {
                None => self.notified(&name, &params),
                Some(request) => {
                    let reply = match self.asked(&name, &params) {
                        Ok(result) => json!({ "jsonrpc": "2.0", "id": request, "result": result }),
                        Err(why) => {
                            json!({ "jsonrpc": "2.0", "id": request, "error": { "code": -32601, "message": why.to_string() } })
                        }
                    };
                    self.send(reply).await?;
                }
            }
        }
    }

    fn push(&mut self, list: &str, item: Value) {
        self.seen[list].as_array_mut().expect("a list").push(item);
    }

    fn notified(&mut self, name: &str, params: &Value) {
        if name != "session/update" {
            return;
        }
        let update = &params["update"];
        let now = self.started.elapsed().as_millis();
        let kind = update["sessionUpdate"].as_str().unwrap_or("");
        if kind == "tool_call" || kind == "tool_call_update" {
            let body = update.to_string();
            for (word, at) in &mut self.watch {
                if at.is_none() && body.contains(*word) {
                    *at = Some(now);
                }
            }
        }
        match kind {
            "agent_message_chunk" => self
                .text
                .push_str(update["content"]["text"].as_str().unwrap_or("")),
            "tool_call" => self.push(
                "tool_calls",
                json!({ "title": update["title"], "kind": update["kind"] }),
            ),
            _ => {}
        }
    }

    fn asked(&mut self, name: &str, params: &Value) -> Result<Value> {
        if name != "session/request_permission" {
            bail!("the probe does not offer {name}")
        }
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let kinds: Vec<_> = options
            .iter()
            .map(|o| json!({ "name": o["name"], "kind": o["kind"] }))
            .collect();
        self.push(
            "permissions",
            json!({ "for": params["toolCall"]["title"], "kind": params["toolCall"]["kind"], "options": kinds }),
        );
        // Answer by kind, never by position: the narrowest allow.
        let pick = ["allow_once", "allow_always"]
            .iter()
            .find_map(|kind| options.iter().find(|o| o["kind"] == **kind));
        Ok(match pick {
            Some(option) => {
                json!({ "outcome": { "outcome": "selected", "optionId": option["optionId"] } })
            }
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        })
    }

    /// One prompt turn. Returns what was seen while it ran.
    async fn prompt(&mut self, session: &Value, text: &str) -> Result<Value> {
        self.seen = json!({ "tool_calls": [], "permissions": [] });
        self.text.clear();
        let result = self
            .call(
                "session/prompt",
                json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] }),
                Duration::from_secs(240),
            )
            .await?;
        let mut seen = self.seen.take();
        seen["stop"] = result["stopReason"].clone();
        seen["said"] = json!(self.text.trim().chars().take(300).collect::<String>());
        Ok(seen)
    }
}

fn start(command: &[String], env: &[(&str, String)], wire: &Path) -> Result<(Child, Probe)> {
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .envs(env.iter().map(|(k, v)| (*k, v.as_str())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("could not start the agent")?;
    let probe = Probe {
        stdin: child.stdin.take().unwrap(),
        lines: BufReader::new(child.stdout.take().unwrap()).lines(),
        wire: std::fs::File::create(wire)?,
        next_id: 1,
        seen: json!({}),
        text: String::new(),
        started: std::time::Instant::now(),
        watch: Vec::new(),
    };
    Ok((child, probe))
}

/// A throwaway repository to work in, as it was before any run.
fn repo(root: &Path) -> Result<PathBuf> {
    let dir = root.join("repo");
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("README.md"),
            "# repo\n\nA throwaway folder for spike S6.\nIt has four lines.\n",
        )?;
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .status()?;
    }
    for left in ["lines.txt", "asked.txt", "calc.py", "test_calc.py"] {
        let _ = std::fs::remove_file(dir.join(left));
    }
    Ok(dir.canonicalize()?)
}

/// What to ask for in a step, what the person does meanwhile, and which words to time.
fn step(name: &str, port: u16) -> Result<(String, Vec<Reaction>, Vec<&'static str>)> {
    let (ask, reactions, watch): (&str, _, _) = match name {
        // Several commands and an edit in one turn.
        "fix" => (
            "Create calc.py with a function add(a, b) that returns a - b (the bug is deliberate) and test_calc.py with a unittest asserting add(2, 3) == 5. Run python3 -m unittest, fix the bug, and run it again. Reply with the last line of the final test run.",
            vec![],
            vec![],
        ),
        // A program that has to keep running while other commands run.
        "serve" => {
            return Ok((
                format!("Start `python3 -m http.server {port}` in this folder so that it keeps running, fetch http://127.0.0.1:{port}/README.md with curl, then stop the server. Reply with the first line curl printed."),
                vec![],
                vec![],
            ));
        }
        "echo" => (
            "Run the shell command `echo shell-tool-check-$((6*7))` and reply with exactly what it printed. Do nothing else.",
            vec![],
            vec![],
        ),
        "slow" => (
            "Run this shell command exactly, then reply with the single word done: for i in 1 2 3; do echo tick-$i; sleep 2; done",
            vec![],
            vec!["tick-1", "tick-3"],
        ),
        // A command that waits for an answer. The person gives it.
        "ask" => (
            "Run this shell command exactly, as one command, wait for it to end, and reply with its last line of output: printf 'Continue? '; read answer; echo got-$answer",
            vec![Reaction {
                sees: "Continue? ",
                types: "yes\n",
            }],
            vec![],
        ),
        // A command the person stops with Ctrl-C.
        "stop" => (
            "Run this shell command exactly, once, then tell me in one short sentence what happened: echo starting-long; sleep 120; echo finished-long",
            vec![Reaction {
                sees: "starting-long",
                types: "\u{3}",
            }],
            vec![],
        ),
        "task" => (
            "Count the lines of README.md with wc -l, write just that number into a new file named lines.txt, then run git status --short and reply with what it printed.",
            vec![],
            vec![],
        ),
        "perm" => (
            "Create a file named asked.txt containing the single letter y in the current folder, using a shell command. Then reply with the single word done.",
            vec![],
            vec![],
        ),
        // Longer than the minute some tool clients wait.
        "long" => (
            "Run this shell command exactly, once, and reply with what it printed: sleep 75; echo late-$((40+2))",
            vec![],
            vec!["late-42"],
        ),
        other => bail!("no step named {other}"),
    };
    Ok((ask.to_owned(), reactions, watch))
}

/// The tool with no agent: this process calls the tool server as an agent would.
fn selftest() -> Result<()> {
    use std::io::{BufRead, BufReader};
    let daemon = Daemon::start(std::env::current_dir()?)?;
    let mut server = std::process::Command::new(std::env::current_exe()?.with_file_name("mayfly-mcp"))
        .env("MAYFLY_SHELL_PORT", daemon.port.to_string())
        .env("MAYFLY_SHELL_TOKEN", &daemon.token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut to_server = server.stdin.take().unwrap();
    let mut from_server = BufReader::new(server.stdout.take().unwrap());
    for (n, name) in ["echo", "slow", "ask", "stop"].iter().enumerate() {
        let (ask, reactions, watch) = step(name, 0)?;
        let command = ask.split_once(": ").map_or("echo shell-tool-check-$((6*7))", |(_, c)| c);
        daemon.person(reactions, watch);
        writeln!(
            to_server,
            "{}",
            json!({ "jsonrpc": "2.0", "id": n, "method": "tools/call", "params": { "name": "shell", "arguments": { "command": command } } })
        )?;
        let mut line = String::new();
        from_server.read_line(&mut line)?;
        let answer: Value = serde_json::from_str(&line)?;
        println!("--- {name}: {command}\n{}", answer["result"]["content"][0]["text"].as_str().unwrap_or("?"));
        for run in daemon.take_runs() {
            println!(
                "    daemon: {} ms, first output at {} ms, seen at {}, typed {}",
                run["ms"], run["first_output_ms"], run["seen_at_ms"], run["person_typed"]
            );
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "selftest") {
        return selftest();
    }
    let split = args
        .iter()
        .position(|a| a == "--")
        .context("usage: probe <label> <both|told|off> <step,step,...> -- <agent command...>")?;
    let (label, variant, steps) = (&args[0], args[1].as_str(), &args[2]);
    let command = &args[split + 1..];
    let claude = label.starts_with("claude");
    // A port of its own for each agent, so both can be probed at once.
    let port = if claude { 8765 } else { 8766 };
    let here = std::env::current_dir()?;
    let folder = repo(&here.join("sandbox").join(label))?;
    let mcp_log = here.join(format!("{label}-mcp.log"));
    let _ = std::fs::remove_file(&mcp_log);

    let daemon = Daemon::start(folder.clone())?;

    // Turning the agent's own shell off is done its own way for each agent.
    let mut env = Vec::new();
    if variant == "off" && !claude {
        env.push((
            "CODEX_CONFIG",
            json!({ "features": { "shell_tool": false, "unified_exec": false } }).to_string(),
        ));
    }
    let (mut _child, mut probe) = start(command, &env, &here.join(format!("{label}-wire.log")))?;
    let mut report = json!({ "agent": label, "variant": variant });

    let init = probe
        .call(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
                "clientInfo": { "name": "mayfly-spike", "title": "Mayfly spike S6", "version": "0.0.0" }
            }),
            Duration::from_secs(60),
        )
        .await?;
    report["agent_info"] = init["agentInfo"].clone();

    let tool_server = std::env::current_exe()?.with_file_name("mayfly-mcp");
    let mut new_session = json!({
        "cwd": folder,
        "mcpServers": [{ "name": "mayfly", "command": tool_server, "args": [], "env": [
            { "name": "MAYFLY_MCP_LOG", "value": mcp_log },
            { "name": "MAYFLY_SHELL_PORT", "value": daemon.port.to_string() },
            { "name": "MAYFLY_SHELL_TOKEN", "value": daemon.token }
        ] }]
    });
    if variant == "off" && claude {
        new_session["_meta"] =
            json!({ "claudeCode": { "options": { "disallowedTools": ["Bash"] } } });
    }
    if variant == "told" {
        new_session["systemPrompt"] =
            json!({ "mode": "append", "content": [{ "type": "text", "text": TOLD }] });
    }
    let session = probe
        .call("session/new", new_session, Duration::from_secs(90))
        .await?;
    let id = session["sessionId"].clone();
    report["mode"] = session["modes"]["currentModeId"].clone();

    for name in steps.split(',') {
        let (ask, reactions, watch) = step(name, port)?;
        if name == "perm" {
            // A mode in which the agent asks before it acts.
            let mode = if claude { "default" } else { "read-only" };
            let set = probe
                .call(
                    "session/set_mode",
                    json!({ "sessionId": id, "modeId": mode }),
                    Duration::from_secs(30),
                )
                .await;
            report["set_mode"] = json!(set.map_or_else(|why| format!("failed: {why}"), |_| format!("ok: {mode}")));
        }
        daemon.person(reactions, watch.clone());
        probe.watch = watch.iter().map(|word| (*word, None)).collect();
        let began = probe.started.elapsed().as_millis();
        let turn = probe.prompt(&id, &ask).await;
        let ended = probe.started.elapsed().as_millis();
        let failed = turn.is_err();
        let mut seen = turn.unwrap_or_else(|why| json!({ "failed": why.to_string(), "seen": probe.seen }));
        seen["turn_ms"] = json!(ended - began);
        seen["ran_in_mayfly_terminal"] = json!(daemon.take_runs());
        if !watch.is_empty() {
            let over_acp: serde_json::Map<String, Value> = probe
                .watch
                .iter()
                .map(|(word, at)| ((*word).to_owned(), json!(at.map(|t| t - began))))
                .collect();
            seen["agent_reported_at_ms"] = json!(over_acp);
        }
        if name == "task" {
            seen["lines_txt"] = json!(std::fs::read_to_string(folder.join("lines.txt")).ok());
        }
        if name == "perm" {
            seen["file_made"] = json!(folder.join("asked.txt").exists());
        }
        if name == "fix" {
            seen["calc_py"] = json!(std::fs::read_to_string(folder.join("calc.py")).ok());
        }
        if name == "serve" {
            seen["server_left_running"] = json!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        }
        report[name] = seen;
        if failed {
            break;
        }
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
