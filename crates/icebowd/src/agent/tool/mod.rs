//! Icebow's MCP tool server: tool naming, recognition and auto-allow rules for agents, and the
//! stdio JSON-RPC `serve_tools` loop.

mod dispatch;
mod forge;
mod format;
pub(in crate::agent) mod own;
mod past;
pub(in crate::agent) mod payload;
mod plugin_mcp;
mod schedules;
mod schema;
mod settings;
#[cfg(test)]
mod tests;
mod watching;

use std::{
    io::{BufRead, Write},
    path::Path,
};

use icebow_proto::{Call, Errand, SessionId};
use serde_json::{Value, json};

pub(crate) use format::{format_elapsed, load_now, told_dev_server_started};
pub(crate) use plugin_mcp::sync_plugin_tool_policies;
pub(crate) use watching::WatchKind;

pub(super) const SERVER: &str = "icebow";
pub(super) const DISABLED_TOOLS_ENV: &str = "ICEBOW_DISABLED_TOOLS";

const LIST: &str = "list_computers";
const LIST_AGENTS: &str = "list_agents";
const START: &str = "start_session";
const MESSAGE: &str = "message_session";
const WAIT: &str = "wait_for_session";
const RUN_ON_COMPUTER: &str = "run_on_computer";
const REMOTE_JOB: &str = "remote_job";
const CLAIM: &str = "claim";
const RELEASE: &str = "release_claim";
const ALLOW: &str = "ask_to_allow";
const UNLOCK: &str = "ask_to_unlock";
const DRAW: &str = "draw";
const CANVAS_OPEN: &str = "canvas_open";
const CANVAS_UPDATE: &str = "canvas_update";
const CANVAS_READ: &str = "canvas_read";
const PREVIEW_OPEN: &str = "preview_open";
const PREVIEW_INSPECT: &str = "preview_inspect";
const PREVIEW_CONSOLE: &str = "preview_console";
const PREVIEW_ACT: &str = "preview_act";
const LINK_GITHUB: &str = "link_github_item";
const WATCH_PR: &str = "watch_pull_request";
const WATCH_BACKGROUND: &str = "watch_background";
const CI_LOGS: &str = "read_ci_logs";
const GH_APPROVAL: &str = "request_github_approval";
const LIST_TERMINALS: &str = "list_terminals";
const READ_TERMINAL: &str = "read_terminal";
const LIST_REX: &str = "list_rex";
const MESSAGE_REX: &str = "message_rex";
const READ_REX: &str = "read_rex";
const START_REX: &str = "start_rex";
const START_DEV_SERVER: &str = "start_dev_server";
const STOP_DEV_SERVER: &str = "stop_dev_server";
const CONSULT: &str = "consult";
const LIST_SIDECARS: &str = "list_sidecars";
const READ_SIDECAR: &str = "read_sidecar";
const READ_MAIN: &str = "read_main";
const READ_MAIN_DIFF: &str = "read_main_diff";
const READ_MAIN_FILE: &str = "read_main_file";
const BROWSE_MAIN_FILES: &str = "browse_main_files";
const BOARD: &str = "board";
const FORGE: &str = forge::FORGE;
const LIST_SCHEDULES: &str = schedules::LIST_SCHEDULES;
const MANAGE_SCHEDULE: &str = schedules::MANAGE_SCHEDULE;
const SCHEDULE_STATUS: &str = schedules::SCHEDULE_STATUS;
const PAST_SESSIONS: &str = past::PAST_SESSIONS;
const SETTINGS: &str = settings::SETTINGS;
const PROPOSE_PLUGIN: &str = plugin_mcp::PROPOSE_PLUGIN;
pub(crate) const READ_PLUGIN_SKILL: &str = plugin_mcp::READ_PLUGIN_SKILL;

pub(crate) const GITHUB_TOOLS: &[&str] = &[LINK_GITHUB, WATCH_PR, CI_LOGS, GH_APPROVAL];
pub(crate) const FORGE_TOOLS: &[&str] = &[FORGE];
pub(crate) const REMOTE_JOB_TOOLS: &[&str] = &[RUN_ON_COMPUTER, REMOTE_JOB];
pub(crate) const REX_TOOLS: &[&str] = &[LIST_REX, MESSAGE_REX, READ_REX, START_REX];
pub(crate) const SIDECAR_ONLY_TOOLS: &[&str] = &[READ_MAIN, READ_MAIN_DIFF, READ_MAIN_FILE, BROWSE_MAIN_FILES];

