//! The JSON-RPC stdio wire to an ACP agent subprocess: spawning, stderr capture, request/response
//! framing, dialect negotiation, and structured error refusal handling.

use std::{
    collections::VecDeque,
    ffi::OsString,
    path::Path,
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

use crate::agent::{
    dialect::Dialect,
    out::{self, Out},
};

pub(super) const HELLO: Duration = Duration::from_secs(60);
pub(super) const OPEN: Duration = Duration::from_secs(120);
const STDERR_CAP: usize = 4096;
const STDERR_HINT: usize = 240;

pub(super) fn trim_tail(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_owned();
    }
    let mut out = String::from("\u{2026}");
    out.extend(text.chars().skip(count - max_chars));
    out
}

pub(super) struct Wire {
    _child: Child,
    #[cfg(windows)]
    _tree: Option<crate::machine::terminals::job::Tree>,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    log: Option<std::fs::File>,
    pub(super) dialect: Dialect,
    /// Answers to other requests that came while a call waited for its own, heard next.
    strays: VecDeque<(u64, Result<Value, Refused>)>,
}

/// An agent's answer of an error, in its own words, and what keeps it from working, when that is
/// what it says.
#[derive(Debug, Clone)]
pub(super) struct Refused {
    code: Option<i64>,
    pub(super) said: String,
    out: Option<Out>,
}

impl Refused {
    pub(super) fn is_method_not_found(&self) -> bool {
        if self.code == Some(-32601) {
            return true;
        }
        let lower = self.said.to_ascii_lowercase();
        lower.contains("method not found") || lower.contains("unknown method") || lower.contains("not implemented")
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}

impl std::error::Error for Refused {}

fn refusal(error: &Value) -> Refused {
    let (out, said) = out::of(error);
    Refused { code: error["code"].as_i64(), said, out }
}

/// What keeps the agent from working, when that is why it refused, with the words it gave.
pub(super) fn unable(why: &anyhow::Error) -> Option<(Out, String)> {
    why.chain().find_map(|cause| {
        let refused = cause.downcast_ref::<Refused>()?;
        Some((refused.out?, refused.said.clone()))
    })
}

pub(super) enum Heard {
    Answer {
        id: u64,
        result: Result<Value, Refused>,
    },
    Told {
        method: String,
        params: Value,
    },
    /// A request of the agent's, with the line it came in, whose order `params` does not keep.
    Asked {
        id: Value,
        method: String,
        params: Value,
        line: String,
    },
}

impl Drop for Wire {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(tree) = &self._tree {
            tree.end();
        }
        #[cfg(unix)]
        if let Some(pid) = self._child.id().and_then(|pid| i32::try_from(pid).ok()) {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe {
                kill(-pid, 9);
            }
        }
    }
}

impl Wire {
    pub(super) fn apply_system_prompt(&self, place: &mut Value, told: &str) {
        self.dialect.apply_system_prompt(place, told);
    }

    /// Starts the agent with `env` beside Alton's own variables.
    pub(super) fn start(command: &[String], folder: Option<&Path>, env: &[(&str, OsString)]) -> Result<Self> {
        let (program, arguments) = command.split_first().context("no agent command was given")?;
        let mut child = Command::new(program);
        crate::http::apply_proxy_env(&mut child);
        child
            .args(arguments)
            .envs(Dialect::spawn_env(command))
            .envs(env.iter().cloned())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        child.process_group(0);
        if let Some(folder) = folder {
            child.current_dir(folder);
        }
        let mut child = child.spawn().with_context(|| format!("`{program}` could not be started"))?;
        #[cfg(windows)]
        let tree = crate::machine::terminals::job::Tree::of(child.id());
        let stdin = child.stdin.take().context("the agent has no input")?;
        let lines = BufReader::new(child.stdout.take().context("the agent has no output")?).lines();
        let stderr = Arc::new(Mutex::new(String::new()));
        if let Some(mut err) = child.stderr.take() {
            let buf = Arc::clone(&stderr);
            tokio::spawn(async move {
                let mut chunk = [0u8; 1024];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&chunk[..n]);
                    let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
                    guard.push_str(&text);
                    if guard.len() > STDERR_CAP {
                        let mut cut = guard.len() - STDERR_CAP;
                        while cut < guard.len() && !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            });
        }
        let log = std::env::var_os("ALTON_WIRE_LOG")
            .and_then(|path| std::fs::OpenOptions::new().create(true).append(true).open(path).ok());
        Ok(Self {
            _child: child,
            #[cfg(windows)]
            _tree: tree,
            stdin,
            lines,
            stderr,
            next_id: 1,
            log,
            dialect: Dialect::default(),
            strays: VecDeque::new(),
        })
    }

    fn stderr_hint(&self) -> Option<String> {
        let guard = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let lines: Vec<&str> = guard.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        if lines.is_empty() {
            return None;
        }
        let tail = lines[lines.len().saturating_sub(3)..].join(" | ");
        Some(trim_tail(&tail, STDERR_HINT))
    }

