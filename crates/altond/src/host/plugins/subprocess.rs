use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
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
    MAX_PLUGIN_CARD_ACTIONS, MAX_SOURCE_ITEM_ID_LEN, PluginCardAction, PluginCardTone, PluginConfigField, PluginLink,
    PluginToolSpec, SessionId, SessionSummary, valid_canvas_slug,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};

use super::{
    manifest::PermissionsSpec,
    sandbox::{self, SandboxPaths},
    scope::{EffectScope, PluginStorage},
    secrets::SecretVault,
    triggers::{ScheduleSpec, min_interval_secs, now_unix_ms},
};
use crate::{
    machine::terminals::job::Tree,
    store::plugins::{OutboxEvent, StoredScheduleRow},
};

pub(super) const PROTOCOL_VERSION: &str = "alton-plugin/1";
const INIT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const CALL_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const HOOK_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const MAX_STDOUT_LINE_BYTES: usize = 2 * 1024 * 1024;
pub(super) const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;
const HOST_REQ_QUEUE_CAP: usize = 64;

const PASSTHROUGH_OS_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "SYSTEMROOT",
    "COMSPEC",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
];

#[derive(Debug, Clone)]
pub(super) enum RpcCallError {
    /// Plugin process answered cleanly with an application JSON-RPC error or MCP `isError: true`.
    App(String),
    /// Process spawn, handshake, pipe EOF, crash, or timeout error (counts toward breaker).
    Transport(String),
}

impl fmt::Display for RpcCallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(msg) | Self::Transport(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RpcCallError {}

pub(super) type PgidRegistry = Arc<Mutex<HashSet<u32>>>;

pub(super) fn register_pgid(reg: &PgidRegistry, pid: Option<u32>) {
    if let Some(p) = pid {
        reg.lock().unwrap_or_else(|e| e.into_inner()).insert(p);
    }
}

pub(super) fn unregister_pgid(reg: &PgidRegistry, pid: Option<u32>) {
    if let Some(p) = pid {
        reg.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
    }
}

pub(super) fn is_plugin_peer(reg: &PgidRegistry, peer_pid: u32) -> bool {
    let set = reg.lock().unwrap_or_else(|e| e.into_inner());
    if set.is_empty() {
        return false;
    }
    if set.contains(&peer_pid) {
        return true;
    }
    #[cfg(unix)]
    {
        if let Ok(raw) = libc::pid_t::try_from(peer_pid) {
            let pgid = unsafe { libc::getpgid(raw) };
            if pgid > 0
                && let Ok(pgid_u32) = u32::try_from(pgid)
                && set.contains(&pgid_u32)
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn scrub_secret_values(raw: &str, secrets: &SecretVault, plugin_id: &str) -> String {
    let mut out = raw.to_owned();
    for val in secrets.configured_values_for_scrubbing(plugin_id) {
        if out.contains(&val) {
            out = out.replace(&val, "[REDACTED]");
        }
    }
    out
}

struct PendingRpcGuard<'a> {
    pending: &'a PendingMap,
    id: Option<u64>,
}

impl Drop for PendingRpcGuard<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        }
    }
}

