use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use alton_proto::{
    AgentQuota, Canvas, CanvasFocus, CanvasPatch, CanvasScope, Item, MAX_CANVAS_HTML, MAX_CANVAS_STATE,
    MAX_PLUGIN_CARD_ACTIONS, PluginCardAction, PluginCardTone, PluginConfigField, PluginLink, PluginToolSpec,
    SessionId, SessionSummary, valid_canvas_slug,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};

use super::{
    manifest::PermissionsSpec,
    sandbox,
    scope::{EffectScope, PluginStorage},
    secrets::SecretVault,
    triggers::{ScheduleSpec, min_interval_secs, now_unix_ms},
};
use crate::{
    machine::terminals::job::Tree,
    store::plugins::{OutboxEvent, StoredScheduleRow},
};

pub(super) const PROTOCOL_VERSION: &str = "alton-plugin/1";
const INIT_TIMEOUT: Duration = Duration::from_secs(8);
pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) struct CanvasUpsert<'a> {
    pub(crate) scope: &'a CanvasScope,
    pub(crate) producer: &'a str,
    pub(crate) id: &'a str,
    pub(crate) title: &'a str,
    pub(crate) html: &'a str,
    pub(crate) state: &'a Value,
    pub(crate) focus: CanvasFocus,
}

pub(crate) struct CanvasMutation<'a> {
    pub(crate) scope: &'a CanvasScope,
    pub(crate) producer: &'a str,
    pub(crate) id: &'a str,
    pub(crate) title: Option<&'a str>,
    pub(crate) html: Option<&'a str>,
    pub(crate) patches: &'a [CanvasPatch],
    pub(crate) state: Option<Value>,
}

