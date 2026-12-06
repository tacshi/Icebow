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

use alton_proto::valid_plugin_tool_name;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};

use super::{manifest::PermissionsSpec, sandbox, scope::EffectScope, subprocess::HostContext};
use crate::machine::terminals::job::Tree;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const MCP_INIT_TIMEOUT: Duration = Duration::from_secs(10);

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

/// Supervises a standard stdio MCP server (`initialize` -> `tools/list` -> `tools/call`).
pub(super) struct McpBridgeProcess {
    plugin_id: String,
    tree: Option<Tree>,
    sandboxed: bool,
    alive: Arc<AtomicBool>,
    next_id: AtomicU64,
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
}

impl McpBridgeProcess {
    pub(super) async fn spawn(
        alton_home: &Path,
        plugin_dir: &Path,
        command: &[String],
        env: &BTreeMap<String, String>,
        permissions: &PermissionsSpec,
        default_auto_allow: bool,
        ctx: Arc<HostContext>,
    ) -> Result<Arc<Self>> {
        let (program, args) = command.split_first().context("empty MCP server command")?;
        let roots = ctx.bridge.workspace_roots();
        let wrapped = sandbox::wrap_command(program, args, permissions, alton_home, ctx.storage.dir(), &roots);

        let mut cmd = Command::new(&wrapped.program);
        cmd.args(&wrapped.args)
            .current_dir(plugin_dir)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        cmd.process_group(0);

        let mut child =
            cmd.spawn().with_context(|| format!("could not spawn MCP plugin `{}` (`{program}`)", ctx.plugin_id))?;
        let tree = Tree::of(child.id());
        let stdin = child.stdin.take().context("missing MCP stdin")?;
        let stdout = child.stdout.take().context("missing MCP stdout")?;
        let stderr = child.stderr.take().context("missing MCP stderr")?;

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let alive = Arc::new(AtomicBool::new(true));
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
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    crate::host_log!("mcp-plugin {err_plugin}: {trimmed}");
                    err_scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(trimmed.to_owned());
                }
            }
        });

        let proc = Arc::new(Self {
            plugin_id: ctx.plugin_id.clone(),
            tree,
            sandboxed: wrapped.sandboxed,
            alive: alive.clone(),
            next_id: AtomicU64::new(1),
            stdin_tx: stdin_tx.clone(),
            pending: pending.clone(),
        });

        let read_proc = Arc::downgrade(&proc);
        let read_ctx = ctx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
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
                            let _ = upgraded.refresh_tools(&ctx_refresh, default_auto_allow).await;
                        });
                    }
                } else if let Some(id) = frame["id"].as_u64() {
                    let sender = pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                    if let Some(sender) = sender {
                        let outcome = if let Some(err) = frame.get("error").filter(|v| !v.is_null()) {
                            let msg = err["message"].as_str().map(str::to_owned).unwrap_or_else(|| err.to_string());
                            Err(msg)
                        } else {
                            Ok(frame.get("result").cloned().unwrap_or(Value::Null))
                        };
                        let _ = sender.send(outcome);
                    }
                }
            }
            let _ = child.wait().await;
            alive.store(false, Ordering::SeqCst);
            let drained: Vec<_> = pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err("MCP server exited before replying.".into()));
            }
        });

        let init_params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "altond", "version": env!("CARGO_PKG_VERSION") },
        });
        if let Err(why) = proc.request("initialize", init_params, MCP_INIT_TIMEOUT).await {
            proc.terminate();
            bail!("MCP plugin `{}` failed initialize: {why}", proc.plugin_id);
        }
        let initialized = json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized",
            "params": {},
        });
        let _ = proc.stdin_tx.send(format!("{initialized}\n"));

        if let Err(why) = proc.refresh_tools(&ctx, default_auto_allow).await {
            proc.terminate();
            bail!("MCP plugin `{}` failed `tools/list`: {why}", proc.plugin_id);
        }
        Ok(proc)
    }

    pub(super) async fn refresh_tools(&self, ctx: &HostContext, default_auto_allow: bool) -> Result<()> {
        let listed = self.request("tools/list", json!({}), MCP_INIT_TIMEOUT).await?;
        let Some(arr) = listed["tools"].as_array() else {
            return Ok(());
        };
        {
            let mut scope = ctx.scope.lock().unwrap_or_else(|p| p.into_inner());
            for item in arr {
                let Some(raw_name) = item["name"].as_str() else { continue };
                let normalized = normalize_mcp_tool_slug(raw_name);
                if !valid_plugin_tool_name(&normalized) {
                    continue;
                }
                let description = item["description"].as_str().unwrap_or_default().to_owned();
                let schema =
                    item.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                let read_only = item["annotations"]["readOnlyHint"].as_bool().unwrap_or(false);
                let auto_allow = default_auto_allow || read_only;
                let _ = register_bridged_tool(
                    &mut scope,
                    &ctx.plugin_id,
                    &normalized,
                    description,
                    schema,
                    read_only,
                    auto_allow,
                );
            }
        }
        ctx.bridge.on_tools_changed();
        Ok(())
    }

    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(super) fn is_sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(super) async fn call_tool(&self, tool: &str, arguments: Value, timeout: Duration) -> Result<Value> {
        let res = self.request("tools/call", json!({ "name": tool, "arguments": arguments }), timeout).await?;
        let text = extract_mcp_content_text(&res);
        if res["isError"].as_bool() == Some(true) {
            let msg = if text.is_empty() { "MCP tool returned `isError: true`.".to_owned() } else { text };
            bail!("{msg}");
        }
        if !text.is_empty() { Ok(json!({ "text": text, "raw": res })) } else { Ok(res) }
    }

    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        if !self.is_alive() {
            bail!("MCP plugin `{}` is not running.", self.plugin_id);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.stdin_tx.send(format!("{payload}\n")).is_err() {
            self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            bail!("Could not write to MCP plugin `{}` stdin.", self.plugin_id);
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(msg))) => bail!("{msg}"),
            Ok(Err(_)) => bail!("MCP plugin `{}` closed connection while answering `{method}`.", self.plugin_id),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                bail!("MCP plugin `{}` timed out after {}ms on `{method}`.", self.plugin_id, timeout.as_millis())
            }
        }
    }

    pub(super) fn terminate(&self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(tree) = &self.tree {
            tree.end();
        }
    }
}

impl Drop for McpBridgeProcess {
    fn drop(&mut self) {
        if self.alive.swap(false, Ordering::SeqCst)
            && let Some(tree) = &self.tree
        {
            tree.end();
        }
    }
}

fn register_bridged_tool(
    scope: &mut EffectScope,
    plugin_id: &str,
    name: &str,
    description: String,
    input_schema: Value,
    read_only: bool,
    auto_allow: bool,
) -> Result<()> {
    let _ = scope.register_dynamic_tool(plugin_id, name, description, input_schema, read_only, auto_allow)?;
    Ok(())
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
