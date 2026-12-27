//! The JSON-RPC stdio wire to an ACP agent subprocess: spawning, stderr capture, request/response
//! framing, dialect negotiation, and structured error refusal handling.

use std::{
    collections::{HashSet, VecDeque},
    ffi::OsString,
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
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
const CLI_LOG_TAIL_BYTES: u64 = 32 * 1024;
const MAX_ACP_STDOUT_LINE_BYTES: usize = 16 * 1024 * 1024;
static CLI_LOG_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_AGENT_PIDS: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();

fn active_agent_pids() -> &'static Mutex<HashSet<u32>> {
    ACTIVE_AGENT_PIDS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn register_agent_pid(pid: Option<u32>) {
    if let Some(p) = pid {
        active_agent_pids().lock().unwrap_or_else(|e| e.into_inner()).insert(p);
    }
}

fn unregister_agent_pid(pid: Option<u32>) {
    if let Some(p) = pid {
        active_agent_pids().lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
    }
}

#[cfg(target_os = "macos")]
fn parent_pid_of(pid: u32) -> Option<u32> {
    let raw_pid = libc::c_int::try_from(pid).ok()?;
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            raw_pid,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::addr_of_mut!(info).cast::<libc::c_void>(),
            size,
        )
    };
    if ret == size && info.pbi_ppid > 0 { Some(info.pbi_ppid) } else { None }
}

#[cfg(target_os = "linux")]
fn parent_pid_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    let ppid = after_comm.split_whitespace().nth(1)?.parse::<u32>().ok()?;
    (ppid > 0).then_some(ppid)
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn parent_pid_of(_pid: u32) -> Option<u32> {
    None
}

#[cfg(windows)]
fn windows_process_parents() -> std::collections::HashMap<u32, u32> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        },
    };
    let mut map = std::collections::HashMap::new();
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return map;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    if unsafe { Process32FirstW(snap, &mut entry) } != 0 {
        loop {
            map.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            if unsafe { Process32NextW(snap, &mut entry) } == 0 {
                break;
            }
        }
    }
    unsafe {
        CloseHandle(snap);
    }
    map
}

/// Returns true when `peer_pid` belongs to a live ACP agent subprocess or any descendant in its
/// process group / parent-PID chain (excluding `icebowd`'s own PID).
pub(crate) fn is_agent_peer_pid(peer_pid: u32) -> bool {
    let self_pid = std::process::id();
    if peer_pid == 0 || peer_pid == self_pid {
        return false;
    }
    let snapshot: HashSet<u32> = {
        let guard = active_agent_pids().lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return false;
        }
        if guard.contains(&peer_pid) {
            return true;
        }
        guard.clone()
    };

    #[cfg(unix)]
    {
        if let Ok(raw) = libc::pid_t::try_from(peer_pid) {
            let pgid = unsafe { libc::getpgid(raw) };
            if pgid > 0
                && let Ok(pgid_u32) = u32::try_from(pgid)
                && snapshot.contains(&pgid_u32)
            {
                return true;
            }
        }
        let mut cur = peer_pid;
        for _ in 0..24 {
            let Some(ppid) = parent_pid_of(cur) else { break };
            if ppid <= 1 || ppid == cur || ppid == self_pid {
                break;
            }
            if snapshot.contains(&ppid) {
                return true;
            }
            cur = ppid;
        }
    }

    #[cfg(windows)]
    {
        let parents = windows_process_parents();
        let mut cur = peer_pid;
        for _ in 0..24 {
            let Some(&ppid) = parents.get(&cur) else { break };
            if ppid == 0 || ppid == cur || ppid == self_pid {
                break;
            }
            if snapshot.contains(&ppid) {
                return true;
            }
            cur = ppid;
        }
    }

    false
}