/// Narrow host port exposed to `plugins/` so `plugins` never depends cyclically on `host/` or `store/`.
pub(crate) trait HostBridge: Send + Sync + 'static {
    fn canvas_open(&self, req: CanvasUpsert<'_>) -> Result<Canvas>;

    fn canvas_update(&self, req: CanvasMutation<'_>) -> Result<Canvas>;

    fn canvas_read(&self, scope: &CanvasScope, producer: &str, id: &str, include_html: bool) -> Result<Value>;

    fn canvas_close(&self, scope: &CanvasScope, producer: &str, id: &str) -> Result<bool>;

    fn sessions_list(&self) -> Result<Vec<SessionSummary>>;

    fn session_get(&self, session: &SessionId) -> Result<Option<SessionSummary>>;

    fn on_tools_changed(&self) {}

    fn workspace_roots(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn enqueue_outbox_event(&self, _event: &str, _session: Option<&SessionId>, _payload: &Value) -> Result<u64> {
        Ok(0)
    }

    fn ensure_outbox_cursor(&self, _plugin: &str) -> Result<u64> {
        Ok(0)
    }

    fn pending_outbox_events(&self, _plugin: &str, _limit: usize) -> Result<Vec<OutboxEvent>> {
        Ok(Vec::new())
    }

    fn ack_outbox_event(&self, _plugin: &str, _seq: u64) -> Result<()> {
        Ok(())
    }

    fn delete_outbox_cursor(&self, _plugin: &str) -> Result<()> {
        Ok(())
    }

    fn session_post_card(&self, _session: &SessionId, _card: &Item) -> Result<()> {
        Ok(())
    }

    fn session_link_item(&self, _session: &SessionId, _link: &PluginLink) -> Result<()> {
        Ok(())
    }

    fn remove_plugin_links(&self, _plugin: &str) -> Result<()> {
        Ok(())
    }

    fn session_create(
        &self,
        _plugin: &str,
        _prompt: &str,
        _folders: &[String],
        _agent: Option<&str>,
    ) -> Result<SessionId> {
        bail!("Session creation is unavailable on this bridge.")
    }

    fn session_send(&self, _plugin: &str, _session: &SessionId, _prompt: &str) -> Result<SessionId> {
        bail!("Session wake is unavailable on this bridge.")
    }

    fn schedule_upsert(
        &self,
        _plugin: &str,
        _schedule_id: &str,
        _spec_json: &str,
        _declarative: bool,
        _next_run_ms: u64,
    ) -> Result<()> {
        Ok(())
    }

    fn schedule_sync_declarative(&self, _plugin: &str, _entries: &[(String, String, u64)]) -> Result<()> {
        Ok(())
    }

    fn schedule_update_run(
        &self,
        _plugin: &str,
        _schedule_id: &str,
        _last_run_ms: u64,
        _next_run_ms: u64,
        _status: &str,
    ) -> Result<()> {
        Ok(())
    }

    fn schedule_delete(&self, _plugin: &str, _schedule_id: &str) -> Result<bool> {
        Ok(false)
    }

    fn schedule_delete_all(&self, _plugin: &str) -> Result<()> {
        Ok(())
    }

    fn schedules_list(&self, _plugin: &str) -> Result<Vec<StoredScheduleRow>> {
        Ok(Vec::new())
    }

    fn schedules_due(&self, _now_ms: u64) -> Result<Vec<StoredScheduleRow>> {
        Ok(Vec::new())
    }

    fn on_settings_changed(&self) {}

    fn report_quota(&self, _plugin: &str, _agent_id: &str, _quota: AgentQuota) -> Result<()> {
        Ok(())
    }
}

pub(super) struct HostContext {
    pub(super) plugin_id: String,
    pub(super) inject: HashSet<String>,
    pub(super) allowed_secrets: HashSet<String>,
    pub(super) config_schema: Vec<PluginConfigField>,
    pub(super) scope: Arc<Mutex<EffectScope>>,
    pub(super) storage: Arc<PluginStorage>,
    pub(super) secrets: Arc<SecretVault>,
    pub(super) bridge: Arc<dyn HostBridge>,
    pub(super) trigger_nudge: Arc<dyn Fn() + Send + Sync>,
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>;

/// Supervises one running `alton-plugin/1` subprocess and its bidirectional JSON-RPC 2.0 stream.
pub(super) struct PluginProcess {
    plugin_id: String,
    tree: Option<Tree>,
    sandboxed: bool,
    alive: Arc<AtomicBool>,
    next_id: AtomicU64,
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: Arc<PendingMap>,
}

impl PluginProcess {
    pub(super) async fn spawn(
        alton_home: &Path,
        plugin_dir: &Path,
        command: &[String],
        env: &BTreeMap<String, String>,
        permissions: &PermissionsSpec,
        ctx: Arc<HostContext>,
    ) -> Result<Arc<Self>> {
        let (program, args) = command.split_first().context("empty plugin command")?;
        let roots = ctx.bridge.workspace_roots();
        let wrapped = sandbox::wrap_command(program, args, permissions, alton_home, ctx.storage.dir(), &roots);

        let mut cmd = Command::new(&wrapped.program);
        cmd.args(&wrapped.args)
            .current_dir(plugin_dir)
            .envs(env)
            .env("ALTON_PLUGIN_ID", &ctx.plugin_id)
            .env("ALTON_PLUGIN_DATA_DIR", ctx.storage.dir())
            .env("ALTON_PLUGIN_PROTOCOL", PROTOCOL_VERSION)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        cmd.process_group(0);

        let mut child =
            cmd.spawn().with_context(|| format!("could not spawn plugin `{}` (`{program}`)", ctx.plugin_id))?;
        let tree = Tree::of(child.id());
        let stdin = child.stdin.take().context("missing plugin stdin")?;
        let stdout = child.stdout.take().context("missing plugin stdout")?;
        let stderr = child.stderr.take().context("missing plugin stderr")?;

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
                    crate::host_log!("plugin {err_plugin}: {trimmed}");
                    err_scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(trimmed.to_owned());
                }
            }
        });

        let read_alive = alive.clone();
        let read_pending = pending.clone();
        let reply_tx = stdin_tx.clone();
        let read_ctx = ctx.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else { continue };
                if frame.get("method").is_some() {
                    let ctx_clone = read_ctx.clone();
                    let tx_clone = reply_tx.clone();
                    tokio::task::spawn_blocking(move || {
                        if let Some(reply) = handle_host_request(&ctx_clone, &frame) {
                            let _ = tx_clone.send(format!("{reply}\n"));
                        }
                    });
                } else if let Some(id) = frame["id"].as_u64() {
                    let sender = read_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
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
            read_alive.store(false, Ordering::SeqCst);
            let drained: Vec<_> = read_pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err("Plugin process exited before replying.".into()));
            }
        });

        let proc = Arc::new(Self {
            plugin_id: ctx.plugin_id.clone(),
            tree,
            sandboxed: wrapped.sandboxed,
            alive,
            next_id: AtomicU64::new(1),
            stdin_tx,
            pending,
        });

        let init_params = json!({
            "protocol": PROTOCOL_VERSION,
            "pluginId": ctx.plugin_id,
            "dataDir": ctx.storage.dir().to_string_lossy(),
            "sandboxed": wrapped.sandboxed,
            "config": ctx.storage.resolved_config(&ctx.config_schema),
        });
        if let Err(why) = proc.request("plugin.initialize", init_params, INIT_TIMEOUT).await {
            proc.terminate();
            bail!("Plugin `{}` failed handshake: {why}", proc.plugin_id);
        }
        Ok(proc)
    }

    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(super) fn is_sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(super) async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        if !self.is_alive() {
            bail!("Plugin `{}` is not running.", self.plugin_id);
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
            bail!("Could not write to plugin `{}` stdin.", self.plugin_id);
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(msg))) => bail!("{msg}"),
            Ok(Err(_)) => bail!("Plugin `{}` closed connection while answering `{method}`.", self.plugin_id),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                bail!("Plugin `{}` timed out after {}ms on `{method}`.", self.plugin_id, timeout.as_millis())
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