    fn note(&mut self, way: &str, line: &str) {
        if let Some(log) = &mut self.log {
            let _ = std::io::Write::write_all(log, format!("{way} {line}\n").as_bytes());
        }
    }

    pub(super) async fn send(&mut self, message: Value) -> Result<()> {
        let line = message.to_string();
        self.note("->", &line);
        self.stdin.write_all(format!("{line}\n").as_bytes()).await.context("the agent stopped listening")
    }

    pub(super) async fn request(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        Ok(id)
    }

    pub(super) async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params })).await
    }

    pub(super) async fn hear(&mut self) -> Result<Heard> {
        match self.strays.pop_front() {
            Some((id, result)) => Ok(Heard::Answer { id, result }),
            None => self.read().await,
        }
    }

    async fn read(&mut self) -> Result<Heard> {
        loop {
            let Some(line) = self.lines.next_line().await? else {
                if self.stderr_hint().is_none() {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                match self.stderr_hint() {
                    Some(detail) => bail!("The agent stopped unexpectedly: {detail}"),
                    None => bail!("The agent stopped unexpectedly."),
                }
            };
            self.note("<-", &line);
            let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
            let Some(method) = message["method"].as_str() else {
                let Some(id) = message["id"].as_u64() else { continue };
                let result = match message.get("error") {
                    Some(error) => Err(refusal(error)),
                    None => Ok(message["result"].clone()),
                };
                return Ok(Heard::Answer { id, result });
            };
            let (method, params) = (method.to_owned(), message["params"].clone());
            return Ok(match message.get("id") {
                Some(id) if !id.is_null() => Heard::Asked { id: id.clone(), method, params, line },
                _ => Heard::Told { method, params },
            });
        }
    }

    pub(super) async fn refuse(&mut self, id: Value, method: &str) -> Result<()> {
        let error = json!({ "code": -32601, "message": format!("Alton does not offer {method}") });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error })).await
    }

    pub(super) async fn greet(&mut self, hello: Value) -> Result<Value> {
        let agent = self.call("initialize", hello, HELLO).await?;
        self.dialect = Dialect::from_initialize(&agent);
        Ok(agent)
    }

    pub(super) async fn say(&mut self, session: &str, prompt: Vec<Value>) -> Result<u64> {
        self.request("session/prompt", json!({ "sessionId": session, "prompt": prompt })).await
    }

    pub(super) async fn call(&mut self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        self.call_hearing(method, params, limit, |_| {}).await
    }

    pub(super) async fn call_hearing(
        &mut self,
        method: &str,
        params: Value,
        limit: Duration,
        mut told: impl FnMut(&Value),
    ) -> Result<Value> {
        let asked = self.request(method, params).await?;
        let answer = async {
            loop {
                match self.read().await? {
                    Heard::Answer { id, result } if id == asked => return result.map_err(anyhow::Error::new),
                    Heard::Answer { id, result } => self.strays.push_back((id, result)),
                    Heard::Asked { id, method, .. } => self.refuse(id, &method).await?,
                    Heard::Told { method, params } if method == "session/update" => told(&params["update"]),
                    Heard::Told { .. } => {}
                }
            }
        };
        let out = tokio::time::timeout(limit, answer).await;
        match out {
            Ok(result) => result,
            Err(_) => match self.stderr_hint() {
                Some(detail) => bail!("The agent took too long to answer {method}: {detail}"),
                None => bail!("The agent took too long to answer {method}."),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_keeps_an_agent_from_working_is_found_through_the_error_its_words_ride_in() {
        let refused = refusal(&json!({ "code": -32000, "message": "Authentication required" }));
        let why = anyhow::Error::new(refused).context("The agent could not open its own session");
        assert_eq!(unable(&why), Some((Out::Refused, "Authentication required".to_owned())));
        assert_eq!(unable(&anyhow::Error::new(refusal(&json!({ "code": -32603, "message": "Boom" })))), None);
    }

    #[test]
    fn altons_words_reach_the_system_prompt_where_each_agent_takes_them() {
        let told = "You are working inside Alton.";
        let appended = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
        let claude = json!({ "agentCapabilities": { "promptCapabilities": { "image": true } } });
        let mut place = json!({ "cwd": "/code/web", "mcpServers": [] });
        Dialect::from_initialize(&claude).apply_system_prompt(&mut place, told);
        assert_eq!(place["systemPrompt"], appended);
        assert!(place["_meta"].is_null());
        let antigravity = json!({ "agentCapabilities": { "loadSession": true,
            "_meta": { "antigravity": { "tier": true, "systemPrompt": { "append": true } } } } });
        let mut place = json!({ "cwd": "/code/web", "mcpServers": [] });
        Dialect::from_initialize(&antigravity).apply_system_prompt(&mut place, told);
        assert_eq!(place["_meta"], json!({ "antigravity": { "systemPrompt": { "append": told } } }));
        assert_eq!(place["systemPrompt"], appended);
    }
}