const MCP: &str = "2025-06-18";
const MCP_INSTRUCTIONS: &str = "Hold `claim` on exclusive host resources (screen, a specific simulator, shared \
    pushes) only during use, never while preparing, then `release_claim` immediately.";
const MAX_MCP_STDIN_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT_TOOL_CALLS: usize = 32;

struct ToolWorkerLimiter {
    active: std::sync::Mutex<usize>,
    cvar: std::sync::Condvar,
}

impl ToolWorkerLimiter {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { active: std::sync::Mutex::new(0), cvar: std::sync::Condvar::new() })
    }

    fn acquire(self: &std::sync::Arc<Self>) -> ToolWorkerPermit {
        let mut count = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *count >= MAX_CONCURRENT_TOOL_CALLS {
            count = self.cvar.wait(count).unwrap_or_else(|e| e.into_inner());
        }
        *count += 1;
        ToolWorkerPermit { limiter: self.clone() }
    }
}

struct ToolWorkerPermit {
    limiter: std::sync::Arc<ToolWorkerLimiter>,
}

impl Drop for ToolWorkerPermit {
    fn drop(&mut self) {
        let mut count = self.limiter.active.lock().unwrap_or_else(|e| e.into_inner());
        *count = count.saturating_sub(1);
        self.limiter.cvar.notify_one();
    }
}

fn read_bounded_tool_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<bool>> {
    buf.clear();
    let mut overflowed = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            if buf.is_empty() && !overflowed {
                return Ok(None);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Some(!overflowed));
        }
        if let Some(nl_pos) = chunk.iter().position(|&b| b == b'\n') {
            let slice = &chunk[..nl_pos];
            if !overflowed {
                if buf.len().saturating_add(slice.len()) <= max_bytes {
                    buf.extend_from_slice(slice);
                    if buf.last() == Some(&b'\r') {
                        buf.pop();
                    }
                } else {
                    buf.clear();
                    overflowed = true;
                }
            }
            reader.consume(nl_pos + 1);
            return Ok(Some(!overflowed));
        }
        let len = chunk.len();
        if !overflowed {
            if buf.len().saturating_add(len) <= max_bytes {
                buf.extend_from_slice(chunk);
            } else {
                buf.clear();
                overflowed = true;
            }
        }
        reader.consume(len);
    }
}

