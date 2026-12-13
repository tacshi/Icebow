//! Stdio MCP server bridge (`altond rex mcp`) and portable Python 3 script generator
//! (`altond rex mcp-script`) that expose Alton's `rex -C <label> do alton.*` client actions
//! as native MCP tools to coding agents (Claude Code, Codex, OpenCode) running inside Rex.
//!
//! Because every call rides over Rex's existing authenticated control socket, no extra ports,
//! API keys, or Tailscale setup are needed on the Rex host.

use std::{
    io::{BufRead, Write},
    path::PathBuf,
    process::{Command, Stdio},
};

use serde_json::{Value, json};

const MCP_PROTOCOL: &str = "2025-06-18";
const MAX_MCP_STDIN_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_CONCURRENT_TOOL_CALLS: usize = 32;

struct WorkerLimiter {
    active: std::sync::Mutex<usize>,
    cvar: std::sync::Condvar,
}

impl WorkerLimiter {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { active: std::sync::Mutex::new(0), cvar: std::sync::Condvar::new() })
    }

    fn acquire(self: &std::sync::Arc<Self>) -> WorkerPermit {
        let mut count = self.active.lock().unwrap_or_else(|e| e.into_inner());
        while *count >= MAX_CONCURRENT_TOOL_CALLS {
            count = self.cvar.wait(count).unwrap_or_else(|e| e.into_inner());
        }
        *count += 1;
        WorkerPermit { limiter: self.clone() }
    }
}

struct WorkerPermit {
    limiter: std::sync::Arc<WorkerLimiter>,
}

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        let mut count = self.limiter.active.lock().unwrap_or_else(|e| e.into_inner());
        *count = count.saturating_sub(1);
        self.limiter.cvar.notify_one();
    }
}