/// Reads a single `\n`-terminated JSON-RPC line into `buf` up to `max_bytes`, draining oversized
/// frames without unbounded allocation (`Ok(Some(false))` = oversized frame skipped,
/// `Ok(Some(true))` = bounded line ready in `buf`, `Ok(None)` = EOF).
///
/// Cancel-safe when `buf` and `overflowed` persist across retries (such as inside `tokio::select!`):
/// partial chunks stay in `buf` until a complete line or EOF is returned, at which point
/// `overflowed` is reset and the caller clears `buf` after reading it.
async fn read_bounded_acp_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    buf: &mut Vec<u8>,
    overflowed: &mut bool,
    max_bytes: usize,
) -> std::io::Result<Option<bool>> {
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            let was_overflowed = std::mem::take(overflowed);
            if buf.is_empty() && !was_overflowed {
                return Ok(None);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Some(!was_overflowed));
        }
        if let Some(nl_pos) = chunk.iter().position(|&b| b == b'\n') {
            let slice = &chunk[..nl_pos];
            let was_overflowed = std::mem::take(overflowed);
            if !was_overflowed {
                if buf.len().saturating_add(slice.len()) <= max_bytes {
                    buf.extend_from_slice(slice);
                    if buf.last() == Some(&b'\r') {
                        buf.pop();
                    }
                    reader.consume(nl_pos + 1);
                    return Ok(Some(true));
                }
                buf.clear();
            }
            reader.consume(nl_pos + 1);
            return Ok(Some(false));
        }
        let len = chunk.len();
        if !*overflowed {
            if buf.len().saturating_add(len) <= max_bytes {
                buf.extend_from_slice(chunk);
            } else {
                buf.clear();
                *overflowed = true;
            }
        }
        reader.consume(len);
    }
}

fn is_agy_acp_command(program: &str, arguments: &[String]) -> bool {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let stem = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".EXE")).unwrap_or(base);
    if !stem.eq_ignore_ascii_case("agy") {
        return false;
    }
    if arguments.first().map(String::as_str) != Some("acp") {
        return false;
    }
    !arguments.iter().any(|arg| {
        arg == "--cli_log_file"
            || arg == "--log-file"
            || arg.starts_with("--cli_log_file=")
            || arg.starts_with("--log-file=")
    })
}

fn next_agy_cli_log_path() -> PathBuf {
    let seq = CLI_LOG_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("icebow-agy-acp-{}-{seq}.log", std::process::id()))
}

fn extract_code_assist_http_error(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
        let err = &parsed["error"];
        let msg = err["message"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let status = err["status"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let code = err["code"].as_i64();
        if let Some(msg) = msg {
            return Some(match (status, code) {
                (Some(status), Some(code)) => format!("{status} (code {code}): {msg}"),
                (Some(status), None) => format!("{status}: {msg}"),
                (None, Some(code)) => format!("code {code}: {msg}"),
                (None, None) => msg.to_owned(),
            });
        }
    }
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Extracts the most recent backend error explaining why Antigravity could not fetch its model
/// catalog, ignoring pre-auth boot noise once OAuth succeeds and ignoring shutdown cancellations.
pub(super) fn extract_agy_backend_error(log: &str) -> Option<String> {
    let lines: Vec<&str> = log.lines().collect();
    let start = lines
        .iter()
        .rposition(|line| {
            line.contains("OAuth: authenticated successfully") || line.contains("ChainedAuth: authenticated")
        })
        .map_or(0, |idx| idx + 1);

    for line in lines[start..].iter().rev() {
        let raw = if let Some((_, rest)) = line.split_once("failed to get model config: ") {
            Some(rest.trim().to_owned())
        } else if let Some((_, rest)) = line.split_once("Cache(availableModels): Singleflight refresh failed: ") {
            Some(rest.trim().to_owned())
        } else if let Some((_, rest)) = line.split_once("Cache(loadCodeAssistResponse): Singleflight refresh failed: ")
        {
            Some(rest.trim().to_owned())
        } else if let Some((_, after)) = line.split_once("Failed to make code assist backend request (")
            && let Some((_, body)) = after.split_once("): ")
        {
            extract_code_assist_http_error(body)
        } else {
            None
        };
        let Some(mut candidate) = raw else { continue };
        loop {
            if let Some(rest) = candidate.strip_prefix("failed to get load code assist response: ") {
                candidate = rest.trim().to_owned();
            } else if let Some(rest) = candidate.strip_prefix("error getting token source: ") {
                candidate = rest.trim().to_owned();
            } else {
                break;
            }
        }
        if candidate.is_empty() || candidate.eq_ignore_ascii_case("context canceled") {
            continue;
        }
        return Some(trim_tail(&candidate, STDERR_HINT));
    }
    None
}

fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(max_bytes);
    if start > 0 {
        file.seek(SeekFrom::Start(start)).ok()?;
    }
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if start > 0 {
        // Drop a potentially partial first line after seeking into the middle of the log.
        if let Some((_, rest)) = text.split_once('\n') {
            return Some(rest.to_owned());
        }
    }
    Some(text.into_owned())
}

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
    child_pid: Option<u32>,
    #[cfg(windows)]
    _tree: Option<crate::machine::terminals::job::Tree>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    line_buf: Vec<u8>,
    line_overflowed: bool,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    log: Option<std::fs::File>,
    cli_log: Option<PathBuf>,
    dialect: Dialect,
    /// Answers to other requests that came while a call waited for its own, heard next.
    strays: VecDeque<(u64, Result<Value, Refused>)>,
}