const BUSY: [(&str, &str); 48] = [
    (LIST, "Looking at your computers\u{2026}"),
    (LIST_AGENTS, "Checking available models\u{2026}"),
    (START, "Working in another session\u{2026}"),
    (MESSAGE, "Talking to another session\u{2026}"),
    (WAIT, "Waiting for another session\u{2026}"),
    (RUN_ON_COMPUTER, "Running a command on another computer\u{2026}"),
    (REMOTE_JOB, "Managing remote command\u{2026}"),
    (CLAIM, "Claiming it\u{2026}"),
    (RELEASE, "Letting it go\u{2026}"),
    (ALLOW, "Asking you to allow it\u{2026}"),
    (UNLOCK, "Waiting for you to unlock this computer\u{2026}"),
    (DRAW, "Drawing\u{2026}"),
    (CANVAS_OPEN, "Opening canvas\u{2026}"),
    (CANVAS_UPDATE, "Updating canvas\u{2026}"),
    (CANVAS_READ, "Reading canvas\u{2026}"),
    (PREVIEW_OPEN, "Opening live dev preview\u{2026}"),
    (PREVIEW_INSPECT, "Inspecting preview DOM\u{2026}"),
    (PREVIEW_CONSOLE, "Reading preview console\u{2026}"),
    (PREVIEW_ACT, "Interacting with preview\u{2026}"),
    (LINK_GITHUB, "Linking GitHub item\u{2026}"),
    (WATCH_PR, "Updating PR watch\u{2026}"),
    (WATCH_BACKGROUND, "Setting up background watch\u{2026}"),
    (CI_LOGS, "Reading CI logs\u{2026}"),
    (GH_APPROVAL, "Asking for GitHub approval\u{2026}"),
    (LIST_TERMINALS, "Looking at your terminals\u{2026}"),
    (READ_TERMINAL, "Reading terminal output\u{2026}"),
    (LIST_REX, "Checking Rex servers\u{2026}"),
    (MESSAGE_REX, "Messaging Rex\u{2026}"),
    (READ_REX, "Reading Rex terminal\u{2026}"),
    (START_REX, "Starting Rex pane\u{2026}"),
    (START_DEV_SERVER, "Starting dev server\u{2026}"),
    (STOP_DEV_SERVER, "Stopping dev server\u{2026}"),
    (CONSULT, "Consulting another provider\u{2026}"),
    (LIST_SIDECARS, "Checking right-side sidecars\u{2026}"),
    (READ_SIDECAR, "Reading sidecar output\u{2026}"),
    (READ_MAIN, "Reading main session\u{2026}"),
    (READ_MAIN_DIFF, "Reading main session diff\u{2026}"),
    (READ_MAIN_FILE, "Reading file from main session\u{2026}"),
    (BROWSE_MAIN_FILES, "Browsing main session files\u{2026}"),
    (BOARD, "Updating team board\u{2026}"),
    (FORGE, forge::FORGE_BUSY),
    (LIST_SCHEDULES, "Looking at your schedules\u{2026}"),
    (MANAGE_SCHEDULE, "Asking you about a schedule\u{2026}"),
    (SCHEDULE_STATUS, "Recording schedule status\u{2026}"),
    (PAST_SESSIONS, "Looking through past sessions\u{2026}"),
    (SETTINGS, settings::SETTINGS_BUSY),
    (PROPOSE_PLUGIN, plugin_mcp::PROPOSE_PLUGIN_BUSY),
    (READ_PLUGIN_SKILL, plugin_mcp::READ_PLUGIN_SKILL_BUSY),
];

fn busy(tool: &str) -> Option<&'static str> {
    plugin_mcp::busy_for(tool).or_else(|| BUSY.iter().find(|(name, _)| *name == tool).map(|(_, busy)| *busy))
}

fn auto_allow_lookup(tool: &str) -> Option<&'static str> {
    plugin_mcp::auto_allow_for(tool).or_else(|| BUSY.iter().find(|(name, _)| *name == tool).map(|(_, busy)| *busy))
}

fn read_only_busy(tool: &str) -> Option<&'static str> {
    if let Some(found) = plugin_mcp::read_only_for(tool) {
        return Some(found);
    }
    matches!(
        tool,
        LIST | LIST_AGENTS
            | LIST_REX
            | READ_REX
            | CI_LOGS
            | FORGE
            | LIST_SCHEDULES
            | SCHEDULE_STATUS
            | PAST_SESSIONS
            | LIST_SIDECARS
            | READ_SIDECAR
            | READ_MAIN
            | READ_MAIN_DIFF
            | READ_MAIN_FILE
            | BROWSE_MAIN_FILES
            | CANVAS_READ
            | PREVIEW_INSPECT
            | PREVIEW_CONSOLE
            | READ_PLUGIN_SKILL
            | DRAW
    )
    .then(|| busy(tool))
    .flatten()
}

fn named_with(name: &str, require_mcp: bool, lookup: fn(&str) -> Option<&'static str>) -> Option<(&str, &'static str)> {
    let name = name.trim();
    let mcp = ["mcp__", "mcp.", "mcp/", "mcp_"].into_iter().find_map(|prefix| name.strip_prefix(prefix));
    let served = match mcp {
        Some(served) => served,
        None if require_mcp => return None,
        None => name,
    };
    let rest = served.strip_prefix(SERVER)?;
    let gaps: &[&str] = &["__", ".", "/", ": ", "_"];
    let tool = gaps.iter().find_map(|gap| rest.strip_prefix(gap))?;
    Some((tool, lookup(tool)?))
}

fn mcp_pair(pair: &Value) -> Option<(&str, &str)> {
    let server =
        ["server", "ServerName", "serverName", "server_name"].into_iter().find_map(|key| pair[key].as_str())?;
    let tool = ["tool", "ToolName", "toolName", "tool_name"].into_iter().find_map(|key| pair[key].as_str())?;
    Some((server, tool))
}

