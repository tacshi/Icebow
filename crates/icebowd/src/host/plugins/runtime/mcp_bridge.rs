//! Standard stdio MCP client bridge (`"tier": "mcp"`), mounting unmodified MCP servers into
//! Icebow's `EffectScope`, OS sandbox, Keychain `secret_env`, and 5-strike circuit breaker.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use icebow_proto::{
    Bytes, CanvasCsp, PluginAuthSpec, PluginToolApproval, PluginToolSpec, encode_plugin_tool_name, sanitize_canvas_csp,
    valid_plugin_tool_name,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};

use super::super::{
    connectors::{HostConnectors, auth_header_for},
    manifest::PermissionsSpec,
    sandbox::{self, SandboxPaths, SpawnConfig, network::PluginProxy},
    subprocess::{
        HostContext, MAX_STDERR_LINE_BYTES, MAX_STDOUT_LINE_BYTES, PgidRegistry, RpcCallError, read_bounded_line,
        register_pgid, scrub_secret_values, start_process_proxy, unregister_pgid,
    },
};
use crate::{http, machine::terminals::job::Tree};

const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
const MCP_APPS_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";
const MCP_APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
const MCP_INIT_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub(in crate::host::plugins) struct McpToolUi {
    pub(in crate::host::plugins) resource_uri: String,
    pub(in crate::host::plugins) wire_name: String,
    pub(in crate::host::plugins) title: String,
}

#[derive(Debug, Clone)]
pub(in crate::host::plugins) struct McpAppResource {
    pub(in crate::host::plugins) html: String,
    pub(in crate::host::plugins) csp: Option<CanvasCsp>,
    pub(in crate::host::plugins) prefers_border: bool,
}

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
pub(in crate::host::plugins) struct McpBridgeProcess {
    plugin_id: String,
    child_pid: Option<u32>,
    pgids: PgidRegistry,
    tree: Arc<Option<Tree>>,
    proxy: Arc<Option<PluginProxy>>,
    sandboxed: bool,
    alive: Arc<AtomicBool>,
    exited: tokio::sync::watch::Receiver<bool>,
    next_id: AtomicU64,
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
    /// Maps normalized Icebow tool slug (`getissue`) back to the exact wire MCP tool name (`getIssue`).
    orig_tool_names: Mutex<HashMap<String, String>>,
    /// Maps wire name or normalized slug -> exact wire MCP tool name for tools callable by MCP App UIs.
    app_tool_names: Mutex<HashMap<String, String>>,
    /// Maps normalized tool slug -> declared MCP App UI metadata (`_meta.ui.resourceUri`).
    tool_ui: Mutex<HashMap<String, McpToolUi>>,
    /// Server display name reported in `initialize.serverInfo.name`.
    server_name: Mutex<Option<String>>,
}

