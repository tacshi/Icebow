//! Standard stdio MCP client bridge (`"tier": "mcp"`), mounting unmodified MCP servers into
//! Alton's `EffectScope`, OS sandbox, Keychain `secret_env`, and 5-strike circuit breaker.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use alton_proto::{PluginToolSpec, encode_plugin_tool_name, valid_plugin_tool_name};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};

use super::{
    manifest::PermissionsSpec,
    sandbox::{self, SandboxPaths},
    subprocess::{
        HostContext, MAX_STDERR_LINE_BYTES, MAX_STDOUT_LINE_BYTES, PgidRegistry, RpcCallError,
        configure_clean_child_env, read_bounded_line, register_pgid, scrub_secret_values, unregister_pgid,
    },
};
use crate::machine::terminals::job::Tree;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MCP_INIT_TIMEOUT: Duration = Duration::from_secs(8);

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, RpcCallError>>>>;

struct PendingMcpGuard<'a> {
    pending: &'a PendingMap,
    id: Option<u64>,
}

impl Drop for PendingMcpGuard<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        }
    }
}

/// Supervises a standard stdio MCP server (`initialize` -> `tools/list` -> `tools/call`).
pub(super) struct McpBridgeProcess {
    plugin_id: String,
    child_pid: Option<u32>,
    pgids: PgidRegistry,
    tree: Arc<Option<Tree>>,
    sandboxed: bool,
    alive: Arc<AtomicBool>,
    exited: tokio::sync::watch::Receiver<bool>,
    next_id: AtomicU64,
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    /// Maps normalized Alton tool slug (`getissue`) back to the exact wire MCP tool name (`getIssue`).
    orig_tool_names: Mutex<HashMap<String, String>>,
}

