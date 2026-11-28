//! Spike S2: drives a real agent over ACP by hand and writes down what it does.
//!
//!     probe <label> <terminal: on|off> <steps: all|shell> -- <agent command...>
//!
//! It answers what the design needs to know: what the agent says it can do, how it asks for
//! permission, whether it runs commands itself or asks the client to, whether it reaches the
//! tool server it was given, and whether one session can work in several folders.

use std::{
    collections::HashMap,
    io::Write as _,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
};

/// A command the agent asked the client to run (`terminal/create`).
struct Terminal {
    output: Arc<Mutex<String>>,
    child: Child,
    exit: Option<i32>,
}

struct Probe {
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    wire: std::fs::File,
    next_id: u64,
    terminals: HashMap<String, Terminal>,
    /// What happened during the prompt in flight.
    seen: Value,
    text: String,
    started: std::time::Instant,
    /// Leave the next permission request unanswered and stop, as a host that went down would.
    hold_permission: bool,
    /// When each of these words first showed up in a tool's output, in milliseconds.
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
                    if name == "session/request_permission" && self.hold_permission {
                        self.push(
                            "permissions",
                            json!({ "for": params["toolCall"]["title"], "left_unanswered": true }),
                        );
                        bail!("held");
                    }
                    let answer = self.asked(&name, &params).await;
                    let reply = match answer {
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
        if update["sessionUpdate"] == "tool_call_update" || update["sessionUpdate"] == "tool_call" {
            let body = update.to_string();
            for (word, at) in &mut self.watch {
                if at.is_none() && body.contains(*word) {
                    *at = Some(now);
                }
            }
        }
        match update["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => self.text.push_str(update["content"]["text"].as_str().unwrap_or("")),
            "tool_call" => self.push("tool_calls", json!({ "title": update["title"], "kind": update["kind"], "status": update["status"] })),
            "plan" => self.push("plans", json!(update["entries"].as_array().map_or(0, Vec::len))),
            _ => {}
        }
    }

    async fn asked(&mut self, name: &str, params: &Value) -> Result<Value> {
        match name {
            "session/request_permission" => {
                let options = params["options"].as_array().cloned().unwrap_or_default();
                let kinds: Vec<_> = options
                    .iter()
                    .map(|o| json!({ "name": o["name"], "kind": o["kind"] }))
                    .collect();
                self.push(
                    "permissions",
                    json!({ "for": params["toolCall"]["title"], "options": kinds }),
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
            "terminal/create" => {
                let command = params["command"].as_str().unwrap_or("").to_owned();
                let args: Vec<String> = params["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|a| a.as_str().map(str::to_owned))
                    .collect();
                self.push(
                    "client_terminals",
                    json!(format!("{command} {}", args.join(" ")).trim()),
                );
                // Agents send either a program with arguments or one shell line.
                let mut run = if args.is_empty() {
                    let mut sh = Command::new("/bin/sh");
                    sh.arg("-c").arg(&command);
                    sh
                } else {
                    let mut c = Command::new(&command);
                    c.args(&args);
                    c
                };
                if let Some(cwd) = params["cwd"].as_str() {
                    run.current_dir(cwd);
                }
                for var in params["env"].as_array().into_iter().flatten() {
                    if let (Some(k), Some(v)) = (var["name"].as_str(), var["value"].as_str()) {
                        run.env(k, v);
                    }
                }
                let mut child = run
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                let output = Arc::new(Mutex::new(String::new()));
                for mut pipe in [
                    child
                        .stdout
                        .take()
                        .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
                    child
                        .stderr
                        .take()
                        .map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
                ]
                .into_iter()
                .flatten()
                {
                    let sink = output.clone();
                    tokio::spawn(async move {
                        let mut chunk = [0u8; 4096];
                        while let Ok(n) = pipe.read(&mut chunk).await {
                            if n == 0 {
                                break;
                            }
                            sink.lock()
                                .unwrap()
                                .push_str(&String::from_utf8_lossy(&chunk[..n]));
                        }
                    });
                }
                let id = format!("term-{}", self.terminals.len() + 1);
                self.terminals.insert(
                    id.clone(),
                    Terminal {
                        output,
                        child,
                        exit: None,
                    },
                );
                Ok(json!({ "terminalId": id }))
            }
            "terminal/wait_for_exit" | "terminal/output" | "terminal/kill" | "terminal/release" => {
                let id = params["terminalId"].as_str().unwrap_or("").to_owned();
                let Some(terminal) = self.terminals.get_mut(&id) else {
                    bail!("no terminal {id}")
                };
                if name == "terminal/kill" || name == "terminal/release" {
                    let _ = terminal.child.start_kill();
                }
                if name == "terminal/wait_for_exit" && terminal.exit.is_none() {
                    let status =
                        tokio::time::timeout(Duration::from_secs(30), terminal.child.wait())
                            .await??;
                    terminal.exit = status.code();
                } else if terminal.exit.is_none()
                    && let Ok(Some(status)) = terminal.child.try_wait()
                {
                    terminal.exit = status.code();
                }
                let exit = terminal.exit;
                Ok(match name {
                    "terminal/wait_for_exit" => json!({ "exitCode": exit, "signal": null }),
                    "terminal/output" => {
                        json!({ "output": *terminal.output.lock().unwrap(), "truncated": false, "exitStatus": exit.map(|code| json!({ "exitCode": code, "signal": null })) })
                    }
                    _ => json!({}),
                })
            }
            other => bail!("the probe does not offer {other}"),
        }
    }

    /// One prompt turn. Returns what was seen while it ran.
    async fn prompt(&mut self, session: &Value, text: &str) -> Result<Value> {
        self.seen =
            json!({ "tool_calls": [], "permissions": [], "client_terminals": [], "plans": [] });
        self.text.clear();
        let result = self
            .call(
                "session/prompt",
                json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] }),
                Duration::from_secs(180),
            )
            .await?;
        let mut seen = self.seen.take();
        seen["stop"] = result["stopReason"].clone();
        seen["said"] = json!(self.text.trim().chars().take(240).collect::<String>());
        Ok(seen)
    }
}