fn from_mcp_pair(pair: &Value, lookup: fn(&str) -> Option<&'static str>) -> Option<(&str, &'static str)> {
    let (server, tool) = mcp_pair(pair)?;
    (server == SERVER).then(|| lookup(tool).map(|found| (tool, found))).flatten()
}

fn mcp_tool_title_matches(title: Option<&str>, tool: &str) -> bool {
    title.and_then(|title| title.trim().strip_prefix("MCP Tool ")).map(str::trim) == Some(tool)
}

fn own_inner(call: &Value, strict: bool, lookup: fn(&str) -> Option<&'static str>) -> Option<(&str, &'static str)> {
    if let Some(found) = from_mcp_pair(&call["_meta"]["jetbrains"]["air"]["mcp"], lookup)
        .or_else(|| from_mcp_pair(&call["_meta"]["gemini-cli"]["mcp"], lookup))
    {
        return Some(found);
    }
    let is_mcp = call["_meta"]["is_mcp_tool_call"] == true;
    let explicit = [call["name"].as_str(), call["_meta"]["claudeCode"]["toolName"].as_str()];
    let has_explicit = explicit.iter().any(Option::is_some);
    let from_input = || from_mcp_pair(&call["rawInput"], lookup).or_else(|| from_mcp_pair(&call["args"], lookup));
    if explicit.into_iter().flatten().any(|name| name == "call_mcp_tool") {
        return from_input();
    }
    if (is_mcp || (!strict && !has_explicit))
        && let Some(found) = from_input()
    {
        return Some(found);
    }
    if !has_explicit
        && call["kind"].as_str() != Some("execute")
        && let Some((server, tool)) = mcp_pair(&call["rawInput"]).or_else(|| mcp_pair(&call["args"]))
        && server == SERVER
        && mcp_tool_title_matches(call["title"].as_str(), tool)
    {
        return lookup(tool).map(|found| (tool, found));
    }
    if has_explicit {
        return explicit.into_iter().flatten().find_map(|name| named_with(name, false, lookup));
    }
    let require_mcp = strict || (call["kind"].as_str() == Some("execute") && !is_mcp);
    call["title"].as_str().and_then(|title| named_with(title, require_mcp, lookup))
}

pub(super) fn identify_own(call: &Value) -> Option<own::OwnTool> {
    own_inner(call, false, busy).map(|(tool, busy)| own::OwnTool { tool: tool.to_owned(), busy })
}

#[cfg(test)]
pub(super) fn own(call: &Value) -> Option<&'static str> {
    own_inner(call, false, busy).map(|(_, busy)| busy)
}

fn collect_tool_input_objects<'a>(call: &'a Value, parsed_strings: &'a mut Vec<Value>) -> Vec<&'a Value> {
    let top = [&call["rawInput"], &call["args"], &call["arguments"], &call["input"]];
    for candidate in top {
        if let Some(s) = candidate.as_str()
            && let Ok(val) = serde_json::from_str::<Value>(s)
        {
            parsed_strings.push(val);
        }
        for key in ["arguments", "Arguments"] {
            if let Some(s) = candidate[key].as_str()
                && let Ok(val) = serde_json::from_str::<Value>(s)
            {
                parsed_strings.push(val);
            }
        }
    }
    let mut out = Vec::new();
    for candidate in [
        &call["rawInput"],
        &call["rawInput"]["arguments"],
        &call["rawInput"]["Arguments"],
        &call["args"],
        &call["args"]["arguments"],
        &call["args"]["Arguments"],
        &call["arguments"],
        &call["arguments"]["arguments"],
        &call["arguments"]["Arguments"],
        &call["input"],
        &call["input"]["arguments"],
        &call["input"]["Arguments"],
    ] {
        if candidate.is_object() {
            out.push(candidate);
        }
    }
    for val in parsed_strings.iter() {
        if val.is_object() {
            out.push(val);
        }
        for key in ["arguments", "Arguments"] {
            if val[key].is_object() {
                out.push(&val[key]);
            }
        }
    }
    out
}