/// An agent's answer of an error, in its own words, and what keeps it from working, when that is
/// what it says.
#[derive(Debug, Clone)]
pub(super) struct Refused {
    code: Option<i64>,
    kind: Option<String>,
    pub(super) said: String,
    out: Option<Out>,
}

const NON_RETRYABLE_PROVIDER_ERRORS: [&str; 6] =
    ["prompt is too long", "context length", "context window", "maximum context", "too many tokens", "usage policy"];

impl Refused {
    pub(super) fn is_method_not_found(&self) -> bool {
        if self.code == Some(-32601) {
            return true;
        }
        let lower = self.said.to_ascii_lowercase();
        lower.contains("method not found") || lower.contains("unknown method") || lower.contains("not implemented")
    }

    pub(super) fn is_protocol_unsupported(&self) -> bool {
        if matches!(self.code, Some(-32022 | -32602)) {
            return true;
        }
        let lower = self.said.to_ascii_lowercase();
        lower.contains("unsupported protocol") || lower.contains("protocol version")
    }

    fn is_lasting(&self) -> bool {
        if matches!(self.code, Some(-32700 | -32600 | -32601 | -32602 | -32022)) {
            return true;
        }
        if matches!(
            self.kind.as_deref(),
            Some("invalid_request" | "invalid_request_error" | "context_length_exceeded" | "content_policy_violation")
        ) {
            return true;
        }
        let lower = self.said.to_ascii_lowercase();
        NON_RETRYABLE_PROVIDER_ERRORS.iter().any(|needle| lower.contains(needle))
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.said)
    }
}

impl std::error::Error for Refused {}

pub(super) fn refusal(error: &Value) -> Refused {
    let (out, said) = out::of(error);
    let kind = error["data"]["errorKind"].as_str().map(str::to_owned);
    Refused { code: error["code"].as_i64(), kind, said, out }
}

/// What keeps the agent from working, when that is why it refused, with the words it gave.
pub(super) fn unable(why: &anyhow::Error) -> Option<(Out, String)> {
    why.chain().find_map(|cause| {
        let refused = cause.downcast_ref::<Refused>()?;
        Some((refused.out?, refused.said.clone()))
    })
}