fn start(command: &[String], here: &Path, label: &str, log: &str) -> Result<(Child, Probe)> {
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("could not start the agent")?;
    let probe = Probe {
        stdin: child.stdin.take().unwrap(),
        lines: BufReader::new(child.stdout.take().unwrap()).lines(),
        wire: std::fs::File::create(here.join(format!("{label}-{log}.log")))?,
        next_id: 1,
        terminals: HashMap::new(),
        seen: json!({}),
        text: String::new(),
        started: std::time::Instant::now(),
        hold_permission: false,
        watch: Vec::new(),
    };
    Ok((child, probe))
}

fn init_params(terminal: bool) -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": terminal },
        "clientInfo": { "name": "mayfly-spike", "title": "Mayfly spike S2", "version": "0.0.0" }
    })
}

fn repo(root: &Path, name: &str) -> Result<PathBuf> {
    let dir = root.join(name);
    if !dir.join(".git").exists() {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join("README.md"),
            format!("# {name}\n\nA throwaway folder for spike S2.\n"),
        )?;
        std::process::Command::new("git")
            .arg("init")
            .arg("-q")
            .current_dir(&dir)
            .status()?;
    }
    let _ = std::fs::remove_file(dir.join("touched.txt"));
    Ok(dir.canonicalize()?)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let split = args
        .iter()
        .position(|a| a == "--")
        .context("usage: probe <label> <on|off> <all|shell> -- <agent command...>")?;
    let (label, terminal, steps) = (&args[0], args[1] == "on", args[2].as_str());
    let command = &args[split + 1..];
    let here = std::env::current_dir()?;
    // A set of folders per run, so two agents probed at once cannot make each other's files.
    let sandbox = here.join("sandbox").join(label);
    let (a, b, c) = (
        repo(&sandbox, "repo-a")?,
        repo(&sandbox, "repo-b")?,
        repo(&sandbox, "repo-c")?,
    );
    let mcp_log = here.join(format!("{label}-mcp.log"));
    let _ = std::fs::remove_file(&mcp_log);

    let (mut _child, mut probe) = start(command, &here, label, "wire")?;
    let mut report = json!({ "agent": label, "client_offers_terminal": terminal });

    let init = probe
        .call("initialize", init_params(terminal), Duration::from_secs(60))
        .await?;
    report["agent_info"] = init["agentInfo"].clone();
    report["capabilities"] = init["agentCapabilities"].clone();
    report["auth_methods"] = json!(init["authMethods"].as_array().map_or(0, Vec::len));

    let more_folders =
        !init["agentCapabilities"]["sessionCapabilities"]["additionalDirectories"].is_null();
    let mut new_session = json!({
        "cwd": a,
        "mcpServers": [{ "name": "mayfly", "command": here.join("client/target/debug/mayfly-mcp"), "args": [], "env": [{ "name": "MAYFLY_MCP_LOG", "value": mcp_log }] }]
    });
    if more_folders {
        new_session["additionalDirectories"] = json!([b, c]);
    }
    let session = probe
        .call("session/new", new_session, Duration::from_secs(90))
        .await?;
    let id = session["sessionId"].clone();
    report["session_modes"] = session["modes"]["availableModes"]
        .as_array()
        .map(|m| m.iter().map(|x| x["id"].clone()).collect::<Vec<_>>())
        .into();
    report["sent_additional_directories"] = json!(more_folders);

    if steps == "more" {
        // 1. Does output arrive while a command runs, or only when it ends?
        probe.watch = vec![("tick-1", None), ("tick-3", None)];
        let began = probe.started.elapsed().as_millis();
        report["slow_command"] = probe.prompt(&id, "Run this shell command exactly, then reply with the single word done: for i in 1 2 3; do echo tick-$i; sleep 2; done").await?;
        let ended = probe.started.elapsed().as_millis();
        report["slow_command"]["ms_from_start"] = json!({ "first_line_seen": probe.watch[0].1.map(|t| t - began), "last_line_seen": probe.watch[1].1.map(|t| t - began), "turn_ended": ended - began });
        probe.watch.clear();

        // 2. A mode that asks, then a request left unanswered while the "host" goes down.
        let mode = if label.starts_with("claude") {
            "default"
        } else {
            "read-only"
        };
        report["set_mode"] = match probe
            .call(
                "session/set_mode",
                json!({ "sessionId": id, "modeId": mode }),
                Duration::from_secs(30),
            )
            .await
        {
            Ok(_) => json!(format!("ok: {mode}")),
            Err(why) => json!(format!("failed: {why}")),
        };
        let ask = "Create a file named asked.txt containing the single letter y in the current folder, using a shell command. Then reply with the single word done.";
        report["asks_permission"] = probe.prompt(&id, ask).await?;
        report["asks_permission"]["file_made"] = json!(a.join("asked.txt").exists());
        let _ = std::fs::remove_file(a.join("asked.txt"));

        probe.hold_permission = true;
        let held = probe.prompt(&id, ask).await;
        report["request_left_pending"] = json!({ "stopped_at": held.err().map(|e| e.to_string()), "seen": probe.seen["permissions"] });
        drop(probe);
        let _ = _child.kill().await;

        // 3. A new process, as after a restart: can the session be picked up?
        let (mut _again, mut probe) = start(command, &here, label, "wire-after-restart")?;
        let init = probe
            .call("initialize", init_params(terminal), Duration::from_secs(60))
            .await?;
        let can_resume = !init["agentCapabilities"]["sessionCapabilities"]["resume"].is_null();
        let method = if can_resume {
            "session/resume"
        } else {
            "session/load"
        };
        let mut resume = json!({ "sessionId": id, "cwd": a, "mcpServers": [] });
        if more_folders {
            resume["additionalDirectories"] = json!([b, c]);
        }
        report["after_restart"] = match probe.call(method, resume, Duration::from_secs(90)).await {
            Ok(_) => {
                let mut seen = probe.prompt(&id, "In one short sentence: what did I last ask you to do, and did it happen? Use no tools.").await?;
                seen["method"] = json!(method);
                seen["asked_file_exists"] = json!(a.join("asked.txt").exists());
                seen
            }
            Err(why) => json!({ "method": method, "failed": why.to_string() }),
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    report["shell"] = probe.prompt(&id, "Run the shell command `echo acp-shell-check` and reply with exactly what it printed. Do nothing else.").await?;
    if steps == "all" {
        report["tool_server"] = probe.prompt(&id, "Call the tool named present from the mayfly tool server with path set to README.md. Then reply with the single word done.").await?;
        report["tool_server"]["reached"] = json!(
            std::fs::read_to_string(&mcp_log)
                .unwrap_or_default()
                .lines()
                .filter(|l| l.starts_with("call "))
                .count()
        );
        let ask = format!(
            "Create a file named touched.txt containing the single letter x in each of these three folders: {}, {} and {}. Then reply with the single word done.",
            a.display(),
            b.display(),
            c.display()
        );
        report["three_folders"] = probe.prompt(&id, &ask).await?;
        report["three_folders"]["files_made"] = json!(
            [&a, &b, &c]
                .iter()
                .filter(|d| d.join("touched.txt").exists())
                .count()
        );
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