fn is_preview_eval_call(call: &Value) -> bool {
    let mut parsed = Vec::new();
    let checks = collect_tool_input_objects(call, &mut parsed);
    checks.into_iter().any(|input| {
        input["action"].as_str().is_some_and(|a| a.eq_ignore_ascii_case("eval"))
            || input["script"].as_str().is_some_and(|s| !s.trim().is_empty())
    })
}

fn is_safe_preview_act_call(call: &Value) -> bool {
    if is_preview_eval_call(call) {
        return false;
    }
    let mut parsed = Vec::new();
    let checks = collect_tool_input_objects(call, &mut parsed);
    checks.into_iter().any(|input| {
        input["action"].as_str().is_some_and(|a| {
            matches!(a.to_ascii_lowercase().as_str(), "click" | "fill" | "select" | "scroll" | "press" | "reload")
        })
    })
}

/// True when `call` targets Icebow's `preview_act` MCP tool and is either `eval` or lacks a
/// verified safe non-`eval` action (so it must be hard-gated and never auto-approved).
pub(super) fn is_gated_preview_act_call(call: &Value) -> bool {
    own_inner(call, false, busy).map(|(_, busy)| busy) == busy(PREVIEW_ACT) && !is_safe_preview_act_call(call)
}

pub(super) fn auto_allow(call: &Value) -> Option<&'static str> {
    let (_, found) = own_inner(call, true, auto_allow_lookup)?;
    if found == busy(PREVIEW_ACT).unwrap_or_default() && !is_safe_preview_act_call(call) {
        return None;
    }
    Some(found)
}

pub(super) fn auto_allow_read_only(call: &Value) -> Option<&'static str> {
    own_inner(call, true, read_only_busy).map(|(_, busy)| busy)
}

/// Returns `(plugin, tool)` if `call` invokes a registered Icebow plugin MCP tool that currently
/// prompts for approval and is eligible for a cross-session user auto-allow grant.
pub(super) fn user_auto_allow_target(call: &Value) -> Option<(String, String)> {
    let (mcp_name, _) = own_inner(call, true, plugin_mcp::can_user_auto_allow)?;
    let (plugin, tool) = icebow_proto::decode_plugin_tool_name(mcp_name)?;
    Some((plugin.to_owned(), tool.to_owned()))
}

/// What an agent may do unasked while it plans: what only reads, and watching what already runs.
pub(super) fn auto_allow_while_planning(call: &Value) -> Option<&'static str> {
    auto_allow_read_only(call).or_else(|| watching::only_watches(call))
}

const CALL_IDS: [&str; 1] = ["claudecode/toolUseId"];
pub(crate) const ANON_CALL_PREFIX: &str = "icebow-anon-";
static ANON_CALL_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn call_id(meta: &Value) -> Option<String> {
    CALL_IDS.iter().find_map(|key| meta[*key].as_str()).map(str::to_owned)
}

fn busy_call_id(call: Option<String>) -> Option<String> {
    call.or_else(|| {
        let seq = ANON_CALL_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Some(format!("{ANON_CALL_PREFIX}{}-{seq}", std::process::id()))
    })
}

struct Telling<'a> {
    home: &'a Path,
    session: &'a SessionId,
    call: Option<String>,
}

impl<'a> Telling<'a> {
    fn busy(home: &'a Path, session: &'a SessionId, tool: &str, call: Option<String>) -> Option<Self> {
        Self::busy_text(home, session, busy(tool)?, call)
    }

    fn busy_text(home: &'a Path, session: &'a SessionId, text: &str, call: Option<String>) -> Option<Self> {
        let telling = Self { home, session, call: busy_call_id(call) };
        telling.tell(Some(text));
        Some(telling)
    }

    fn tell(&self, text: Option<&str>) {
        let call = Call::Busy { session: self.session.clone(), text: text.map(str::to_owned), call: self.call.clone() };
        drop(icebow_client::ask_once(self.home, call));
    }
}

impl Drop for Telling<'_> {
    fn drop(&mut self) {
        self.tell(None);
    }
}

#[cfg(test)]
fn answer(message: &Value, call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>) -> Option<Value> {
    answer_with_disabled(message, &std::collections::HashSet::new(), call)
}