/// Whether `why` is a transient transport, process, or provider error worth retrying with the
/// same agent, rather than a permanent spawn, protocol, or context-limit failure.
pub(super) fn worth_retrying(why: &anyhow::Error) -> bool {
    if why.to_string() == "no agent command was given" {
        return false;
    }
    for cause in why.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::InvalidInput
            )
        {
            return false;
        }
        if let Some(refused) = cause.downcast_ref::<Refused>()
            && refused.is_lasting()
        {
            return false;
        }
    }
    true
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
        if let Some(pid) = self.child_pid.and_then(|pid| i32::try_from(pid).ok()) {
            unsafe extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            unsafe {
                kill(-pid, 9);
            }
        }
        unregister_agent_pid(self.child_pid);
        if let Some(path) = self.cli_log.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Wire {
    pub(super) fn dialect(&self) -> Dialect {
        self.dialect
    }

    pub(super) fn apply_system_prompt(&self, place: &mut Value, told: &str) {
        self.dialect.apply_system_prompt(place, told);
    }

    /// Starts the agent with `env` beside Icebow's own variables.
    pub(super) fn start(command: &[String], folder: Option<&Path>, env: &[(&str, OsString)]) -> Result<Self> {
        let (program, arguments) = command.split_first().context("no agent command was given")?;
        let cli_log = is_agy_acp_command(program, arguments).then(next_agy_cli_log_path);
        let mut child = Command::new(program);
        crate::http::apply_proxy_env(&mut child);
        child.args(arguments);
        if let Some(path) = &cli_log {
            child.arg("--cli_log_file").arg(path);
        }
        child
            .envs(Dialect::merge_spawn_env(command, env))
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
        let child_pid = child.id();
        register_agent_pid(child_pid);
        #[cfg(windows)]
        let tree = crate::machine::terminals::job::Tree::of(child_pid);
        let stdin = child.stdin.take().context("the agent has no input")?;
        let stdout = BufReader::new(child.stdout.take().context("the agent has no output")?);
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
        let log = std::env::var_os("ICEBOW_WIRE_LOG")
            .and_then(|path| std::fs::OpenOptions::new().create(true).append(true).open(path).ok());
        Ok(Self {
            _child: child,
            child_pid,
            #[cfg(windows)]
            _tree: tree,
            stdin,
            stdout,
            line_buf: Vec::with_capacity(4096),
            line_overflowed: false,
            stderr,
            next_id: 1,
            log,
            cli_log,
            dialect: Dialect::default(),
            strays: VecDeque::new(),
        })
    }

    pub(super) fn stderr_hint(&self) -> Option<String> {
        let guard = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
        let lines: Vec<&str> = guard.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        if lines.is_empty() {
            return None;
        }
        let tail = lines[lines.len().saturating_sub(3)..].join(" | ");
        Some(trim_tail(&tail, STDERR_HINT))
    }

    pub(super) fn model_catalog_error(&self) -> Option<String> {
        let path = self.cli_log.as_ref()?;
        let text = read_tail(path, CLI_LOG_TAIL_BYTES)?;
        extract_agy_backend_error(&text)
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

    /// Asks for `option` of `session` to be `value`, as this agent's version of ACP says it.
    pub(super) async fn set_option(&mut self, session: &str, option: &str, value: &str) -> Result<u64> {
        let mut params = json!({ "sessionId": session, "configId": option, "value": value });
        if self.dialect.is_v2() {
            params["type"] = json!("id");
        }
        self.request("session/set_config_option", params).await
    }

    /// Asks for `session` to work with `model`, of an agent that offers its models the older way.
    pub(super) async fn set_legacy_model(&mut self, session: &str, model: &str) -> Result<u64> {
        self.request("session/set_model", json!({ "sessionId": session, "modelId": model })).await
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
            match read_bounded_acp_line(
                &mut self.stdout,
                &mut self.line_buf,
                &mut self.line_overflowed,
                MAX_ACP_STDOUT_LINE_BYTES,
            )
            .await?
            {
                None => {
                    self.line_buf.clear();
                    if self.stderr_hint().is_none() {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    match self.stderr_hint() {
                        Some(detail) => bail!("The agent stopped unexpectedly: {detail}"),
                        None => bail!("The agent stopped unexpectedly."),
                    }
                }
                Some(false) => {
                    self.line_buf.clear();
                    continue;
                }
                Some(true) => {}
            }
            let line = std::str::from_utf8(&self.line_buf).ok().map(str::to_owned);
            self.line_buf.clear();
            let Some(line) = line else { continue };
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
        let error = json!({ "code": -32601, "message": format!("Icebow does not offer {method}") });
        self.send(json!({ "jsonrpc": "2.0", "id": id, "error": error })).await
    }

    pub(super) async fn greet(&mut self, hello: Value, fallback_v1: Value) -> Result<Value> {
        let agent = match self.call("initialize", hello, HELLO).await {
            Ok(agent) => agent,
            Err(why) if why.downcast_ref::<Refused>().is_some_and(Refused::is_protocol_unsupported) => {
                self.call("initialize", fallback_v1, HELLO).await?
            }
            Err(why) => return Err(why),
        };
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
        told: impl FnMut(&Value),
    ) -> Result<Value> {
        let asked = self.request(method, params).await?;
        match tokio::time::timeout(limit, self.answer_to(asked, told)).await {
            Ok(result) => result,
            Err(_) => Err(self.took_too_long(method)),
        }
    }

    /// Calls `method`, which tells a session over again before it answers. The agent may take as long
    /// as that needs, so long as it is never quiet for `quiet`.
    pub(super) async fn call_replaying(
        &mut self,
        method: &str,
        params: Value,
        quiet: Duration,
        mut told: impl FnMut(&Value),
    ) -> Result<Value> {
        let asked = self.request(method, params).await?;
        let heard = tokio::sync::Notify::new();
        let answer = self.answer_to(asked, |update| {
            told(update);
            heard.notify_one();
        });
        let went_quiet = async { while tokio::time::timeout(quiet, heard.notified()).await.is_ok() {} };
        let answered = tokio::select! {
            biased;
            result = answer => Some(result),
            () = went_quiet => None,
        };
        answered.unwrap_or_else(|| Err(self.took_too_long(method)))
    }

    /// Hears the agent until it answers the request `asked`, saying each update of a session to `told`.
    async fn answer_to(&mut self, asked: u64, mut told: impl FnMut(&Value)) -> Result<Value> {
        loop {
            match self.read().await? {
                Heard::Answer { id, result } if id == asked => return result.map_err(anyhow::Error::new),
                Heard::Answer { id, result } => self.strays.push_back((id, result)),
                Heard::Asked { id, method, .. } => self.refuse(id, &method).await?,
                Heard::Told { method, params } if method == "session/update" => told(&params["update"]),
                Heard::Told { .. } => {}
            }
        }
    }

    fn took_too_long(&self, method: &str) -> anyhow::Error {
        match self.stderr_hint() {
            Some(detail) => anyhow::anyhow!("The agent took too long to answer {method}: {detail}"),
            None => anyhow::anyhow!("The agent took too long to answer {method}."),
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
    fn agy_acp_command_detection_injects_cli_log_only_for_unconfigured_agy_acp() {
        assert!(is_agy_acp_command("agy", &["acp".into()]));
        assert!(is_agy_acp_command("/Users/me/.local/bin/agy", &["acp".into(), "--add-dir".into(), "/tmp".into()]));
        assert!(is_agy_acp_command(r"C:\Users\me\agy.exe", &["acp".into()]));
        assert!(!is_agy_acp_command("agy", &["acp".into(), "--cli_log_file".into(), "/tmp/x.log".into()]));
        assert!(!is_agy_acp_command("agy", &["acp".into(), "--log-file=/tmp/x.log".into()]));
        assert!(!is_agy_acp_command("claude-agent-acp", &[]));
        assert!(!is_agy_acp_command("scripted_agent", &["--antigravity".into()]));
    }

    #[test]
    fn extract_agy_backend_error_picks_post_auth_network_or_region_cause_and_ignores_boot_noise() {
        // Real region 403 error after OAuth succeeds; trailing `context canceled` on shutdown is ignored.
        let region_log = "\
W1212 09:38:25.100 10 cache.go:269] Cache(loadCodeAssistResponse): Singleflight refresh failed: error getting token source: You are not logged into Antigravity.
I1212 09:38:25.200 10 server_oauth.go:226] OAuth: authenticated successfully as dev@example.com
E1212 09:38:25.735 27 server.go:774] failed to get model config: failed to get load code assist response: PERMISSION_DENIED (code 403): User location is not supported for the API use.
E1212 09:38:25.741 27 server.go:774] failed to get model config: context canceled
";
        assert_eq!(
            extract_agy_backend_error(region_log).as_deref(),
            Some("PERMISSION_DENIED (code 403): User location is not supported for the API use.")
        );

        // Network failure after auth succeeds.
        let net_log = "\
I1212 09:37:43.400 40 auth.go:157] ChainedAuth: authenticated via keyring
E1212 09:37:43.534 70 server.go:774] failed to get model config: failed to get load code assist response: Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": dial tcp 127.0.0.1:1: connect: connection refused
";
        assert_eq!(
            extract_agy_backend_error(net_log).as_deref(),
            Some(
                "Post \"https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist\": dial tcp 127.0.0.1:1: connect: connection refused"
            )
        );

        // HTTP 200 ineligible/empty catalog after OAuth succeeded: must NOT falsely report boot-time sign-out.
        let empty_catalog_log = "\
W1212 09:38:40.798 16 cache.go:269] Cache(loadCodeAssistResponse): Singleflight refresh failed: error getting token source: You are not logged into Antigravity.
I1212 09:38:40.939 40 server_oauth.go:226] OAuth: authenticated successfully as dev@example.com
E1212 09:38:41.029 233 errorreport.go:282] failed to construct executor: plan model not specified; you must specify a valid model
";
        assert_eq!(extract_agy_backend_error(empty_catalog_log), None);

        // Truly signed out (no auth success marker): surfaces the sign-in error.
        let signed_out_log = "\
W1212 09:38:40.798 16 cache.go:269] Cache(loadCodeAssistResponse): Singleflight refresh failed: error getting token source: You are not logged into Antigravity.
";
        assert_eq!(extract_agy_backend_error(signed_out_log).as_deref(), Some("You are not logged into Antigravity."));
    }

    #[tokio::test]
    async fn read_bounded_acp_line_skips_oversized_frames_and_tracks_agent_child_pids() {
        let payload = b"{\"ok\":1}\nTOO_BIG_0123456789\n{\"ok\":2}\r\n";
        let mut reader = BufReader::new(&payload[..]);
        let mut buf = Vec::new();
        let mut overflowed = false;
        assert_eq!(read_bounded_acp_line(&mut reader, &mut buf, &mut overflowed, 12).await.unwrap(), Some(true));
        assert_eq!(buf, b"{\"ok\":1}");
        buf.clear();
        assert_eq!(read_bounded_acp_line(&mut reader, &mut buf, &mut overflowed, 12).await.unwrap(), Some(false));
        buf.clear();
        assert_eq!(read_bounded_acp_line(&mut reader, &mut buf, &mut overflowed, 12).await.unwrap(), Some(true));
        assert_eq!(buf, b"{\"ok\":2}");
        buf.clear();
        assert_eq!(read_bounded_acp_line(&mut reader, &mut buf, &mut overflowed, 12).await.unwrap(), None);

        // Verify cancel-safety when dropped between two chunks of the same JSON-RPC line.
        let (mut writer, reader_end) = tokio::io::duplex(64);
        let mut reader = BufReader::new(reader_end);
        let mut buf = Vec::new();
        let mut overflowed = false;
        writer.write_all(b"{\"id\":2,").await.unwrap();
        let cancelled = tokio::select! {
            biased;
            _ = read_bounded_acp_line(&mut reader, &mut buf, &mut overflowed, 64) => false,
            _ = tokio::task::yield_now() => true,
        };
        assert!(cancelled);
        assert_eq!(buf, b"{\"id\":2,");
        writer.write_all(b"\"result\":{}}\n").await.unwrap();
        assert_eq!(read_bounded_acp_line(&mut reader, &mut buf, &mut overflowed, 64).await.unwrap(), Some(true));
        assert_eq!(buf, b"{\"id\":2,\"result\":{}}");

        // Spawn a nested shell child and verify `is_agent_peer_pid` detects both the registered
        // root PID and its grandchild while never matching `icebowd`'s own PID.
        #[cfg(unix)]
        {
            let mut parent = Command::new("/bin/sh").args(["-c", "sleep 5"]).process_group(0).spawn().unwrap();
            let parent_pid = parent.id().unwrap();
            register_agent_pid(Some(parent_pid));
            assert!(is_agent_peer_pid(parent_pid));
            assert!(!is_agent_peer_pid(std::process::id()));
            let _ = parent.kill().await;
            unregister_agent_pid(Some(parent_pid));
            assert!(!is_agent_peer_pid(parent_pid));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_agent_telling_a_long_session_over_is_waited_for_until_it_goes_quiet() {
        let quiet = Duration::from_millis(1500);
        let agent = |script: &str| {
            let update = r#"{"jsonrpc":"2.0","method":"session/update","params":{"update":{}}}"#;
            let script = format!("read asked; u() {{ sleep 0.5; echo '{update}'; }}; {script}");
            Wire::start(&["/bin/sh".into(), "-c".into(), script], None, &[]).unwrap()
        };
        let answers = r#"u; u; u; u; u; echo '{"jsonrpc":"2.0","id":1,"result":{"ok":true}}'; sleep 5"#;
        let mut heard = 0;
        let answer = agent(answers).call_replaying("session/load", json!({}), quiet, |_| heard += 1).await.unwrap();
        assert_eq!((answer["ok"].as_bool(), heard), (Some(true), 5), "it told of the session for longer than `quiet`");

        let why = agent("u; sleep 10").call_replaying("session/load", json!({}), quiet, |_| {}).await.unwrap_err();
        assert!(why.to_string().contains("too long to answer session/load"), "{why:#}");

        let why = agent(answers).call_hearing("session/new", json!({}), quiet, |_| {}).await.unwrap_err();
        assert!(why.to_string().contains("too long to answer session/new"), "any other call has only so long: {why:#}");
    }

    #[test]
    fn worth_retrying_uses_structured_io_and_jsonrpc_errors_without_false_prose_matches() {
        let missing = anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::NotFound, "No such file"))
            .context("`claude-agent-acp` could not be started");
        assert!(!worth_retrying(&missing));

        let broken_pipe = anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "pipe closed"))
            .context("the agent stopped listening");
        assert!(worth_retrying(&broken_pipe));

        let invalid_params = anyhow::Error::new(refusal(&json!({ "code": -32602, "message": "Invalid params" })))
            .context("The agent could not go on");
        assert!(!worth_retrying(&invalid_params));

        let too_long = anyhow::Error::new(refusal(&json!({
            "code": -32603,
            "message": "Internal error: prompt is too long: 210000 tokens > 200000 maximum"
        })))
        .context("The agent could not go on");
        assert!(!worth_retrying(&too_long));

        let invalid_kind = anyhow::Error::new(refusal(&json!({
            "code": -32603,
            "message": "Bad input",
            "data": { "errorKind": "invalid_request_error" }
        })));
        assert!(!worth_retrying(&invalid_kind));

        let overloaded = anyhow::Error::new(refusal(&json!({
            "code": -32603,
            "message": "Internal error: Overloaded — user mentioned a valid model in prompt"
        })))
        .context("The agent could not go on");
        assert!(worth_retrying(&overloaded), "echoed user prose must not disable retry on transient -32603");
    }
}