impl Drop for PluginProcess {
    fn drop(&mut self) {
        if self.alive.swap(false, Ordering::SeqCst)
            && let Some(tree) = &self.tree
        {
            tree.end();
        }
    }
}

fn required_capability(method: &str) -> Option<&'static str> {
    match method {
        "config.get" => Some(""),
        "canvas.open" | "canvas.update" | "canvas.read" | "canvas.close" => Some("canvas"),
        "tools.register" => Some("tools"),
        "sessions.list" | "sessions.get" => Some("sessions.read"),
        "sessions.post_card" | "sessions.link_item" | "sessions.create" | "sessions.send" => Some("sessions.wake"),
        "triggers.schedule" | "triggers.cancel" | "triggers.list" => Some("triggers"),
        "providers.report_quota" => Some("providers"),
        "storage.get" | "storage.set" | "storage.delete" | "storage.list" => Some("storage"),
        "secrets.get" => Some("secrets"),
        _ => None,
    }
}

fn handle_host_request(ctx: &HostContext, frame: &Value) -> Option<Value> {
    let id = frame.get("id").cloned()?;
    let method = frame["method"].as_str().unwrap_or_default();
    let params = frame.get("params").unwrap_or(&Value::Null);

    let Some(cap) = required_capability(method) else {
        return Some(rpc_err(id, -32601, format!("Unknown Alton host method `{method}`.")));
    };
    if !cap.is_empty() && !ctx.inject.contains(cap) {
        return Some(rpc_err(
            id,
            -32001,
            format!("Capability `{cap}` is not declared in `inject` for plugin `{}`.", ctx.plugin_id),
        ));
    }

    match dispatch_host_method(ctx, method, params) {
        Ok(result) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
        Err(why) => Some(rpc_err(id, -32000, format!("{why:#}"))),
    }
}

fn rpc_err(id: Value, code: i32, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
}