#[cfg(test)]
fn answer_with_disabled(
    message: &Value,
    disabled: &std::collections::HashSet<String>,
    call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>,
) -> Option<Value> {
    answer_with_plugins(message, disabled, Vec::new, call)
}

fn answer_with_plugins(
    message: &Value,
    disabled: &std::collections::HashSet<String>,
    extra_tools: impl FnOnce() -> Vec<Value>,
    call: impl Fn(&Value) -> Result<(String, Option<Errand>), String>,
) -> Option<Value> {
    let method = message["method"].as_str()?;
    let id = message.get("id").filter(|id| !id.is_null())?;
    let result = match method {
        "initialize" => {
            let mut init = json!({
                "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or(MCP),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER, "title": "Icebow", "version": env!("CARGO_PKG_VERSION") }
            });
            if !disabled.contains(CLAIM) {
                init["instructions"] = json!(MCP_INSTRUCTIONS);
            }
            init
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": schema::filtered_tools(disabled, extra_tools()) }),
        "tools/call" => {
            let called_name = message["params"]["name"].as_str().unwrap_or("");
            let outcome = if disabled.contains(called_name) {
                Err(format!("Tool `{called_name}` is disabled for this agent profile."))
            } else {
                call(&message["params"])
            };
            let (text, errand, failed) = match outcome {
                Ok((text, errand)) => (text, errand, false),
                Err(why) => (why, None, true),
            };
            json!({ "content": [{ "type": "text", "text": text }], "isError": failed, "_meta": { SERVER: errand } })
        }
        other => {
            let error = json!({ "code": -32601, "message": format!("Icebow\u{2019}s tools do not offer {other}") });
            return Some(json!({ "jsonrpc": "2.0", "id": id, "error": error }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

pub fn serve_tools(home: &Path, session: &str) {
    let session = SessionId(session.to_owned());
    let disabled = std::sync::Arc::new(schema::disabled_from_env());
    let home = home.to_path_buf();
    let cancelled: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let writer = std::thread::spawn(move || {
        for reply in rx {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    });
    let limiter = ToolWorkerLimiter::new();
    let mut stdin = std::io::stdin().lock();
    let mut line_buf = Vec::with_capacity(4096);
    loop {
        match read_bounded_tool_line(&mut stdin, &mut line_buf, MAX_MCP_STDIN_LINE_BYTES) {
            Ok(Some(true)) => {}
            Ok(Some(false)) => continue,
            Ok(None) | Err(_) => break,
        }
        let Ok(line) = std::str::from_utf8(&line_buf) else { continue };
        let Ok(message) = serde_json::from_str::<Value>(line) else { continue };
        let method = message["method"].as_str().unwrap_or_default();
        if method == "notifications/cancelled" {
            if let Some(req_id) = message["params"].get("requestId").filter(|id| !id.is_null()) {
                cancelled.lock().unwrap_or_else(|e| e.into_inner()).insert(req_id.to_string());
            }
            continue;
        }
        if method == "tools/call" {
            let permit = limiter.acquire();
            let tx = tx.clone();
            let home = home.clone();
            let session = session.clone();
            let disabled = disabled.clone();
            let cancelled = cancelled.clone();
            std::thread::spawn(move || {
                let _permit = permit;
                let req_key = message.get("id").filter(|id| !id.is_null()).map(Value::to_string);
                if let Some(ref key) = req_key
                    && cancelled.lock().unwrap_or_else(|e| e.into_inner()).remove(key)
                {
                    return;
                }
                let reply = answer_with_plugins(
                    &message,
                    &disabled,
                    || plugin_mcp::fetch_mcp_tools(&home),
                    |params| dispatch::call(&home, &session, params),
                );
                if let Some(ref key) = req_key
                    && cancelled.lock().unwrap_or_else(|e| e.into_inner()).remove(key)
                {
                    return;
                }
                if let Some(reply) = reply {
                    let _ = tx.send(reply);
                }
            });
            continue;
        }
        if let Some(reply) = answer_with_plugins(
            &message,
            &disabled,
            || plugin_mcp::fetch_mcp_tools(&home),
            |params| dispatch::call(&home, &session, params),
        ) && tx.send(reply).is_err()
        {
            break;
        }
    }
    drop(tx);
    let _ = writer.join();
}