impl McpBridgeProcess {
    pub(super) async fn spawn(
        alton_home: &Path,
        plugin_dir: &Path,
        command: &[String],
        env: &BTreeMap<String, String>,
        permissions: &PermissionsSpec,
        ctx: Arc<HostContext>,
    ) -> std::result::Result<Arc<Self>, RpcCallError> {
        let Some((program, args)) = command.split_first() else {
            return Err(RpcCallError::Transport("empty MCP server command".into()));
        };
        let roots = ctx.bridge.workspace_roots();
        let sbx_paths = SandboxPaths { alton_home, plugin_dir, data_dir: ctx.storage.dir(), workspace_roots: &roots };
        let wrapped = sandbox::wrap_command(program, args, permissions, &sbx_paths)
            .map_err(|e| RpcCallError::Transport(format!("{e:#}")))?;

        let mut cmd = Command::new(&wrapped.program);
        configure_clean_child_env(&mut cmd, env, &roots);
        cmd.args(&wrapped.args)
            .current_dir(plugin_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|e| {
            RpcCallError::Transport(format!("could not spawn MCP plugin `{}` (`{program}`): {e}", ctx.plugin_id))
        })?;
        let child_pid = child.id();
        register_pgid(&ctx.pgids, child_pid);
        let tree = Arc::new(Tree::of(child_pid));
        let Some(stdin) = child.stdin.take() else {
            unregister_pgid(&ctx.pgids, child_pid);
            return Err(RpcCallError::Transport("missing MCP stdin".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            unregister_pgid(&ctx.pgids, child_pid);
            return Err(RpcCallError::Transport("missing MCP stdout".into()));
        };
        let Some(stderr) = child.stderr.take() else {
            unregister_pgid(&ctx.pgids, child_pid);
            return Err(RpcCallError::Transport("missing MCP stderr".into()));
        };

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let alive = Arc::new(AtomicBool::new(true));
        let (exit_tx, exited) = tokio::sync::watch::channel(false);
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));

        tokio::spawn(async move {
            let mut writer = stdin;
            while let Some(line) = stdin_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                    break;
                }
            }
        });

        let err_plugin = ctx.plugin_id.clone();
        let err_scope = ctx.scope.clone();
        let err_secrets = ctx.secrets.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::with_capacity(512);
            while let Ok(Some(valid)) = read_bounded_line(&mut reader, &mut buf, MAX_STDERR_LINE_BYTES).await {
                if !valid {
                    continue;
                }
                let text = String::from_utf8_lossy(&buf);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let scrubbed = scrub_secret_values(trimmed, &err_secrets, &err_plugin);
                    crate::host_log!("mcp-plugin {err_plugin}: {scrubbed}");
                    err_scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(scrubbed);
                }
            }
        });

        let proc = Arc::new(Self {
            plugin_id: ctx.plugin_id.clone(),
            child_pid,
            pgids: ctx.pgids.clone(),
            tree: tree.clone(),
            sandboxed: wrapped.sandboxed,
            alive: alive.clone(),
            exited,
            next_id: AtomicU64::new(1),
            stdin_tx: stdin_tx.clone(),
            pending: pending.clone(),
            orig_tool_names: Mutex::new(HashMap::new()),
        });

        let read_proc = Arc::downgrade(&proc);
        let read_ctx = ctx.clone();
        let read_pgids = ctx.pgids.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::with_capacity(4096);
            loop {
                match read_bounded_line(&mut reader, &mut buf, MAX_STDOUT_LINE_BYTES).await {
                    Ok(Some(false)) => continue,
                    Ok(Some(true)) => {
                        let Ok(line) = std::str::from_utf8(&buf) else {
                            continue;
                        };
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(frame) = serde_json::from_str::<Value>(trimmed) else { continue };
                        if let Some(method) = frame["method"].as_str() {
                            if method == "ping"
                                && let Some(id) = frame.get("id").cloned()
                            {
                                let pong = json!({ "jsonrpc": "2.0", "id": id, "result": {} });
                                let _ = stdin_tx.send(format!("{pong}\n"));
                            } else if method == "notifications/tools/list_changed"
                                && let Some(upgraded) = read_proc.upgrade()
                            {
                                let ctx_refresh = read_ctx.clone();
                                tokio::spawn(async move {
                                    let _ = upgraded.refresh_tools(&ctx_refresh).await;
                                });
                            }
                        } else if let Some(id) = frame["id"].as_u64() {
                            let sender = pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                            if let Some(sender) = sender {
                                let outcome = if let Some(err) = frame.get("error").filter(|v| !v.is_null()) {
                                    let msg =
                                        err["message"].as_str().map(str::to_owned).unwrap_or_else(|| err.to_string());
                                    Err(RpcCallError::App(msg))
                                } else {
                                    Ok(frame.get("result").cloned().unwrap_or(Value::Null))
                                };
                                let _ = sender.send(outcome);
                            }
                        }
                    }
                    Ok(None) | Err(_) => break,
                }
            }
            alive.store(false, Ordering::SeqCst);
            if let Some(t) = tree.as_ref() {
                t.end();
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            unregister_pgid(&read_pgids, child_pid);
            let _ = exit_tx.send(true);
            let drained: Vec<_> = pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err(RpcCallError::Transport("MCP server exited before replying.".into())));
            }
        });

        let init_params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "altond", "version": env!("CARGO_PKG_VERSION") },
        });
        if let Err(why) = proc.request("initialize", init_params, MCP_INIT_TIMEOUT).await {
            proc.terminate();
            return Err(RpcCallError::Transport(format!("MCP plugin `{}` failed initialize: {why}", proc.plugin_id)));
        }
        let initialized = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {},
        });
        let _ = proc.stdin_tx.send(format!("{initialized}\n"));

        if let Err(why) = proc.refresh_tools(&ctx).await {
            proc.terminate();
            return Err(RpcCallError::Transport(format!("MCP plugin `{}` failed `tools/list`: {why}", proc.plugin_id)));
        }
        Ok(proc)
    }

    pub(super) async fn refresh_tools(&self, ctx: &HostContext) -> std::result::Result<(), RpcCallError> {
        let listed = self.request("tools/list", json!({}), MCP_INIT_TIMEOUT).await?;
        let Some(arr) = listed["tools"].as_array() else {
            return Ok(());
        };
        let mut fresh_specs = Vec::new();
        let mut name_map = HashMap::new();
        for item in arr {
            let Some(raw_name) = item["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
            let normalized = normalize_mcp_tool_slug(raw_name);
            if !valid_plugin_tool_name(&normalized) {
                continue;
            }
            let Some(mcp_name) = encode_plugin_tool_name(&ctx.plugin_id, &normalized) else {
                continue;
            };
            let description = item["description"].as_str().unwrap_or_default().to_owned();
            let input_schema =
                item.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            // Policy flags come strictly from `alton-plugin.json`, never from server-provided `readOnlyHint`.
            let (auto_allow, read_only) =
                ctx.declared_tool_policies.get(&normalized).copied().unwrap_or((false, false));
            name_map.insert(normalized.clone(), raw_name.to_owned());
            fresh_specs.push(PluginToolSpec {
                plugin: ctx.plugin_id.clone(),
                name: normalized,
                mcp_name,
                description,
                input_schema,
                read_only,
                auto_allow,
            });
        }
        *self.orig_tool_names.lock().unwrap_or_else(|p| p.into_inner()) = name_map;
        ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).replace_dynamic_tools(fresh_specs);
        ctx.bridge.on_tools_changed();
        Ok(())
    }

    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(super) fn is_sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(super) async fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        let wire_name = self
            .orig_tool_names
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(tool)
            .cloned()
            .unwrap_or_else(|| tool.to_owned());
        let res = self.request("tools/call", json!({ "name": wire_name, "arguments": arguments }), timeout).await?;
        let text = extract_mcp_content_text(&res);
        if res["isError"].as_bool() == Some(true) {
            let msg = if text.is_empty() { "MCP tool returned `isError: true`.".to_owned() } else { text };
            return Err(RpcCallError::App(msg));
        }
        if !text.is_empty() { Ok(json!({ "text": text, "raw": res })) } else { Ok(res) }
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        if !self.is_alive() {
            return Err(RpcCallError::Transport(format!("MCP plugin `{}` is not running.", self.plugin_id)));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);
        let mut req_guard = PendingMcpGuard { pending: &self.pending, id: Some(id) };

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.stdin_tx.send(format!("{payload}\n")).is_err() {
            return Err(RpcCallError::Transport(format!("Could not write to MCP plugin `{}` stdin.", self.plugin_id)));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => {
                req_guard.id = None;
                Ok(val)
            }
            Ok(Ok(Err(rpc_err))) => {
                req_guard.id = None;
                Err(rpc_err)
            }
            Ok(Err(_)) => {
                req_guard.id = None;
                Err(RpcCallError::Transport(format!(
                    "MCP plugin `{}` closed connection while answering `{method}`.",
                    self.plugin_id
                )))
            }
            Err(_) => Err(RpcCallError::Transport(format!(
                "MCP plugin `{}` timed out after {}ms on `{method}`.",
                self.plugin_id,
                timeout.as_millis()
            ))),
        }
    }

    pub(super) fn terminate(&self) {
        self.alive.store(false, Ordering::SeqCst);
        unregister_pgid(&self.pgids, self.child_pid);
        if let Some(tree) = self.tree.as_ref() {
            tree.end();
        }
    }

    /// Terminates the MCP process tree and waits until the child has exited and released OS handles
    /// (such as its working-directory lock on Windows).
    pub(super) async fn terminate_and_wait(&self, timeout: Duration) {
        self.terminate();
        let mut exited = self.exited.clone();
        let _ = tokio::time::timeout(timeout, exited.wait_for(|done| *done)).await;
    }
}

impl Drop for McpBridgeProcess {
    fn drop(&mut self) {
        unregister_pgid(&self.pgids, self.child_pid);
        if self.alive.swap(false, Ordering::SeqCst)
            && let Some(tree) = self.tree.as_ref()
        {
            tree.end();
        }
    }
}

fn normalize_mcp_tool_slug(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' })
        .collect()
}

fn extract_mcp_content_text(res: &Value) -> String {
    let Some(arr) = res["content"].as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        if let Some(t) = item["text"].as_str()
            && !t.is_empty()
        {
            parts.push(t);
        }
    }
    parts.join("\n")
}