fn parse_scope(params: &Value) -> CanvasScope {
    match params["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        Some(session) => CanvasScope::session(SessionId(session.to_owned())),
        None => CanvasScope::Host,
    }
}

fn dispatch_host_method(ctx: &HostContext, method: &str, params: &Value) -> Result<Value> {
    match method {
        "canvas.open" => {
            let id = params["id"].as_str().unwrap_or_default().trim();
            if !valid_canvas_slug(id) {
                bail!("Invalid canvas `id` `{id}`.");
            }
            let html = params["html"].as_str().context("`canvas.open` requires `html` string")?;
            if html.len() > MAX_CANVAS_HTML {
                bail!("Canvas HTML exceeds {} KB.", MAX_CANVAS_HTML / 1024);
            }
            let state = params.get("state").cloned().unwrap_or_else(|| json!({}));
            if serde_json::to_string(&state)?.len() > MAX_CANVAS_STATE {
                bail!("Canvas state exceeds {} KB.", MAX_CANVAS_STATE / 1024);
            }
            let title = params["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
            let focus = match params["focus"].as_str() {
                Some("auto") => CanvasFocus::Auto,
                _ => CanvasFocus::Passive,
            };
            let scope = parse_scope(params);
            let canvas = ctx.bridge.canvas_open(CanvasUpsert {
                scope: &scope,
                producer: &ctx.plugin_id,
                id,
                title,
                html,
                state: &state,
                focus,
            })?;
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).track_canvas(scope, canvas.id.clone());
            Ok(json!({ "id": canvas.id, "rev": canvas.rev, "title": canvas.title }))
        }
        "canvas.update" => {
            let id = params["id"].as_str().unwrap_or_default().trim();
            if !valid_canvas_slug(id) {
                bail!("Invalid canvas `id` `{id}`.");
            }
            let patches: Vec<CanvasPatch> = match params.get("patches") {
                Some(v) if !v.is_null() => serde_json::from_value(v.clone()).context("invalid `patches`")?,
                _ => Vec::new(),
            };
            let scope = parse_scope(params);
            let canvas = ctx.bridge.canvas_update(CanvasMutation {
                scope: &scope,
                producer: &ctx.plugin_id,
                id,
                title: params["title"].as_str(),
                html: params["html"].as_str(),
                patches: &patches,
                state: params.get("state").cloned(),
            })?;
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).track_canvas(scope, canvas.id.clone());
            Ok(json!({ "id": canvas.id, "rev": canvas.rev }))
        }
        "canvas.read" => {
            let id = params["id"].as_str().unwrap_or_default().trim();
            let scope = parse_scope(params);
            let include_html = params["include_html"].as_bool().unwrap_or(false);
            ctx.bridge.canvas_read(&scope, &ctx.plugin_id, id, include_html)
        }
        "canvas.close" => {
            let id = params["id"].as_str().unwrap_or_default().trim();
            let scope = parse_scope(params);
            let removed = ctx.bridge.canvas_close(&scope, &ctx.plugin_id, id)?;
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).untrack_canvas(&scope, id);
            Ok(json!({ "removed": removed }))
        }
        "tools.register" => {
            let name = params["name"].as_str().context("`tools.register` requires `name`")?;
            let description = params["description"].as_str().unwrap_or_default().to_owned();
            let input_schema =
                params.get("input_schema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            let read_only = params["read_only"].as_bool().unwrap_or(false);
            let auto_allow = params["auto_allow"].as_bool().unwrap_or(false);
            let spec: PluginToolSpec = ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).register_dynamic_tool(
                &ctx.plugin_id,
                name,
                description,
                input_schema,
                read_only,
                auto_allow,
            )?;
            ctx.bridge.on_tools_changed();
            Ok(json!({ "mcp_name": spec.mcp_name }))
        }
        "sessions.list" => Ok(json!({ "sessions": ctx.bridge.sessions_list()? })),
        "sessions.get" => {
            let id = params["session"].as_str().context("`sessions.get` requires `session`")?;
            Ok(json!({ "session": ctx.bridge.session_get(&SessionId(id.to_owned()))? }))
        }
        "storage.get" => {
            let key = params["key"].as_str().context("`storage.get` requires `key`")?;
            Ok(json!({ "value": ctx.storage.get(key) }))
        }
        "storage.set" => {
            let key = params["key"].as_str().context("`storage.set` requires `key`")?;
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            ctx.storage.set(key, value)?;
            Ok(json!({ "ok": true }))
        }
        "storage.delete" => {
            let key = params["key"].as_str().context("`storage.delete` requires `key`")?;
            Ok(json!({ "deleted": ctx.storage.delete(key)? }))
        }
        "storage.list" => Ok(json!({ "entries": ctx.storage.list() })),
        "config.get" => Ok(json!({ "config": ctx.storage.resolved_config(&ctx.config_schema) })),
        "secrets.get" => {
            let key = params["key"].as_str().context("`secrets.get` requires `key`")?.trim();
            if !ctx.allowed_secrets.contains(key) {
                bail!("Secret `{key}` is not listed in `permissions.secrets` for plugin `{}`.", ctx.plugin_id);
            }
            Ok(json!({ "value": ctx.secrets.get(&ctx.plugin_id, key)? }))
        }
        "sessions.post_card" => {
            let session_raw = params["session"].as_str().context("`sessions.post_card` requires `session`")?.trim();
            let card_id = params["card_id"].as_str().context("`sessions.post_card` requires `card_id`")?.trim();
            let title = params["title"].as_str().context("`sessions.post_card` requires `title`")?.trim();
            if session_raw.is_empty() || card_id.is_empty() || card_id.len() > 64 || title.is_empty() {
                bail!("`sessions.post_card` requires non-empty `session`, `card_id` (<=64), and `title`.");
            }
            let subtitle: String = params["subtitle"].as_str().unwrap_or_default().trim().chars().take(240).collect();
            let body: String = params["body"].as_str().unwrap_or_default().chars().take(16 * 1024).collect();
            let tone: PluginCardTone =
                params.get("tone").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let mut actions: Vec<PluginCardAction> =
                params.get("actions").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            actions.truncate(MAX_PLUGIN_CARD_ACTIONS);
            actions.retain(|a| !a.id.trim().is_empty() && !a.label.trim().is_empty());
            let card = Item::PluginCard {
                plugin: ctx.plugin_id.clone(),
                card_id: card_id.to_owned(),
                title: title.chars().take(200).collect(),
                subtitle,
                body,
                tone,
                actions,
            };
            ctx.bridge.session_post_card(&SessionId(session_raw.to_owned()), &card)?;
            Ok(json!({ "ok": true, "card_id": card_id }))
        }
        "sessions.link_item" => {
            let session_raw = params["session"].as_str().context("`sessions.link_item` requires `session`")?.trim();
            let item_id = params["id"].as_str().context("`sessions.link_item` requires `id`")?.trim();
            let title = params["title"].as_str().context("`sessions.link_item` requires `title`")?.trim();
            if session_raw.is_empty() || item_id.is_empty() || item_id.len() > 64 || title.is_empty() {
                bail!("`sessions.link_item` requires non-empty `session`, `id` (<=64), and `title`.");
            }
            let url = sanitize_tray_url(params["url"].as_str().unwrap_or_default())?;
            let canvas = params["canvas"].as_str().unwrap_or_default().trim().to_owned();
            if !canvas.is_empty() && !valid_canvas_slug(&canvas) {
                bail!("Invalid `canvas` slug `{canvas}`.");
            }
            let kind_label: String =
                params["kind_label"].as_str().unwrap_or_default().trim().chars().take(40).collect();
            let link = PluginLink {
                plugin: ctx.plugin_id.clone(),
                id: item_id.to_owned(),
                kind_label,
                title: title.chars().take(200).collect(),
                url,
                canvas,
            };
            ctx.bridge.session_link_item(&SessionId(session_raw.to_owned()), &link)?;
            Ok(json!({ "ok": true }))
        }
        "sessions.create" => {
            let prompt = params["prompt"]
                .as_str()
                .or_else(|| params["text"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("`sessions.create` requires non-empty `prompt`")?;
            let folders: Vec<String> =
                params.get("folders").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let agent = params["agent"].as_str().map(str::trim).filter(|s| !s.is_empty());
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).try_consume_wake_budget(&ctx.plugin_id)?;
            let created = ctx.bridge.session_create(&ctx.plugin_id, prompt, &folders, agent)?;
            Ok(json!({ "session": created.0 }))
        }
        "sessions.send" => {
            let session_raw = params["session"].as_str().context("`sessions.send` requires `session`")?.trim();
            let prompt = params["prompt"]
                .as_str()
                .or_else(|| params["text"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("`sessions.send` requires non-empty `prompt`")?;
            if session_raw.is_empty() {
                bail!("`sessions.send` requires non-empty `session`.");
            }
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).try_consume_wake_budget(&ctx.plugin_id)?;
            let sent = ctx.bridge.session_send(&ctx.plugin_id, &SessionId(session_raw.to_owned()), prompt)?;
            Ok(json!({ "session": sent.0 }))
        }
        "triggers.schedule" => {
            let spec: ScheduleSpec = serde_json::from_value(params.clone()).context("invalid schedule spec")?;
            spec.validate(min_interval_secs())?;
            let now = now_unix_ms();
            let next_ms = spec.compute_next_ms(now).context("could not compute next schedule run")?;
            let spec_json = serde_json::to_string(&spec)?;
            ctx.bridge.schedule_upsert(&ctx.plugin_id, &spec.id, &spec_json, false, next_ms)?;
            (ctx.trigger_nudge)();
            ctx.bridge.on_settings_changed();
            Ok(json!({ "id": spec.id, "next_run_ms": next_ms, "cadence": spec.cadence_label() }))
        }
        "triggers.cancel" => {
            let id = params["id"].as_str().context("`triggers.cancel` requires `id`")?.trim();
            let removed = ctx.bridge.schedule_delete(&ctx.plugin_id, id)?;
            ctx.bridge.on_settings_changed();
            Ok(json!({ "removed": removed }))
        }
        "triggers.list" => {
            let rows = ctx.bridge.schedules_list(&ctx.plugin_id)?;
            let items: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    json!({
                        "id": r.schedule_id,
                        "declarative": r.declarative,
                        "next_run_ms": r.next_run_ms,
                        "last_run_ms": r.last_run_ms,
                        "last_status": r.last_status,
                    })
                })
                .collect();
            Ok(json!({ "schedules": items }))
        }
        "providers.report_quota" => {
            let agent_id = params["agent"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("`providers.report_quota` requires `agent`")?;
            let mut quota: AgentQuota =
                serde_json::from_value(params.get("quota").cloned().unwrap_or_else(|| params.clone()))
                    .context("invalid `AgentQuota` payload")?;
            if quota.checked_ms == 0 {
                quota.checked_ms = now_unix_ms();
            }
            ctx.bridge.report_quota(&ctx.plugin_id, agent_id, quota)?;
            ctx.bridge.on_settings_changed();
            Ok(json!({ "ok": true }))
        }
        _ => bail!("Unhandled host method `{method}`."),
    }
}

pub(super) fn sanitize_tray_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let allowed = trimmed.starts_with("https://")
        || trimmed.starts_with("http://127.0.0.1:")
        || trimmed.starts_with("http://127.0.0.1/")
        || trimmed.starts_with("http://localhost:")
        || trimmed.starts_with("http://localhost/");
    if !allowed {
        bail!("Plugin tray link `url` must use `https://` (or loopback `http://127.0.0.1` / `http://localhost`).");
    }
    Ok(trimmed.to_owned())
}