/// Clears `altond`'s own environment and passes only minimal OS runtime paths plus declared vars.
pub(super) fn configure_clean_child_env(
    cmd: &mut Command,
    declared_env: &BTreeMap<String, String>,
    workspace_roots: &[PathBuf],
) {
    cmd.env_clear();
    for key in PASSTHROUGH_OS_ENV {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    let roots_str: Vec<String> = workspace_roots.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    if let Ok(roots_json) = serde_json::to_string(&roots_str) {
        cmd.env("ALTON_WORKSPACE_ROOTS", roots_json);
    }
    cmd.envs(declared_env);
}

/// Reads a single `\n`-terminated frame into `buf` up to `max_bytes`, draining oversized frames
/// without unbounded allocation and returning `Ok(Some(false))` when an oversized frame was skipped,
/// `Ok(Some(true))` when a bounded frame is in `buf`, or `Ok(None)` on EOF.
pub(super) async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<Option<bool>> {
    buf.clear();
    let mut overflowed = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if buf.is_empty() && !overflowed {
                return Ok(None);
            }
            return Ok(Some(!overflowed));
        }
        if let Some(nl_pos) = chunk.iter().position(|&b| b == b'\n') {
            let slice = &chunk[..nl_pos];
            if !overflowed {
                if buf.len().saturating_add(slice.len()) <= max_bytes {
                    buf.extend_from_slice(slice);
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

    fn enqueue_outbox_event(
        &self,
        _event: &str,
        _session: Option<&SessionId>,
        _payload: &Value,
        _active_plugins: &[String],
    ) -> Result<u64> {
        Ok(0)
    }

    fn ensure_outbox_cursor(&self, _plugin: &str) -> Result<u64> {
        Ok(0)
    }

    fn reseed_outbox_cursor(&self, _plugin: &str) -> Result<u64> {
        Ok(0)
    }

    fn pending_outbox_events(&self, _plugin: &str, _limit: usize) -> Result<Vec<OutboxEvent>> {
        Ok(Vec::new())
    }

    fn ack_outbox_event(&self, _plugin: &str, _seq: u64) -> Result<()> {
        Ok(())
    }

    fn record_outbox_failure(&self, _plugin: &str, _seq: u64) -> Result<u32> {
        Ok(1)
    }

    fn delete_outbox_cursor(&self, _plugin: &str) -> Result<()> {
        Ok(())
    }

    fn set_session_origin(&self, _session: &SessionId, _plugin: Option<&str>) -> Result<()> {
        Ok(())
    }

    fn session_origin(&self, _session: &SessionId) -> Result<Option<String>> {
        Ok(None)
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
        _expected_scheduled_ms: u64,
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
    /// Approved `(auto_allow, read_only)` flags keyed by normalized tool name from `alton-plugin.json`.
    pub(super) declared_tool_policies: HashMap<String, (bool, bool)>,
    /// Provider IDs explicitly declared in `manifest.providers`.
    pub(super) declared_providers: HashSet<String>,
    pub(super) config_schema: Vec<PluginConfigField>,
    pub(super) scope: Arc<Mutex<EffectScope>>,
    pub(super) storage: Arc<PluginStorage>,
    pub(super) secrets: Arc<SecretVault>,
    pub(super) bridge: Arc<dyn HostBridge>,
    pub(super) trigger_nudge: Arc<dyn Fn() + Send + Sync>,
    pub(super) pgids: PgidRegistry,
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, RpcCallError>>>>;

/// Supervises one running `alton-plugin/1` subprocess and its bidirectional JSON-RPC 2.0 stream.
pub(super) struct PluginProcess {
    plugin_id: String,
    child_pid: Option<u32>,
    pgids: PgidRegistry,
    tree: Arc<Option<Tree>>,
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
    ) -> std::result::Result<Arc<Self>, RpcCallError> {
        let Some((program, args)) = command.split_first() else {
            return Err(RpcCallError::Transport("empty plugin command".into()));
        };
        let roots = ctx.bridge.workspace_roots();
        let sbx_paths = SandboxPaths { alton_home, plugin_dir, data_dir: ctx.storage.dir(), workspace_roots: &roots };
        let wrapped = sandbox::wrap_command(program, args, permissions, &sbx_paths)
            .map_err(|e| RpcCallError::Transport(format!("{e:#}")))?;

        let mut cmd = Command::new(&wrapped.program);
        configure_clean_child_env(&mut cmd, env, &roots);
        cmd.args(&wrapped.args)
            .current_dir(plugin_dir)
            .env("ALTON_PLUGIN_ID", &ctx.plugin_id)
            .env("ALTON_PLUGIN_DATA_DIR", ctx.storage.dir())
            .env("ALTON_PLUGIN_PROTOCOL", PROTOCOL_VERSION)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = cmd.spawn().map_err(|e| {
            RpcCallError::Transport(format!("could not spawn plugin `{}` (`{program}`): {e}", ctx.plugin_id))
        })?;
        let child_pid = child.id();
        register_pgid(&ctx.pgids, child_pid);
        let tree = Arc::new(Tree::of(child_pid));
        let Some(stdin) = child.stdin.take() else {
            unregister_pgid(&ctx.pgids, child_pid);
            return Err(RpcCallError::Transport("missing plugin stdin".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            unregister_pgid(&ctx.pgids, child_pid);
            return Err(RpcCallError::Transport("missing plugin stdout".into()));
        };
        let Some(stderr) = child.stderr.take() else {
            unregister_pgid(&ctx.pgids, child_pid);
            return Err(RpcCallError::Transport("missing plugin stderr".into()));
        };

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
                    crate::host_log!("plugin {err_plugin}: {scrubbed}");
                    err_scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(scrubbed);
                }
            }
        });

        // Single bounded, strictly FIFO worker per plugin for host callbacks (`storage.set`, `canvas.update`, etc.).
        let (host_req_tx, mut host_req_rx) = mpsc::channel::<Value>(HOST_REQ_QUEUE_CAP);
        let worker_ctx = ctx.clone();
        let worker_reply_tx = stdin_tx.clone();
        tokio::spawn(async move {
            while let Some(frame) = host_req_rx.recv().await {
                let c = worker_ctx.clone();
                if let Ok(Some(reply)) = tokio::task::spawn_blocking(move || handle_host_request(&c, &frame)).await {
                    let _ = worker_reply_tx.send(format!("{reply}\n"));
                }
            }
        });

        let read_alive = alive.clone();
        let read_pending = pending.clone();
        let reply_tx = stdin_tx.clone();
        let read_tree = tree.clone();
        let read_pgids = ctx.pgids.clone();
        let read_plugin_id = ctx.plugin_id.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::with_capacity(4096);
            loop {
                match read_bounded_line(&mut reader, &mut buf, MAX_STDOUT_LINE_BYTES).await {
                    Ok(Some(false)) => {
                        crate::host_log!(
                            "plugin {read_plugin_id}: dropped oversized stdout frame (>{MAX_STDOUT_LINE_BYTES} bytes)"
                        );
                        continue;
                    }
                    Ok(Some(true)) => {
                        let Ok(line) = std::str::from_utf8(&buf) else {
                            continue;
                        };
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(frame) = serde_json::from_str::<Value>(trimmed) else { continue };
                        if frame.get("method").is_some() {
                            if let Err(mpsc::error::TrySendError::Full(rejected)) = host_req_tx.try_send(frame)
                                && let Some(id) = rejected.get("id").cloned()
                            {
                                let busy = rpc_err(id, -32005, "Too many concurrent host requests in flight.".into());
                                let _ = reply_tx.send(format!("{busy}\n"));
                            }
                        } else if let Some(id) = frame["id"].as_u64() {
                            let sender = read_pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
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
            read_alive.store(false, Ordering::SeqCst);
            if let Some(t) = read_tree.as_ref() {
                t.end();
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            unregister_pgid(&read_pgids, child_pid);
            let drained: Vec<_> = read_pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err(RpcCallError::Transport("Plugin process exited before replying.".into())));
            }
        });

        let proc = Arc::new(Self {
            plugin_id: ctx.plugin_id.clone(),
            child_pid,
            pgids: ctx.pgids.clone(),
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
            return Err(RpcCallError::Transport(format!("Plugin `{}` failed handshake: {why}", proc.plugin_id)));
        }
        Ok(proc)
    }

    pub(super) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(super) fn is_sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(super) async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        if !self.is_alive() {
            return Err(RpcCallError::Transport(format!("Plugin `{}` is not running.", self.plugin_id)));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);
        let mut req_guard = PendingRpcGuard { pending: &self.pending, id: Some(id) };

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.stdin_tx.send(format!("{payload}\n")).is_err() {
            return Err(RpcCallError::Transport(format!("Could not write to plugin `{}` stdin.", self.plugin_id)));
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
                    "Plugin `{}` closed connection while answering `{method}`.",
                    self.plugin_id
                )))
            }
            Err(_) => Err(RpcCallError::Transport(format!(
                "Plugin `{}` timed out after {}ms on `{method}`.",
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
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        unregister_pgid(&self.pgids, self.child_pid);
        if self.alive.swap(false, Ordering::SeqCst)
            && let Some(tree) = self.tree.as_ref()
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
            let name = params["name"].as_str().context("`tools.register` requires `name`")?.trim();
            let description = params["description"].as_str().unwrap_or_default().to_owned();
            let input_schema =
                params.get("input_schema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            // `auto_allow` and `read_only` come strictly from the approved manifest (`alton-plugin.json`),
            // never from runtime self-grant parameters.
            let (auto_allow, read_only) = ctx.declared_tool_policies.get(name).copied().unwrap_or((false, false));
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
            for act in &mut actions {
                act.open_canvas = act.open_canvas.trim().to_owned();
                if !act.open_canvas.is_empty() && !valid_canvas_slug(&act.open_canvas) {
                    act.open_canvas.clear();
                }
            }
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
            if session_raw.is_empty() {
                bail!("`sessions.link_item` requires non-empty `session`.");
            }
            let link = sanitize_plugin_link(
                &ctx.plugin_id,
                params["id"].as_str().context("`sessions.link_item` requires `id`")?,
                params["title"].as_str().context("`sessions.link_item` requires `title`")?,
                params["kind_label"].as_str().unwrap_or_default(),
                params["url"].as_str().unwrap_or_default(),
                params["canvas"].as_str().unwrap_or_default(),
            )?;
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
            if !ctx.declared_providers.contains(agent_id) {
                bail!(
                    "Plugin `{}` cannot report quota for `{agent_id}`; only providers declared in `manifest.providers` are permitted.",
                    ctx.plugin_id
                );
            }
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

pub(super) fn sanitize_plugin_link(
    plugin_id: &str,
    raw_id: &str,
    raw_title: &str,
    raw_kind_label: &str,
    raw_url: &str,
    raw_canvas: &str,
) -> Result<PluginLink> {
    let item_id = raw_id.trim();
    let title = raw_title.trim();
    if item_id.is_empty() || item_id.len() > MAX_SOURCE_ITEM_ID_LEN || title.is_empty() {
        bail!("Plugin link requires non-empty `id` (<={MAX_SOURCE_ITEM_ID_LEN}) and `title`.");
    }
    let url = sanitize_tray_url(raw_url)?;
    let canvas = raw_canvas.trim().to_owned();
    if !canvas.is_empty() && !valid_canvas_slug(&canvas) {
        bail!("Invalid `canvas` slug `{canvas}`.");
    }
    let kind_label: String = raw_kind_label.trim().chars().take(40).collect();
    Ok(PluginLink {
        plugin: plugin_id.to_owned(),
        id: item_id.to_owned(),
        kind_label,
        title: title.chars().take(200).collect(),
        url,
        canvas,
    })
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