impl McpBridgeProcess {
    pub(in crate::host::plugins) async fn spawn(
        icebow_home: &Path,
        plugin_dir: &Path,
        command: &[String],
        env: &BTreeMap<String, String>,
        permissions: &PermissionsSpec,
        ctx: Arc<HostContext>,
    ) -> std::result::Result<Arc<Self>, RpcCallError> {
        let Some((program, args)) = command.split_first() else {
            return Err(RpcCallError::Transport("empty MCP server command".into()));
        };
        let proxy = Arc::new(start_process_proxy(&ctx.plugin_id, permissions, &ctx).await?);
        let roots = ctx.bridge.workspace_roots();
        let sbx_paths = SandboxPaths { icebow_home, plugin_dir, data_dir: ctx.storage.dir(), workspace_roots: &roots };
        let spawned = sandbox::spawn_child(&SpawnConfig {
            plugin_id: &ctx.plugin_id,
            program,
            args,
            current_dir: plugin_dir,
            env,
            extra_env: &[],
            permissions: permissions.sandbox_policy(),
            paths: &sbx_paths,
            proxy: proxy.as_ref().as_ref().map(PluginProxy::endpoint),
        })
        .map_err(|e| {
            if let Some(p) = proxy.as_ref() {
                p.shutdown();
            }
            RpcCallError::Transport(format!("could not spawn MCP plugin `{}` (`{program}`): {e:#}", ctx.plugin_id))
        })?;

        let child_pid = spawned.pid;
        let sandboxed = spawned.sandboxed;
        register_pgid(&ctx.pgids, child_pid);
        let tree = Arc::new(spawned.tree);
        let stdin = spawned.stdin;
        let stdout = spawned.stdout;
        let stderr = spawned.stderr;
        let mut child_handle = spawned.handle;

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
            proxy: proxy.clone(),
            sandboxed,
            alive: alive.clone(),
            exited,
            next_id: AtomicU64::new(1),
            stdin_tx: stdin_tx.clone(),
            pending: pending.clone(),
            orig_tool_names: Mutex::new(HashMap::new()),
            app_tool_names: Mutex::new(HashMap::new()),
            tool_ui: Mutex::new(HashMap::new()),
            server_name: Mutex::new(None),
        });

        let read_proc = Arc::downgrade(&proc);
        let read_ctx = ctx.clone();
        let read_pgids = ctx.pgids.clone();
        let read_proxy = proxy.clone();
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
            let how = child_handle.exit_note().await;
            if let Some(t) = tree.as_ref() {
                t.end();
            }
            if let Some(p) = read_proxy.as_ref() {
                p.shutdown();
            }
            child_handle.kill_and_wait().await;
            unregister_pgid(&read_pgids, child_pid);
            let _ = exit_tx.send(true);
            let drained: Vec<_> = pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err(RpcCallError::Transport(format!("MCP server exited before replying{how}."))));
            }
        });

        let init_params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {
                "extensions": {
                    MCP_APPS_EXTENSION_ID: {
                        "mimeTypes": [MCP_APP_MIME_TYPE]
                    }
                }
            },
            "clientInfo": { "name": "icebowd", "version": env!("CARGO_PKG_VERSION") },
        });
        let init_res = match proc.request("initialize", init_params, MCP_INIT_TIMEOUT).await {
            Ok(res) => res,
            Err(why) => {
                proc.terminate();
                return Err(RpcCallError::Transport(format!(
                    "MCP plugin `{}` failed initialize: {why}",
                    proc.plugin_id
                )));
            }
        };
        if let Some(name) = init_res["serverInfo"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            *proc.server_name.lock().unwrap_or_else(|p| p.into_inner()) = Some(name.to_owned());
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

    pub(in crate::host::plugins) async fn refresh_tools(
        &self,
        ctx: &HostContext,
    ) -> std::result::Result<(), RpcCallError> {
        let listed = self.request("tools/list", json!({}), MCP_INIT_TIMEOUT).await?;
        let Some(arr) = listed["tools"].as_array() else {
            return Ok(());
        };
        let mut fresh_specs = Vec::new();
        let mut name_map = HashMap::new();
        let mut app_map = HashMap::new();
        let mut ui_map = HashMap::new();
        for item in arr {
            let Some(raw_name) = item["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
            let normalized = normalize_mcp_tool_slug(raw_name);
            let (visible_to_model, visible_to_app) = parse_tool_visibility(item);
            if visible_to_app {
                app_map.insert(raw_name.to_owned(), raw_name.to_owned());
                if !normalized.is_empty() {
                    app_map.insert(normalized.clone(), raw_name.to_owned());
                }
            }
            if !valid_plugin_tool_name(&normalized) {
                continue;
            }
            if let Some(resource_uri) = extract_meta_resource_uri(item) {
                let title = item["title"]
                    .as_str()
                    .or_else(|| item["annotations"]["title"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(raw_name)
                    .to_owned();
                ui_map.insert(normalized.clone(), McpToolUi { resource_uri, wire_name: raw_name.to_owned(), title });
            }
            name_map.insert(normalized.clone(), raw_name.to_owned());
            if !visible_to_model {
                continue;
            }
            let Some(mcp_name) = encode_plugin_tool_name(&ctx.plugin_id, &normalized) else {
                continue;
            };
            let description = item["description"].as_str().unwrap_or_default().to_owned();
            let input_schema =
                item.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            // Policy flags come strictly from `icebow-plugin.json`, never from server-provided `readOnlyHint`.
            let policy = ctx.declared_tool_policies.get(&normalized).copied().unwrap_or_default();
            name_map.insert(normalized.clone(), raw_name.to_owned());
            fresh_specs.push(PluginToolSpec {
                plugin: ctx.plugin_id.clone(),
                name: normalized,
                mcp_name,
                description,
                input_schema,
                read_only: policy.read_only,
                auto_allow: policy.auto_allow && policy.approval != PluginToolApproval::Always,
                approval: policy.approval,
                untrusted_output: policy.untrusted_output,
            });
        }
        *self.orig_tool_names.lock().unwrap_or_else(|p| p.into_inner()) = name_map;
        *self.app_tool_names.lock().unwrap_or_else(|p| p.into_inner()) = app_map;
        *self.tool_ui.lock().unwrap_or_else(|p| p.into_inner()) = ui_map;
        ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).replace_dynamic_tools(fresh_specs);
        ctx.bridge.on_tools_changed();
        Ok(())
    }

    pub(in crate::host::plugins) fn server_name(&self) -> Option<String> {
        self.server_name.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(in crate::host::plugins) fn tool_ui(&self, slug: &str) -> Option<McpToolUi> {
        self.tool_ui.lock().unwrap_or_else(|p| p.into_inner()).get(slug).cloned()
    }

    pub(in crate::host::plugins) fn wire_tool_name(&self, slug: &str) -> String {
        self.orig_tool_names
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(slug)
            .cloned()
            .unwrap_or_else(|| slug.to_owned())
    }

    pub(in crate::host::plugins) fn resolve_app_tool(&self, name: &str) -> Option<String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let guard = self.app_tool_names.lock().unwrap_or_else(|p| p.into_inner());
        guard.get(trimmed).cloned().or_else(|| guard.get(&normalize_mcp_tool_slug(trimmed)).cloned())
    }

    pub(in crate::host::plugins) async fn call_tool_raw(
        &self,
        wire_name: &str,
        arguments: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        self.request("tools/call", json!({ "name": wire_name, "arguments": arguments }), timeout).await
    }

    pub(in crate::host::plugins) async fn read_resource_raw(
        &self,
        uri: &str,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        self.request("resources/read", json!({ "uri": uri }), timeout).await
    }

    pub(in crate::host::plugins) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(in crate::host::plugins) fn is_sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(in crate::host::plugins) async fn call_tool(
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

    pub(in crate::host::plugins) fn terminate(&self) {
        self.alive.store(false, Ordering::SeqCst);
        unregister_pgid(&self.pgids, self.child_pid);
        if let Some(tree) = self.tree.as_ref() {
            tree.end();
        }
        if let Some(proxy) = self.proxy.as_ref() {
            proxy.shutdown();
        }
    }

    /// Terminates the MCP process tree and waits until the child has exited and released OS handles
    /// (such as its working-directory lock on Windows).
    pub(in crate::host::plugins) async fn terminate_and_wait(&self, timeout: Duration) {
        self.terminate();
        let mut exited = self.exited.clone();
        let _ = tokio::time::timeout(timeout, exited.wait_for(|done| *done)).await;
    }
}

impl Drop for McpBridgeProcess {
    fn drop(&mut self) {
        unregister_pgid(&self.pgids, self.child_pid);
        if let Some(proxy) = self.proxy.as_ref() {
            proxy.shutdown();
        }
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

fn parse_tool_visibility(item: &Value) -> (bool, bool) {
    let Some(arr) = item["_meta"]["ui"]["visibility"].as_array() else {
        return (true, true);
    };
    let model = arr.iter().any(|v| v.as_str() == Some("model"));
    let app = arr.iter().any(|v| v.as_str() == Some("app"));
    (model, app)
}

pub(in crate::host::plugins) fn extract_meta_resource_uri(value: &Value) -> Option<String> {
    value["_meta"]["ui"]["resourceUri"]
        .as_str()
        .or_else(|| value["_meta"]["ui/resourceUri"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .map(str::to_owned)
}

fn is_mcp_app_mime(mime: Option<&str>, uri: &str) -> bool {
    let Some(raw) = mime.map(str::trim).filter(|s| !s.is_empty()) else {
        return uri.starts_with("ui://");
    };
    let lower = raw.to_ascii_lowercase();
    if lower == MCP_APP_MIME_TYPE {
        return true;
    }
    let media_type = lower.split(';').next().map(str::trim).unwrap_or("");
    if media_type != "text/html" {
        return false;
    }
    lower.contains("profile=mcp-app") || uri.starts_with("ui://")
}

fn parse_csp_meta(meta_ui: &Value) -> Option<CanvasCsp> {
    let csp = meta_ui.get("csp")?.as_object()?;
    let read_list = |key: &str| -> Vec<String> {
        csp.get(key)
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let raw = CanvasCsp {
        connect_domains: read_list("connectDomains"),
        resource_domains: read_list("resourceDomains"),
        frame_domains: read_list("frameDomains"),
        base_uri_domains: read_list("baseUriDomains"),
    };
    sanitize_canvas_csp(&raw)
}

pub(in crate::host::plugins) fn parse_mcp_app_resource(uri: &str, value: &Value) -> Option<McpAppResource> {
    let entry = value["contents"]
        .as_array()
        .and_then(|arr| {
            arr.iter().find(|item| is_mcp_app_mime(item["mimeType"].as_str(), item["uri"].as_str().unwrap_or(uri)))
        })
        .or_else(|| if value["text"].is_string() || value["blob"].is_string() { Some(value) } else { None })?;
    let entry_uri = entry["uri"].as_str().unwrap_or(uri);
    if !is_mcp_app_mime(entry["mimeType"].as_str(), entry_uri) {
        return None;
    }
    let html = if let Some(text) = entry["text"].as_str() {
        text.to_owned()
    } else {
        let blob = entry["blob"].as_str()?;
        let decoded = Bytes::from_base64(blob.trim())?;
        String::from_utf8(decoded.0).ok()?
    };
    if html.trim().is_empty() {
        return None;
    }
    let meta_ui = entry
        .get("_meta")
        .and_then(|m| m.get("ui"))
        .or_else(|| value.get("_meta").and_then(|m| m.get("ui")))
        .unwrap_or(&Value::Null);
    let csp = parse_csp_meta(meta_ui);
    let prefers_border = meta_ui["prefersBorder"].as_bool().unwrap_or(true);
    Some(McpAppResource { html, csp, prefers_border })
}

pub(in crate::host::plugins) fn extract_embedded_ui_resource(call_result: &Value) -> Option<(String, McpAppResource)> {
    let arr = call_result["content"].as_array()?;
    for item in arr {
        if item["type"].as_str() != Some("resource") {
            continue;
        }
        let res = &item["resource"];
        let uri = res["uri"].as_str().map(str::trim).unwrap_or_default();
        if !uri.starts_with("ui://") && !is_mcp_app_mime(res["mimeType"].as_str(), uri) {
            continue;
        }
        if let Some(parsed) = parse_mcp_app_resource(uri, res) {
            return Some((uri.to_owned(), parsed));
        }
    }
    None
}

fn is_safe_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return false;
    }
    if trimmed.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    rest.is_some_and(|r| !r.is_empty() && !r.starts_with('/'))
}

pub(in crate::host::plugins) fn extract_view_url(call_result: &Value) -> Option<String> {
    let check_obj = |obj: &Value| -> Option<String> {
        for key in ["view_url", "viewUrl", "open_url", "openUrl"] {
            if let Some(u) = obj[key].as_str().map(str::trim)
                && is_safe_http_url(u)
            {
                return Some(u.to_owned());
            }
        }
        None
    };
    if let Some(u) = check_obj(&call_result["structuredContent"]) {
        return Some(u);
    }
    if let Some(u) = check_obj(&call_result["_meta"]) {
        return Some(u);
    }
    if let Some(arr) = call_result["content"].as_array() {
        for item in arr {
            if let Some(text) = item["text"].as_str()
                && text.trim_start().starts_with('{')
                && let Ok(parsed) = serde_json::from_str::<Value>(text)
                && let Some(u) = check_obj(&parsed)
            {
                return Some(u);
            }
        }
    }
    None
}

pub(in crate::host::plugins) fn extract_mcp_app_title(
    call_result: &Value,
    arguments: &Value,
    fallback: &str,
) -> String {
    let direct = call_result["structuredContent"]["title"]
        .as_str()
        .or_else(|| call_result["_meta"]["ui"]["title"].as_str())
        .or_else(|| arguments["title"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let from_text_json = || {
        call_result["content"].as_array().and_then(|arr| {
            arr.iter().find_map(|item| {
                let text = item["text"].as_str()?;
                if !text.trim_start().starts_with('{') {
                    return None;
                }
                let parsed = serde_json::from_str::<Value>(text).ok()?;
                parsed["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
            })
        })
    };
    let chosen = direct.or_else(from_text_json).unwrap_or_else(|| fallback.trim().to_owned());
    let chosen = if chosen.is_empty() { "App".to_owned() } else { chosen };
    chosen.chars().take(120).collect()
}

/// Remote MCP client speaking Streamable HTTP JSON-RPC 2.0 (`transport: "streamable_http"`).
///
/// Injects and automatically refreshes OAuth Bearer tokens or personal API keys from `HostConnectors`
/// when `runtime.auth` is declared, opens another session when the server has ended the one it had,
/// and accepts both `application/json` and `text/event-stream` SSE responses.
pub(in crate::host::plugins) struct StreamableHttpMcpClient {
    plugin_id: String,
    url: String,
    auth: Option<PluginAuthSpec>,
    connectors: Arc<HostConnectors>,
    alive: AtomicBool,
    next_id: AtomicU64,
    session: Mutex<HttpSession>,
    orig_tool_names: Mutex<HashMap<String, String>>,
    app_tool_names: Mutex<HashMap<String, String>>,
    tool_ui: Mutex<HashMap<String, McpToolUi>>,
    server_name: Mutex<Option<String>>,
}

/// What the server settled when it was initialized, told to it again with each request.
#[derive(Debug, Clone, Default, PartialEq)]
struct HttpSession {
    id: Option<String>,
    protocol: Option<String>,
}

/// Why a request over HTTP brought no result.
enum HttpCallError {
    /// The server no longer knows the session, and did nothing.
    SessionEnded(HttpSession),
    Failed(RpcCallError),
}

impl From<RpcCallError> for HttpCallError {
    fn from(why: RpcCallError) -> Self {
        Self::Failed(why)
    }
}

impl StreamableHttpMcpClient {
    pub(in crate::host::plugins) async fn connect(
        url: String,
        auth: Option<PluginAuthSpec>,
        ctx: Arc<HostContext>,
    ) -> std::result::Result<Arc<Self>, RpcCallError> {
        let client = Arc::new(Self {
            plugin_id: ctx.plugin_id.clone(),
            url,
            auth,
            connectors: ctx.connectors.clone(),
            alive: AtomicBool::new(true),
            next_id: AtomicU64::new(1),
            session: Mutex::default(),
            orig_tool_names: Mutex::new(HashMap::new()),
            app_tool_names: Mutex::new(HashMap::new()),
            tool_ui: Mutex::new(HashMap::new()),
            server_name: Mutex::new(None),
        });
        client.initialize().await?;
        client.refresh_tools(&ctx).await?;
        Ok(client)
    }

    pub(in crate::host::plugins) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(in crate::host::plugins) fn terminate(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.set_session(HttpSession::default());
    }

    pub(in crate::host::plugins) async fn refresh_tools(
        &self,
        ctx: &HostContext,
    ) -> std::result::Result<(), RpcCallError> {
        let listed = self.request("tools/list", json!({}), MCP_INIT_TIMEOUT).await?;
        let Some(arr) = listed["tools"].as_array() else {
            return Ok(());
        };
        let mut fresh_specs = Vec::new();
        let mut name_map = HashMap::new();
        let mut app_map = HashMap::new();
        let mut ui_map = HashMap::new();
        for item in arr {
            let Some(raw_name) = item["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
            let normalized = normalize_mcp_tool_slug(raw_name);
            let (visible_to_model, visible_to_app) = parse_tool_visibility(item);
            if visible_to_app {
                app_map.insert(raw_name.to_owned(), raw_name.to_owned());
                if !normalized.is_empty() {
                    app_map.insert(normalized.clone(), raw_name.to_owned());
                }
            }
            if !valid_plugin_tool_name(&normalized) {
                continue;
            }
            if let Some(resource_uri) = extract_meta_resource_uri(item) {
                let title = item["title"]
                    .as_str()
                    .or_else(|| item["annotations"]["title"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(raw_name)
                    .to_owned();
                ui_map.insert(normalized.clone(), McpToolUi { resource_uri, wire_name: raw_name.to_owned(), title });
            }
            name_map.insert(normalized.clone(), raw_name.to_owned());
            if !visible_to_model {
                continue;
            }
            let Some(mcp_name) = encode_plugin_tool_name(&ctx.plugin_id, &normalized) else {
                continue;
            };
            let description = item["description"].as_str().unwrap_or_default().to_owned();
            let input_schema =
                item.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            let policy = ctx.declared_tool_policies.get(&normalized).copied().unwrap_or_default();
            name_map.insert(normalized.clone(), raw_name.to_owned());
            fresh_specs.push(PluginToolSpec {
                plugin: ctx.plugin_id.clone(),
                name: normalized,
                mcp_name,
                description,
                input_schema,
                read_only: policy.read_only,
                auto_allow: policy.auto_allow && policy.approval != PluginToolApproval::Always,
                approval: policy.approval,
                untrusted_output: policy.untrusted_output,
            });
        }
        *self.orig_tool_names.lock().unwrap_or_else(|p| p.into_inner()) = name_map;
        *self.app_tool_names.lock().unwrap_or_else(|p| p.into_inner()) = app_map;
        *self.tool_ui.lock().unwrap_or_else(|p| p.into_inner()) = ui_map;
        ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).replace_dynamic_tools(fresh_specs);
        ctx.bridge.on_tools_changed();
        Ok(())
    }

    pub(in crate::host::plugins) fn server_name(&self) -> Option<String> {
        self.server_name.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(in crate::host::plugins) fn tool_ui(&self, slug: &str) -> Option<McpToolUi> {
        self.tool_ui.lock().unwrap_or_else(|p| p.into_inner()).get(slug).cloned()
    }

    pub(in crate::host::plugins) fn wire_tool_name(&self, slug: &str) -> String {
        self.orig_tool_names
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(slug)
            .cloned()
            .unwrap_or_else(|| slug.to_owned())
    }

    pub(in crate::host::plugins) fn resolve_app_tool(&self, name: &str) -> Option<String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let guard = self.app_tool_names.lock().unwrap_or_else(|p| p.into_inner());
        guard.get(trimmed).cloned().or_else(|| guard.get(&normalize_mcp_tool_slug(trimmed)).cloned())
    }

    pub(in crate::host::plugins) async fn call_tool_raw(
        &self,
        wire_name: &str,
        arguments: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        self.request("tools/call", json!({ "name": wire_name, "arguments": arguments }), timeout).await
    }

    pub(in crate::host::plugins) async fn read_resource_raw(
        &self,
        uri: &str,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        self.request("resources/read", json!({ "uri": uri }), timeout).await
    }

    pub(in crate::host::plugins) async fn call_tool(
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

    async fn auth_header(&self) -> std::result::Result<Option<(&'static str, String)>, RpcCallError> {
        let Some(auth) = &self.auth else {
            return Ok(None);
        };
        let issued = self.connectors.get_access_token(&auth.provider, None, &auth.scopes).await.map_err(|e| {
            RpcCallError::App(format!("Connector credential unavailable for `{}`: {e:#}", self.plugin_id))
        })?;
        Ok(Some(auth_header_for(&auth.provider, issued.credential, &issued.access_token)))
    }

    fn session(&self) -> HttpSession {
        self.session.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_session(&self, session: HttpSession) {
        *self.session.lock().unwrap_or_else(|p| p.into_inner()) = session;
    }

    async fn initialize(&self) -> std::result::Result<(), RpcCallError> {
        let params = json!({
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {
                "extensions": {
                    MCP_APPS_EXTENSION_ID: {
                        "mimeTypes": [MCP_APP_MIME_TYPE]
                    }
                }
            },
            "clientInfo": { "name": "icebowd", "version": env!("CARGO_PKG_VERSION") },
        });
        let (told, id) = match self.ask("initialize", params, MCP_INIT_TIMEOUT, &HttpSession::default()).await {
            Ok(told) => told,
            Err(HttpCallError::Failed(why)) => return Err(why),
            Err(HttpCallError::SessionEnded(_)) => return Err(self.broken("initialize", "found no such session")),
        };
        if let Some(name) = told["serverInfo"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            *self.server_name.lock().unwrap_or_else(|p| p.into_inner()) = Some(name.to_owned());
        }
        let protocol = told["protocolVersion"].as_str().unwrap_or(MCP_PROTOCOL_VERSION).to_owned();
        let session = HttpSession { id, protocol: Some(protocol) };
        self.set_session(session.clone());
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} });
        let _ = self.post(&ready, MCP_INIT_TIMEOUT, &session).await;
        Ok(())
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        if !self.is_alive() {
            return Err(self.broken(method, "is disconnected"));
        }
        let ended = match self.ask(method, params.clone(), timeout, &self.session()).await {
            Ok((result, _)) => return Ok(result),
            Err(HttpCallError::Failed(why)) => return Err(why),
            Err(HttpCallError::SessionEnded(ended)) => ended,
        };
        // Another request may have opened a new one meanwhile.
        if self.session() == ended {
            self.initialize().await?;
        }
        match self.ask(method, params, timeout, &self.session()).await {
            Ok((result, _)) => Ok(result),
            Err(HttpCallError::Failed(why)) => Err(why),
            Err(HttpCallError::SessionEnded(_)) => Err(self.broken(method, "keeps ending its sessions")),
        }
    }

    fn broken(&self, method: &str, why: &str) -> RpcCallError {
        RpcCallError::Transport(format!("Remote MCP plugin `{}` {why} on `{method}`.", self.plugin_id))
    }

    async fn post(
        &self,
        payload: &Value,
        timeout: Duration,
        session: &HttpSession,
    ) -> std::result::Result<reqwest::Response, RpcCallError> {
        let client = http::client(timeout)
            .map_err(|e| RpcCallError::Transport(format!("HTTP client error for `{}`: {e:#}", self.plugin_id)))?;
        let mut req = client.post(&self.url).header("Accept", "application/json, text/event-stream").json(payload);
        if let Some((name, value)) = self.auth_header().await? {
            req = req.header(name, value);
        }
        if let Some(protocol) = &session.protocol {
            req = req.header("MCP-Protocol-Version", protocol);
        }
        if let Some(id) = &session.id {
            req = req.header("Mcp-Session-Id", id);
        }
        let method = payload["method"].as_str().unwrap_or_default();
        req.send().await.map_err(|e| self.broken(method, &format!("could not be reached ({e})")))
    }

    /// Makes one request within `session`; gives its result, and the session the server names.
    async fn ask(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
        session: &HttpSession,
    ) -> std::result::Result<(Value, Option<String>), HttpCallError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let payload = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let resp = self.post(&payload, timeout, session).await?;
        let status = resp.status();
        match status.as_u16() {
            404 if session.id.is_some() => return Err(HttpCallError::SessionEnded(session.clone())),
            401 | 403 => {
                let mend = match &self.auth {
                    Some(auth) => format!("Reconnect `{}` in Settings \u{2192} Connectors.", auth.provider),
                    None => "It wants a sign-in the plugin does not declare.".to_owned(),
                };
                let told = format!("Remote MCP plugin `{}` was refused access (HTTP {status}). {mend}", self.plugin_id);
                return Err(RpcCallError::App(told).into());
            }
            _ if !status.is_success() => {
                return Err(self.broken(method, &format!("returned HTTP {status}")).into());
            }
            _ => {}
        }
        let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::trim);
        let named = header("mcp-session-id").filter(|sid| !sid.is_empty()).map(str::to_owned);
        let streamed = header("content-type").unwrap_or_default().to_ascii_lowercase().contains("text/event-stream");
        let frame = read_http_answer(resp, streamed, id)
            .await
            .map_err(|why| self.broken(method, &format!("sent no usable answer ({why})")))?;
        if let Some(err) = frame.get("error").filter(|v| !v.is_null()) {
            let msg = err["message"].as_str().map(str::to_owned).unwrap_or_else(|| err.to_string());
            return Err(RpcCallError::App(msg).into());
        }
        Ok((frame.get("result").cloned().unwrap_or(Value::Null), named))
    }
}

/// Reads the answer to request `id`, as soon as it is there: a server may keep a stream open after it.
async fn read_http_answer(mut resp: reqwest::Response, streamed: bool, id: u64) -> Result<Value, String> {
    let mut read = 0;
    let mut body = Vec::new();
    let mut events = SseEvents::default();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        read += chunk.len();
        if read > MAX_STDOUT_LINE_BYTES {
            return Err(format!("more than {MAX_STDOUT_LINE_BYTES} bytes"));
        }
        if !streamed {
            body.extend_from_slice(&chunk);
        } else if let Some(answer) = events.push(&chunk).iter().find_map(|event| answer_to(event, id)) {
            return Ok(answer);
        }
    }
    if streamed {
        // The last event may lack the empty line which ends it.
        let last = events.push(b"\n\n");
        return last.iter().find_map(|event| answer_to(event, id)).ok_or_else(|| "the stream ended".to_owned());
    }
    answer_to(&String::from_utf8_lossy(&body), id).ok_or_else(|| "it does not answer the request".to_owned())
}

/// `text` as the response to request `id`. An error may come without an id, when the server could not
/// read the request; a request of the server's own may have the same one.
fn answer_to(text: &str, id: u64) -> Option<Value> {
    let frame: Value = serde_json::from_str(text).ok()?;
    let refused = frame["id"].is_null() && !frame["error"].is_null();
    (frame.get("method").is_none() && (frame["id"].as_u64() == Some(id) || refused)).then_some(frame)
}

/// Splits a `text/event-stream` into the data of its events, however it is cut into chunks.
#[derive(Default)]
struct SseEvents {
    line: Vec<u8>,
    data: Vec<String>,
}

impl SseEvents {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut ended = Vec::new();
        for &byte in chunk {
            if byte != b'\n' {
                self.line.push(byte);
                continue;
            }
            let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).into_owned();
            let line = line.strip_suffix('\r').unwrap_or(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    ended.push(std::mem::take(&mut self.data).join("\n"));
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                self.data.push(data.strip_prefix(' ').unwrap_or(data).to_owned());
            }
        }
        ended
    }
}