fn read_bounded_stdin_line<R: BufRead>(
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

/// Configuration for the stdio MCP bridge that tunnels over `rex -C <client_label>`.
#[derive(Debug, Clone)]
pub struct RexMcpConfig {
    pub client_label: String,
    pub server: Option<String>,
    pub rex_bin: Option<PathBuf>,
}

impl Default for RexMcpConfig {
    fn default() -> Self {
        Self { client_label: "alton".to_owned(), server: None, rex_bin: None }
    }
}

/// Runs the blocking stdio JSON-RPC 2.0 MCP server loop until stdin closes.
pub fn serve_rex_mcp(cfg: RexMcpConfig) {
    let cfg = std::sync::Arc::new(cfg);
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let writer = std::thread::spawn(move || {
        for reply in rx {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    });

    let limiter = WorkerLimiter::new();
    let mut stdin = std::io::stdin().lock();
    let mut line_buf = Vec::with_capacity(4096);
    loop {
        match read_bounded_stdin_line(&mut stdin, &mut line_buf, MAX_MCP_STDIN_LINE_BYTES) {
            Ok(Some(true)) => {}
            Ok(Some(false)) => continue,
            Ok(None) | Err(_) => break,
        }
        let Ok(line) = std::str::from_utf8(&line_buf) else { continue };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(trimmed) else { continue };
        let method = message["method"].as_str().unwrap_or_default();

        if method == "tools/call" {
            let permit = limiter.acquire();
            let tx = tx.clone();
            let cfg = cfg.clone();
            std::thread::spawn(move || {
                let _permit = permit;
                let reply =
                    handle_message(&message, || discover_tools(&cfg), |tool, args| invoke_tool(&cfg, tool, args));
                if let Some(reply) = reply {
                    let _ = tx.send(reply);
                }
            });
            continue;
        }

        let reply = handle_message(&message, || discover_tools(&cfg), |tool, args| invoke_tool(&cfg, tool, args));
        if let Some(reply) = reply
            && tx.send(reply).is_err()
        {
            break;
        }
    }

    drop(tx);
    let _ = writer.join();
}

/// Maps an MCP tool name (`alton_message_session` or `alton.message_session`) back to the Rex
/// client action name (`alton.message_session`). Rejects non-Alton action names.
pub fn mcp_tool_to_rex_action(tool_name: &str) -> Result<String, String> {
    let trimmed = tool_name.trim();
    if let Some(rest) = trimmed.strip_prefix("alton.") {
        if valid_action_suffix(rest) {
            return Ok(format!("alton.{rest}"));
        }
    } else if let Some(rest) = trimmed.strip_prefix("alton_")
        && valid_action_suffix(rest)
    {
        return Ok(format!("alton.{rest}"));
    }
    Err(format!("Unknown Alton Rex tool `{tool_name}`."))
}

/// Maps a Rex client action name (`alton.message_session`) to an MCP-safe tool name (`alton_message_session`).
pub fn rex_action_to_mcp_tool(action_name: &str) -> Option<String> {
    let rest = action_name.trim().strip_prefix("alton.")?;
    valid_action_suffix(rest).then(|| format!("alton_{rest}"))
}

fn valid_action_suffix(suffix: &str) -> bool {
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Converts a Rex `actions --json` payload (either a JSON array or `{ "actions": [...] }`) into
/// MCP `tools/list` tool descriptors for every `alton.*` action.
pub fn actions_json_to_mcp_tools(raw: &Value) -> Vec<Value> {
    let items =
        raw.as_array().or_else(|| raw.get("actions").and_then(Value::as_array)).map(Vec::as_slice).unwrap_or(&[]);
    let mut out = Vec::new();
    for item in items {
        let Some(action_name) = item["name"].as_str() else { continue };
        let Some(mcp_name) = rex_action_to_mcp_tool(action_name) else { continue };
        let description = item["description"]
            .as_str()
            .or_else(|| item["title"].as_str())
            .unwrap_or("Alton action over Rex.")
            .to_owned();
        let input_schema = item
            .get("args")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        out.push(json!({
            "name": mcp_name,
            "description": description,
            "inputSchema": input_schema,
        }));
    }
    out
}

fn static_fallback_tools() -> Value {
    let actions = crate::host::alton_client_actions();
    Value::Array(actions_json_to_mcp_tools(&actions))
}

fn resolve_rex_binary(override_bin: Option<&PathBuf>) -> PathBuf {
    if let Some(p) = override_bin {
        return p.clone();
    }
    if let Ok(env_bin) = std::env::var("REX_BIN")
        && !env_bin.trim().is_empty()
    {
        return PathBuf::from(env_bin);
    }
    #[cfg(target_os = "macos")]
    {
        let bundled = PathBuf::from("/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex");
        if bundled.is_file() {
            return bundled;
        }
    }
    PathBuf::from("rex")
}

fn discover_tools(cfg: &RexMcpConfig) -> Value {
    let bin = resolve_rex_binary(cfg.rex_bin.as_ref());
    let mut cmd = Command::new(&bin);
    if let Some(ref server) = cfg.server {
        cmd.args(["-S", server]);
    }
    cmd.args(["-C", &cfg.client_label, "--timeout", "8s", "actions", "--json"]);
    cmd.stdin(Stdio::null());
    if let Ok(out) = cmd.output()
        && out.status.success()
        && let Ok(parsed) = serde_json::from_slice::<Value>(&out.stdout)
    {
        let live = actions_json_to_mcp_tools(&parsed);
        if !live.is_empty() {
            return Value::Array(live);
        }
    }
    static_fallback_tools()
}

fn timeout_secs_for_args(args: &Value) -> u64 {
    let wait = args["wait_seconds"].as_u64().unwrap_or(0).min(45);
    wait.saturating_add(15).clamp(15, 60)
}

fn rex_env_pane_context() -> (Option<String>, Option<String>) {
    let session = std::env::var("REX_SESSION")
        .or_else(|_| std::env::var("REX_SESSION_ID"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let block = std::env::var("REX_BLOCK")
        .or_else(|_| std::env::var("REX_BLOCK_ID"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    (session, block)
}

fn invoke_tool(cfg: &RexMcpConfig, tool_name: &str, args: &Value) -> Result<String, String> {
    let action = mcp_tool_to_rex_action(tool_name)?;
    let bin = resolve_rex_binary(cfg.rex_bin.as_ref());
    let timeout_secs = timeout_secs_for_args(args);
    let args_obj = if args.is_object() { args.clone() } else { json!({}) };
    let payload_bytes = serde_json::to_vec(&args_obj).map_err(|e| format!("encode arguments: {e}"))?;

    let mut cmd = Command::new(&bin);
    if let Some(ref server) = cfg.server {
        cmd.args(["-S", server]);
    }
    cmd.args(["-C", &cfg.client_label, "--timeout", &format!("{timeout_secs}s")]);

    let (env_session, env_block) = rex_env_pane_context();
    cmd.arg("do");
    if let Some(ref sid) = env_session {
        cmd.args(["-s", sid]);
    }
    if let Some(ref bid) = env_block {
        cmd.args(["-b", bid]);
    }
    cmd.args([&action, "--args", "-", "--json"]);
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to launch `{}`: {e}. Ensure `rex` is installed and in PATH.", bin.display()))?;
    let mut write_err = None;
    if let Some(mut stdin) = child.stdin.take()
        && let Err(e) = stdin.write_all(&payload_bytes)
    {
        write_err = Some(format!("write args to rex stdin: {e}"));
    }
    let output = child.wait_with_output().map_err(|e| format!("wait for rex CLI: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();

    if !output.status.success() {
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else if let Some(err) = write_err {
            err
        } else {
            format!("rex exited with status {}", output.status)
        };
        return Err(detail);
    }
    if let Some(err) = write_err {
        return Err(err);
    }
    if stdout.is_empty() {
        return Ok("{}".to_owned());
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(&stdout) {
        let unwrapped = parsed.get("result").unwrap_or(&parsed);
        return Ok(serde_json::to_string_pretty(unwrapped).unwrap_or(stdout));
    }
    Ok(stdout)
}

pub(crate) fn handle_message(
    message: &Value,
    list_tools: impl FnOnce() -> Value,
    invoke: impl FnOnce(&str, &Value) -> Result<String, String>,
) -> Option<Value> {
    let id = message.get("id").filter(|id| !id.is_null())?.clone();
    let method = message["method"].as_str().unwrap_or_default();
    let result = match method {
        "initialize" => {
            let version = message["params"]["protocolVersion"].as_str().unwrap_or(MCP_PROTOCOL);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": {
                    "name": "alton-rex",
                    "version": env!("CARGO_PKG_VERSION"),
                }
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": list_tools() }),
        "tools/call" => {
            let tool_name = message["params"]["name"].as_str().unwrap_or_default();
            let args = message["params"].get("arguments").cloned().unwrap_or_else(|| json!({}));
            match invoke(tool_name, &args) {
                Ok(text) => json!({ "content": [{ "type": "text", "text": text }], "isError": false }),
                Err(why) => json!({ "content": [{ "type": "text", "text": why }], "isError": true }),
            }
        }
        other => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("Method `{other}` is not supported by alton-rex MCP bridge.")
                }
            }));
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// Generates a zero-dependency Python 3 stdio MCP bridge script (`alton-rex-mcp.py`) for remote
/// Rex hosts that do not have `altond` installed.
pub fn portable_python_script(client_label: &str, server: Option<&str>) -> String {
    let server_default = server.unwrap_or("");
    format!(
        r#"#!/usr/bin/env python3
"""Zero-dependency stdio MCP bridge from Rex agents to a connected Alton computer.

Tunnels MCP tool calls over `rex -C {client_label} do alton.* --args - --json`.
No extra ports, tokens, or Tailscale setup required on this Rex host.
"""

import json
import os
import shutil
import subprocess
import sys

CLIENT_LABEL = os.environ.get("ALTON_REX_CLIENT", {client_label:?})
SERVER = os.environ.get("ALTON_REX_SERVER", {server_default:?})
PROTOCOL = "2025-06-18"


def find_rex() -> str:
    env_bin = os.environ.get("REX_BIN", "").strip()
    if env_bin:
        return env_bin
    mac_bin = "/Applications/Rex.app/Contents/Helpers/Rex Server.rex/Contents/MacOS/rex"
    if os.path.isfile(mac_bin) and os.access(mac_bin, os.X_OK):
        return mac_bin
    return shutil.which("rex") or "rex"


def base_cmd(timeout_secs: int) -> list[str]:
    cmd = [find_rex()]
    if SERVER:
        cmd.extend(["-S", SERVER])
    cmd.extend(["-C", CLIENT_LABEL, "--timeout", f"{{timeout_secs}}s"])
    return cmd


def discover_tools() -> list[dict]:
    try:
        proc = subprocess.run(
            base_cmd(8) + ["actions", "--json"],
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            check=False,
        )
        if proc.returncode != 0 or not proc.stdout.strip():
            return []
        parsed = json.loads(proc.stdout)
        items = parsed if isinstance(parsed, list) else parsed.get("actions", [])
    except Exception:
        return []
    tools = []
    for item in items:
        name = item.get("name", "")
        if not isinstance(name, str) or not name.startswith("alton."):
            continue
        suffix = name[len("alton."):]
        tools.append({{
            "name": f"alton_{{suffix}}",
            "description": item.get("description") or item.get("title") or "Alton action over Rex.",
            "inputSchema": item.get("args") if isinstance(item.get("args"), dict) else {{"type": "object", "properties": {{}}}},
        }})
    return tools


def invoke_tool(tool_name: str, args: dict) -> tuple[str, bool]:
    if tool_name.startswith("alton_"):
        action = "alton." + tool_name[len("alton_"):]
    elif tool_name.startswith("alton."):
        action = tool_name
    else:
        return f"Unknown Alton Rex tool: {{tool_name}}", True

    wait = args.get("wait_seconds", 0)
    try:
        wait_secs = max(0, min(45, int(wait)))
    except Exception:
        wait_secs = 0
    timeout_secs = max(15, min(60, wait_secs + 15))

    cmd = base_cmd(timeout_secs) + ["do"]
    sess = (os.environ.get("REX_SESSION") or os.environ.get("REX_SESSION_ID") or "").strip()
    blk = (os.environ.get("REX_BLOCK") or os.environ.get("REX_BLOCK_ID") or "").strip()
    if sess:
        cmd.extend(["-s", sess])
    if blk:
        cmd.extend(["-b", blk])
    cmd.extend([action, "--args", "-", "--json"])

    try:
        proc = subprocess.run(
            cmd,
            input=json.dumps(args),
            capture_output=True,
            text=True,
            check=False,
        )
    except Exception as exc:
        return f"Failed to run rex CLI: {{exc}}", True

    stdout = proc.stdout.strip()
    stderr = proc.stderr.strip()
    if proc.returncode != 0:
        return stderr or stdout or f"rex exited with code {{proc.returncode}}", True
    if not stdout:
        return "{{}}", False
    try:
        parsed = json.loads(stdout)
        unwrapped = parsed.get("result", parsed) if isinstance(parsed, dict) else parsed
        return json.dumps(unwrapped, indent=2), False
    except Exception:
        return stdout, False


def main() -> None:
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except Exception:
            continue
        req_id = msg.get("id")
        if req_id is None:
            continue
        method = msg.get("method", "")
        params = msg.get("params") or {{}}
        if method == "initialize":
            ver = params.get("protocolVersion") or PROTOCOL
            result = {{
                "protocolVersion": ver,
                "capabilities": {{"tools": {{}}}},
                "serverInfo": {{"name": "alton-rex", "version": "1.0"}},
            }}
            reply = {{"jsonrpc": "2.0", "id": req_id, "result": result}}
        elif method == "ping":
            reply = {{"jsonrpc": "2.0", "id": req_id, "result": {{}}}}
        elif method == "tools/list":
            reply = {{"jsonrpc": "2.0", "id": req_id, "result": {{"tools": discover_tools()}}}}
        elif method == "tools/call":
            name = params.get("name", "")
            args = params.get("arguments") if isinstance(params.get("arguments"), dict) else {{}}
            text, is_err = invoke_tool(name, args)
            reply = {{
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {{"content": [{{"type": "text", "text": text}}], "isError": is_err}},
            }}
        else:
            reply = {{
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {{"code": -32601, "message": f"Method {{method}} not supported"}},
            }}
        sys.stdout.write(json.dumps(reply) + "\n")
        sys.stdout.flush()


if __name__ == "__main__":
    main()
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_mcp_tool_names_and_rex_actions_safely() {
        assert_eq!(rex_action_to_mcp_tool("alton.message_session").as_deref(), Some("alton_message_session"));
        assert_eq!(rex_action_to_mcp_tool("alton.consult").as_deref(), Some("alton_consult"));
        assert_eq!(rex_action_to_mcp_tool("pane.split"), None);
        assert_eq!(rex_action_to_mcp_tool("alton.bad-name"), None);

        assert_eq!(mcp_tool_to_rex_action("alton_message_session").as_deref(), Ok("alton.message_session"));
        assert_eq!(mcp_tool_to_rex_action("alton.notify").as_deref(), Ok("alton.notify"));
        assert!(mcp_tool_to_rex_action("pane_split").is_err());
        assert!(mcp_tool_to_rex_action("alton_../evil").is_err());
    }

    #[test]
    fn converts_alton_actions_to_mcp_tools_and_handles_jsonrpc_lifecycle() {
        let tools = actions_json_to_mcp_tools(&crate::host::alton_client_actions());
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        for expected in [
            "alton_list_sessions",
            "alton_message_session",
            "alton_start_session",
            "alton_wait_session",
            "alton_read_session",
            "alton_list_computers",
            "alton_consult",
            "alton_notify",
            "alton_hand_file",
            "alton_run_on_computer",
            "alton_remote_job",
        ] {
            assert!(names.contains(&expected), "missing {expected} in {names:?}");
        }

        // Notifications (no id) produce no reply.
        assert_eq!(
            handle_message(
                &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                || Value::Array(Vec::new()),
                |_, _| Ok(String::new()),
            ),
            None
        );

        // `initialize` echoes protocol version and advertises tools capability.
        let init = handle_message(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2024-11-05" } }),
            || Value::Array(Vec::new()),
            |_, _| Ok(String::new()),
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "alton-rex");

        // `tools/list` returns discovered tools.
        let listed = handle_message(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            static_fallback_tools,
            |_, _| Ok(String::new()),
        )
        .unwrap();
        assert!(listed["result"]["tools"].as_array().unwrap().len() >= 11);

        // `tools/call` forwards tool name + args and wraps text response.
        let called = handle_message(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "alton_notify", "arguments": { "title": "Build done" } }
            }),
            || Value::Array(Vec::new()),
            |name, args| {
                assert_eq!(name, "alton_notify");
                assert_eq!(args["title"], "Build done");
                Ok("{\"sent\":true}".to_owned())
            },
        )
        .unwrap();
        assert_eq!(called["result"]["isError"], json!(false));
        assert_eq!(called["result"]["content"][0]["text"], "{\"sent\":true}");

        // Timeout scales above `wait_seconds`.
        assert_eq!(timeout_secs_for_args(&json!({})), 15);
        assert_eq!(timeout_secs_for_args(&json!({ "wait_seconds": 25 })), 40);
    }

    #[test]
    fn portable_python_script_embeds_client_label_and_server() {
        let script = portable_python_script("alton-mac", Some("linux.tail.ts.net"));
        assert!(script.starts_with("#!/usr/bin/env python3"));
        assert!(script.contains("\"alton-mac\""));
        assert!(script.contains("\"linux.tail.ts.net\""));
        assert!(script.contains("actions"));
        assert!(script.contains("--args"));
    }
}
