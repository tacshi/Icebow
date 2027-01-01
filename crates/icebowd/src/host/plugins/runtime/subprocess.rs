use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    AgentQuota, Canvas, CanvasDisplay, CanvasFocus, CanvasMcpApp, CanvasPatch, CanvasScope, HapticPlayRequest,
    HapticStatus, HapticTarget, HapticTriggerMode, HapticTriggerRequest, Item, JobId, JobState, JobStatus,
    MAX_CANVAS_HTML, MAX_CANVAS_STATE, MAX_PLUGIN_CARD_ACTIONS, MAX_SOURCE_ITEM_ID_LEN, PluginAuthSpec,
    PluginCardAction, PluginCardTone, PluginConfigField, PluginConfigKind, PluginDockBadge, PluginDockBadgeTone,
    PluginLink, PluginToolApproval, PluginToolSpec, RequestDetail, Schedule, SessionId, SessionSummary,
    clamp_canvas_height, parse_card_blocks, valid_canvas_slug,
};
use serde::{
    Deserializer,
    de::{IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
};

use super::super::{
    connectors::HostConnectors,
    manifest::{NOTICES, PermissionsSpec, SCHEDULES, SPEECH},
    sandbox::{
        self, SandboxPaths, SpawnConfig,
        network::{PluginProxy, SharedNetworkPolicy},
    },
    scope::{EffectScope, MAX_CONCURRENT_PLUGIN_JOBS, PluginStorage},
    triggers::{ScheduleSpec, Schedules, min_interval_secs, now_unix_ms},
};
use super::{
    audio::PluginSounds, dictations::ProcessSpeech, notices::PluginNotices, schedules::KeptSchedules,
    steps::PluginSteps,
};
use crate::{
    agent::LONGEST_WAIT,
    host::schedule_words,
    machine::{terminals::job::Tree, vault::SecretVault},
};

pub(in crate::host::plugins) const PROTOCOL_VERSION: &str = "icebow-plugin/1";
const INIT_TIMEOUT: Duration = Duration::from_secs(5);
pub(in crate::host::plugins) const CALL_TIMEOUT: Duration = Duration::from_secs(15);
pub(in crate::host::plugins) const HOOK_TIMEOUT: Duration = Duration::from_secs(5);
pub(in crate::host::plugins) const MAX_STDOUT_LINE_BYTES: usize = 2 * 1024 * 1024;
pub(in crate::host::plugins) const MAX_STDERR_LINE_BYTES: usize = 16 * 1024;
const HOST_REQ_QUEUE_CAP: usize = 64;
/// How much is kept of a line that is too long, to tell what it was.
const OVERSIZED_HEAD: usize = 1024;
/// How much of a schedule that comes with a plugin is shown for approval, in characters.
const MAX_SCHEDULE_CHARS: usize = 400;
/// The most characters of one field shown on an approval card.
pub(crate) const MAX_APPROVAL_TEXT: usize = 4_000;
const MAX_APPROVAL_FIELDS: usize = 12;

#[derive(Debug, Clone)]
pub(in crate::host::plugins) enum RpcCallError {
    /// Plugin process answered cleanly with an application JSON-RPC error or MCP `isError: true`.
    App(String),
    /// Process spawn, handshake, pipe EOF, crash, or timeout error (counts toward breaker).
    Transport(String),
}

impl RpcCallError {
    pub(in crate::host::plugins) fn timed_out(plugin: &str, method: &str, after: Duration) -> Self {
        Self::Transport(format!("Plugin `{plugin}` timed out after {}ms on `{method}`.", after.as_millis()))
    }
}

impl fmt::Display for RpcCallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(msg) | Self::Transport(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RpcCallError {}

#[derive(Clone, Default)]
pub(in crate::host::plugins) struct PgidRegistry {
    pids: Arc<Mutex<HashSet<u32>>>,
    tsnet: Arc<std::sync::OnceLock<Arc<icebow_link::TsnetSupervisor>>>,
}

impl PgidRegistry {
    pub(in crate::host::plugins) fn attach_tsnet(&self, tsnet: Arc<icebow_link::TsnetSupervisor>) {
        let _ = self.tsnet.set(tsnet);
        self.push_to_tsnet();
    }

    fn push_to_tsnet(&self) {
        let Some(sup) = self.tsnet.get().cloned() else {
            return;
        };
        let snapshot: Vec<u32> = self.pids.lock().unwrap_or_else(|e| e.into_inner()).iter().copied().collect();
        icebow_link::spawn_on_link(async move {
            sup.set_denied_pids(snapshot).await;
        });
    }

    fn register(&self, pid: Option<u32>) {
        if let Some(p) = pid {
            let changed = self.pids.lock().unwrap_or_else(|e| e.into_inner()).insert(p);
            if changed {
                self.push_to_tsnet();
            }
        }
    }

    fn unregister(&self, pid: Option<u32>) {
        if let Some(p) = pid {
            let changed = self.pids.lock().unwrap_or_else(|e| e.into_inner()).remove(&p);
            if changed {
                self.push_to_tsnet();
            }
        }
    }

    fn is_plugin_peer(&self, peer_pid: u32) -> bool {
        let set = self.pids.lock().unwrap_or_else(|e| e.into_inner());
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
}

pub(in crate::host::plugins) fn register_pgid(reg: &PgidRegistry, pid: Option<u32>) {
    reg.register(pid);
}

pub(in crate::host::plugins) fn unregister_pgid(reg: &PgidRegistry, pid: Option<u32>) {
    reg.unregister(pid);
}

pub(in crate::host::plugins) fn is_plugin_peer(reg: &PgidRegistry, peer_pid: u32) -> bool {
    reg.is_plugin_peer(peer_pid)
}

pub(in crate::host::plugins) fn scrub_secret_values(raw: &str, secrets: &SecretVault, plugin_id: &str) -> String {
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

/// Reads a single `\n`-terminated frame into `buf` up to `max_bytes`, draining oversized frames
/// without unbounded allocation and returning `Ok(Some(false))` when an oversized frame was skipped,
/// with no more than its beginning in `buf`, `Ok(Some(true))` when a bounded frame is in `buf`, or
/// `Ok(None)` on EOF.
pub(in crate::host::plugins) async fn read_bounded_line<R: AsyncRead + Unpin>(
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
                    buf.truncate(OVERSIZED_HEAD);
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
                buf.truncate(OVERSIZED_HEAD);
                overflowed = true;
            }
        }
        reader.consume(len);
    }
}

/// The id of the request whose JSON begins with `head` and is cut off there, if it comes that early.
fn cut_request_id(head: &[u8]) -> Option<Value> {
    #[derive(Default)]
    struct Told {
        id: Option<Value>,
        asks: bool,
    }

    impl<'de> Visitor<'de> for &mut Told {
        type Value = ();

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON-RPC message")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut parts: A) -> Result<(), A::Error> {
            while let Some(name) = parts.next_key::<String>()? {
                self.asks |= name == "method";
                if name == "id" {
                    self.id = Some(parts.next_value()?);
                } else {
                    parts.next_value::<IgnoredAny>()?;
                }
            }
            Ok(())
        }
    }

    let mut told = Told::default();
    // It fails where the message is cut, and what came before that is told by then.
    let _ = serde_json::Deserializer::from_slice(head).deserialize_map(&mut told);
    told.id.filter(|_| told.asks)
}

/// Approved per-tool security policy copied strictly from `icebow-plugin.json`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct DeclaredToolPolicy {
    pub(crate) auto_allow: bool,
    pub(crate) read_only: bool,
    pub(crate) approval: PluginToolApproval,
    pub(crate) untrusted_output: bool,
}

/// Structured native approval card requested by a plugin (`sessions.request_approval`) or by
/// `icebowd` before executing an `approval: "always"` plugin tool.
#[derive(Debug, Clone)]
pub(crate) struct PluginApprovalPrompt {
    pub(crate) session: SessionId,
    pub(crate) title: String,
    pub(crate) summary: String,
    pub(crate) details: Vec<RequestDetail>,
    pub(crate) confirm_label: String,
    pub(crate) cancel_label: String,
    pub(crate) wait_secs: u64,
}

impl PluginApprovalPrompt {
    /// `text` as a card shows it, which says how much of a long one is not shown: nobody should
    /// approve what they were not told of.
    pub(crate) fn shown(text: &str, most: usize) -> String {
        match text.char_indices().nth(most) {
            Some((end, _)) => {
                let more = text[end..].chars().count();
                format!("{}\u{2026}\n\u{26a0} {more} more characters not shown.", &text[..end])
            }
            None => text.to_owned(),
        }
    }

    /// `schedule` on one line, for the person who decides on the plugin it comes with.
    pub(in crate::host::plugins) fn schedule(schedule: &Schedule) -> String {
        let title = if schedule.title.is_empty() { "Untitled" } else { &schedule.title };
        let request = schedule.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let line = format!("{title}, {}: {request}", schedule_words::when(&schedule.when));
        Self::shown(&line, MAX_SCHEDULE_CHARS)
    }
}

pub(crate) type BridgeFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub(crate) struct CanvasUpsert<'a> {
    pub(crate) scope: &'a CanvasScope,
    pub(crate) producer: &'a str,
    pub(crate) id: &'a str,
    pub(crate) title: &'a str,
    pub(crate) html: &'a str,
    pub(crate) state: &'a Value,
    pub(crate) focus: CanvasFocus,
    pub(crate) display: CanvasDisplay,
    pub(crate) height: Option<u32>,
    pub(crate) mcp_app: Option<&'a CanvasMcpApp>,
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

/// Request from a plugin (`sessions.create` / declarative schedule) to start a new session.
pub(crate) struct PluginSessionCreate<'a> {
    pub(crate) prompt: &'a str,
    pub(crate) folders: &'a [String],
    pub(crate) agent: Option<&'a str>,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    /// When `true`, unknown or unavailable agent/model/effort values return an error instead of
    /// falling back to host/agent defaults.
    pub(crate) strict_model: bool,
    pub(crate) origin_meta: Option<&'a Value>,
}

/// Request from a plugin (`sessions.send`) to send a follow-up turn to an existing session.
pub(crate) struct PluginSessionSend<'a> {
    pub(crate) prompt: &'a str,
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) strict_model: bool,
    pub(crate) origin_meta: Option<&'a Value>,
}

/// Request from a plugin (`sessions.set_model`) to update model/effort preferences on an existing
/// session without starting a new turn.
pub(crate) struct PluginSessionSetModel<'a> {
    pub(crate) model: Option<&'a str>,
    pub(crate) effort: Option<&'a str>,
    pub(crate) reset: bool,
}

/// Narrow host port exposed to `plugins/` for the sessions, canvases and settings the host owns.
/// The plugins' own tables (outbox, schedules) they keep themselves in the host's store.
pub(crate) trait HostBridge: Send + Sync + 'static {
    fn canvas_open(&self, req: CanvasUpsert<'_>) -> Result<Canvas>;

    fn canvas_update(&self, req: CanvasMutation<'_>) -> Result<Canvas>;

    fn canvas_read(&self, scope: &CanvasScope, producer: &str, id: &str, include_html: bool) -> Result<Value>;

    fn canvas_close(&self, scope: &CanvasScope, producer: &str, id: &str) -> Result<bool>;

    fn sessions_list(&self) -> Result<Vec<SessionSummary>>;

    fn session_get(&self, session: &SessionId) -> Result<Option<SessionSummary>>;

    fn session_last_reply(&self, _session: &SessionId, _turn: Option<u64>) -> Result<Option<Value>> {
        Ok(None)
    }

    /// What `turn` of a session has done so far, or its latest turn.
    fn session_steps(&self, _session: &SessionId, _turn: Option<u64>) -> Result<Option<Value>> {
        Ok(None)
    }

    fn on_tools_changed(&self) {}

    fn workspace_roots(&self) -> Vec<PathBuf> {
        Vec::new()
    }

    fn session_folders(&self, _session: &SessionId) -> Vec<PathBuf> {
        Vec::new()
    }

    fn session_projects(&self, _session: &SessionId) -> Vec<Value> {
        Vec::new()
    }

    fn all_projects(&self) -> Vec<Value> {
        Vec::new()
    }

    fn all_agents(&self) -> Value {
        json!({ "default_agent": "", "agents": [] })
    }

    fn set_session_origin(&self, _session: &SessionId, _plugin: Option<&str>, _meta: Option<&Value>) -> Result<()> {
        Ok(())
    }

    fn session_origin(&self, _session: &SessionId) -> Result<Option<(String, Option<Value>)>> {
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

    fn session_create(&self, _plugin: &str, _req: &PluginSessionCreate<'_>) -> Result<SessionId> {
        bail!("Session creation is unavailable on this bridge.")
    }

    fn session_send(&self, _plugin: &str, _session: &SessionId, _req: &PluginSessionSend<'_>) -> Result<SessionId> {
        bail!("Session wake is unavailable on this bridge.")
    }

    fn session_set_model(
        &self,
        _plugin: &str,
        _session: &SessionId,
        _req: &PluginSessionSetModel<'_>,
    ) -> Result<Value> {
        bail!("Session model switching is unavailable on this bridge.")
    }

    /// Whether the schedules `plugin` keeps run on this one of the paired computers.
    fn schedules_run_here(&self, _plugin: &str) -> bool {
        true
    }

    /// Starts the session of the schedule of `id` now.
    fn schedule_begin(&self, _id: &str) -> Result<SessionId> {
        bail!("Schedules are unavailable on this bridge.")
    }

    fn session_reply_question(&self, _plugin: &str, _session: &SessionId, _text: &str) -> Result<bool> {
        Ok(false)
    }

    fn on_settings_changed(&self) {}

    fn haptics_play(&self, _plugin: &str, _req: HapticPlayRequest) -> Result<bool> {
        Ok(false)
    }

    fn haptics_set_trigger(&self, _plugin: &str, _req: HapticTriggerRequest) -> Result<bool> {
        Ok(false)
    }

    fn haptics_stop(&self, _plugin: &str, _target: HapticTarget) -> Result<bool> {
        Ok(false)
    }

    fn haptics_status(&self) -> HapticStatus {
        HapticStatus::default()
    }

    /// The app that plays sounds on the device called `device` or, with none named, for the person
    /// of `session`: its connection, and what its device is called.
    fn speaker(&self, _session: Option<&SessionId>, _device: &str) -> Result<(u64, String)> {
        bail!("Sound is unavailable on this bridge.")
    }

    /// Pushes a plugin notice to phones via `Pushes::tell_with_collapse`.
    fn push_plugin_notice(
        &self,
        _plugin: &str,
        _notice_id: &str,
        _notice: icebow_proto::notice::Notice,
        _session: Option<SessionId>,
    ) {
    }

    fn report_quota(&self, _plugin: &str, _agent_id: &str, _quota: AgentQuota) -> Result<()> {
        Ok(())
    }

    fn request_approval<'a>(&'a self, _prompt: PluginApprovalPrompt) -> BridgeFuture<'a, Result<bool>> {
        Box::pin(async { bail!("Interactive approval cards are unavailable on this bridge.") })
    }

    fn job_start<'a>(
        &'a self,
        _plugin: &'a str,
        _command: &'a str,
        _folder: &'a Path,
        _timeout_secs: u64,
    ) -> BridgeFuture<'a, Result<JobId>> {
        Box::pin(async { bail!("Host command jobs are unavailable on this bridge.") })
    }

    fn job_status<'a>(&'a self, _job: &'a JobId, _wait_secs: u64) -> BridgeFuture<'a, Result<JobStatus>> {
        Box::pin(async { bail!("Host command jobs are unavailable on this bridge.") })
    }

    fn job_stop<'a>(&'a self, _job: &'a JobId) -> BridgeFuture<'a, Result<JobStatus>> {
        Box::pin(async { bail!("Host command jobs are unavailable on this bridge.") })
    }
}

pub(in crate::host::plugins) struct HostContext {
    pub(in crate::host::plugins) plugin_id: String,
    pub(in crate::host::plugins) owns_host: Arc<AtomicBool>,
    pub(in crate::host::plugins) inject: HashSet<String>,
    pub(in crate::host::plugins) allowed_secrets: HashSet<String>,
    pub(in crate::host::plugins) allowed_auth: HashSet<String>,
    /// Auth requirements declared in `manifest.auth`, keyed by `auth.id`.
    pub(in crate::host::plugins) declared_auth: HashMap<String, PluginAuthSpec>,
    /// Approved tool policies keyed by normalized tool name from `icebow-plugin.json`.
    pub(in crate::host::plugins) declared_tool_policies: HashMap<String, DeclaredToolPolicy>,
    /// Provider IDs explicitly declared in `manifest.providers`.
    pub(in crate::host::plugins) declared_providers: HashSet<String>,
    /// Dock item IDs explicitly declared in `manifest.dock`.
    pub(in crate::host::plugins) declared_dock_ids: HashSet<String>,
    pub(in crate::host::plugins) config_schema: Vec<PluginConfigField>,
    pub(in crate::host::plugins) scope: Arc<Mutex<EffectScope>>,
    pub(in crate::host::plugins) storage: Arc<PluginStorage>,
    pub(in crate::host::plugins) secrets: Arc<SecretVault>,
    pub(in crate::host::plugins) connectors: Arc<HostConnectors>,
    pub(in crate::host::plugins) bridge: Arc<dyn HostBridge>,
    /// The timers of `triggers.*`, which call the plugin.
    pub(in crate::host::plugins) triggers: Arc<Schedules>,
    /// The schedules of `schedules.*`, which start sessions.
    pub(in crate::host::plugins) kept: KeptSchedules,
    pub(in crate::host::plugins) sounds: Arc<PluginSounds>,
    pub(in crate::host::plugins) speech: Arc<ProcessSpeech>,
    pub(in crate::host::plugins) steps: Arc<PluginSteps>,
    pub(in crate::host::plugins) notices: Arc<PluginNotices>,
    pub(in crate::host::plugins) pgids: PgidRegistry,
    pub(in crate::host::plugins) network_policy: Option<Arc<SharedNetworkPolicy>>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(in crate::host::plugins) forwarder_exe: Option<PathBuf>,
}

/// Starts a per-process proxy for a plugin declaring named servers (`permissions.network`),
/// failing closed whenever the proxy or Linux forwarder cannot be prepared.
pub(super) async fn start_process_proxy(
    plugin_id: &str,
    permissions: &PermissionsSpec,
    ctx: &HostContext,
) -> std::result::Result<Option<PluginProxy>, RpcCallError> {
    if !permissions.network.is_named() {
        return Ok(None);
    }
    let Some(policy) = ctx.network_policy.clone() else {
        return Err(RpcCallError::Transport(format!(
            "Plugin `{plugin_id}` lists named servers, but no network policy is active; refusing to start."
        )));
    };
    #[cfg(target_os = "linux")]
    if !sandbox::sandbox_disabled_by_env() {
        let exe = ctx.forwarder_exe.clone().filter(|p| crate::machine::program::is_executable(p)).ok_or_else(|| {
            RpcCallError::Transport(format!(
                "Plugin `{plugin_id}` lists named servers, but `icebowd` executable for the Linux sandbox proxy forwarder could not be found; refusing to start with open network."
            ))
        })?;
        let proxy = PluginProxy::start_unix(plugin_id, policy, exe).await.map_err(|e| {
            RpcCallError::Transport(format!("could not start network proxy for plugin `{plugin_id}`: {e:#}"))
        })?;
        return Ok(Some(proxy));
    }
    let proxy = PluginProxy::start_tcp(plugin_id, policy).await.map_err(|e| {
        RpcCallError::Transport(format!("could not start network proxy for plugin `{plugin_id}`: {e:#}"))
    })?;
    Ok(Some(proxy))
}

type PendingMap = Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, RpcCallError>>>>;

/// One message for a process, and whom to tell once it is written.
struct Line {
    text: String,
    written: Option<oneshot::Sender<()>>,
}

/// What is written to a process, in the order it is given.
#[derive(Clone)]
struct ToProcess(mpsc::UnboundedSender<Line>);

impl ToProcess {
    /// Whether it will be written, as far as is known.
    fn send(&self, message: &Value) -> bool {
        self.0.send(Line { text: format!("{message}\n"), written: None }).is_ok()
    }

    /// Queues `message` to be written, returning a signal that fires once the process has taken it.
    fn queue(&self, message: &Value) -> Option<oneshot::Receiver<()>> {
        let (written, done) = oneshot::channel();
        self.0.send(Line { text: format!("{message}\n"), written: Some(written) }).ok()?;
        Some(done)
    }

    /// Whether it was written, which takes until the process has room for it.
    async fn write(&self, message: &Value) -> bool {
        match self.queue(message) {
            Some(done) => done.await.is_ok(),
            None => false,
        }
    }
}

fn notification(method: &str, params: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// Supervises one running `icebow-plugin/1` subprocess and its bidirectional JSON-RPC 2.0 stream.
pub(in crate::host::plugins) struct PluginProcess {
    plugin_id: String,
    child_pid: Option<u32>,
    pgids: PgidRegistry,
    tree: Arc<Option<Tree>>,
    proxy: Arc<Option<PluginProxy>>,
    sandboxed: bool,
    alive: Arc<AtomicBool>,
    stop_tx: tokio::sync::watch::Sender<bool>,
    exited: tokio::sync::watch::Receiver<bool>,
    next_id: AtomicU64,
    stdin: ToProcess,
    pending: Arc<PendingMap>,
}

impl PluginProcess {
    pub(in crate::host::plugins) async fn spawn(
        icebow_home: &Path,
        plugin_dir: &Path,
        command: &[String],
        env: &BTreeMap<String, String>,
        permissions: &PermissionsSpec,
        ctx: Arc<HostContext>,
    ) -> std::result::Result<Arc<Self>, RpcCallError> {
        let Some((program, args)) = command.split_first() else {
            return Err(RpcCallError::Transport("empty plugin command".into()));
        };
        let proxy = Arc::new(start_process_proxy(&ctx.plugin_id, permissions, &ctx).await?);
        let roots = ctx.bridge.workspace_roots();
        let sbx_paths = SandboxPaths { icebow_home, plugin_dir, data_dir: ctx.storage.dir(), workspace_roots: &roots };
        let extra_env = [
            ("ICEBOW_PLUGIN_ID", ctx.plugin_id.clone()),
            ("ICEBOW_PLUGIN_DATA_DIR", ctx.storage.dir().to_string_lossy().into_owned()),
            ("ICEBOW_PLUGIN_PROTOCOL", PROTOCOL_VERSION.to_owned()),
        ];
        let spawned = sandbox::spawn_child(&SpawnConfig {
            plugin_id: &ctx.plugin_id,
            program,
            args,
            current_dir: plugin_dir,
            env,
            extra_env: &extra_env,
            permissions: permissions.sandbox_policy(),
            paths: &sbx_paths,
            proxy: proxy.as_ref().as_ref().map(PluginProxy::endpoint),
        })
        .map_err(|e| {
            if let Some(p) = proxy.as_ref() {
                p.shutdown();
            }
            RpcCallError::Transport(format!("could not spawn plugin `{}` (`{program}`): {e:#}", ctx.plugin_id))
        })?;

        let child_pid = spawned.pid;
        let sandboxed = spawned.sandboxed;
        register_pgid(&ctx.pgids, child_pid);
        let tree = Arc::new(spawned.tree);
        let stdin = spawned.stdin;
        let stdout = spawned.stdout;
        let stderr = spawned.stderr;
        let mut child_handle = spawned.handle;

        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Line>();
        let to_process = ToProcess(stdin_tx);
        let alive = Arc::new(AtomicBool::new(true));
        let (stop_tx, stopped) = tokio::sync::watch::channel(false);
        let (exit_tx, exited) = tokio::sync::watch::channel(false);
        let pending: Arc<PendingMap> = Arc::new(Mutex::new(HashMap::new()));

        let (write_alive, write_tree) = (alive.clone(), tree.clone());
        tokio::spawn(async move {
            let mut writer = stdin;
            while let Some(Line { text, written }) = stdin_rx.recv().await {
                if writer.write_all(text.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                    // It no longer listens, so another is to take its place.
                    write_alive.store(false, Ordering::SeqCst);
                    if let Some(tree) = write_tree.as_ref() {
                        tree.end();
                    }
                    break;
                }
                if let Some(written) = written {
                    let _ = written.send(());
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

        // Bounded worker per plugin for host callbacks; long-running async callbacks
        // (`auth.get_token`, `sessions.request_approval`) run on async tasks so they never block
        // concurrent `canvas.update` / `storage.set` callbacks while waiting for OAuth or user taps.
        let (host_req_tx, mut host_req_rx) = mpsc::channel::<Value>(HOST_REQ_QUEUE_CAP);
        let worker_ctx = ctx.clone();
        let worker_reply_tx = to_process.clone();
        let follow_bridge = ctx.bridge.clone();
        let follow_tx = to_process.clone();
        let worker_follows = ctx.steps.attach(
            Arc::new(move |sid, turn| follow_bridge.session_steps(sid, turn)),
            Arc::new(move |sid, turn| {
                follow_tx.queue(&notification("plugin.steps", &json!({ "session": sid.0, "turn": turn })))
            }),
            stopped,
        );
        tokio::spawn(async move {
            while let Some(frame) = host_req_rx.recv().await {
                let method = frame["method"].as_str().unwrap_or_default();
                if matches!(method, "sessions.follow" | "sessions.unfollow") {
                    match check_host_request(&worker_ctx, &frame) {
                        CheckedRequest::Allowed { id, method, params } => {
                            let tx = worker_reply_tx.clone();
                            worker_follows
                                .answer(method, params, move |outcome| {
                                    let reply = match outcome {
                                        Ok(result) => rpc_ok(id, result),
                                        Err(why) => rpc_err(id, -32000, format!("{why:#}")),
                                    };
                                    tx.send(&reply);
                                })
                                .await;
                        }
                        CheckedRequest::Reply(err) => {
                            worker_reply_tx.send(&err);
                        }
                        CheckedRequest::Ignore => {}
                    }
                } else if is_async_host_method(method) {
                    let c = worker_ctx.clone();
                    let tx = worker_reply_tx.clone();
                    tokio::spawn(async move {
                        if let Some(reply) = handle_host_request_async(&c, &frame).await {
                            tx.send(&reply);
                        }
                    });
                } else {
                    let c = worker_ctx.clone();
                    if let Ok(Some(reply)) = tokio::task::spawn_blocking(move || handle_host_request(&c, &frame)).await
                    {
                        worker_reply_tx.send(&reply);
                    }
                }
            }
        });

        let read_alive = alive.clone();
        let read_stop_tx = stop_tx.clone();
        let read_pending = pending.clone();
        let reply_tx = to_process.clone();
        let read_tree = tree.clone();
        let read_proxy = proxy.clone();
        let read_pgids = ctx.pgids.clone();
        let read_plugin_id = ctx.plugin_id.clone();
        let read_scope = ctx.scope.clone();
        let read_bridge = ctx.bridge.clone();
        let read_speech = ctx.speech.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::with_capacity(4096);
            loop {
                match read_bounded_line(&mut reader, &mut buf, MAX_STDOUT_LINE_BYTES).await {
                    Ok(Some(false)) => {
                        crate::host_log!(
                            "plugin {read_plugin_id}: dropped oversized stdout frame (>{MAX_STDOUT_LINE_BYTES} bytes)"
                        );
                        if let Some(id) = cut_request_id(&buf) {
                            let most = MAX_STDOUT_LINE_BYTES / 1024 / 1024;
                            let why = format!("The request is larger than the {most} MB that one message may hold.");
                            reply_tx.send(&rpc_err(id, -32600, why));
                        }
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
                                reply_tx.send(&busy);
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
            let _ = read_stop_tx.send(true);
            read_alive.store(false, Ordering::SeqCst);
            let how = child_handle.exit_note().await;
            if let Some(t) = read_tree.as_ref() {
                t.end();
            }
            if let Some(p) = read_proxy.as_ref() {
                p.shutdown();
            }
            child_handle.kill_and_wait().await;
            unregister_pgid(&read_pgids, child_pid);
            let (cleared_badges, active_haptics) = {
                let mut scope = read_scope.lock().unwrap_or_else(|p| p.into_inner());
                (scope.clear_dock_badges(), scope.take_haptics_active())
            };
            if read_speech.forget() | cleared_badges {
                read_bridge.on_settings_changed();
            }
            if let Some(target) = active_haptics {
                let _ = read_bridge.haptics_stop(&read_plugin_id, target);
            }
            let _ = exit_tx.send(true);
            let drained: Vec<_> = read_pending.lock().unwrap_or_else(|p| p.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(Err(RpcCallError::Transport(format!("Plugin process exited before replying{how}."))));
            }
        });

        let proc = Arc::new(Self {
            plugin_id: ctx.plugin_id.clone(),
            child_pid,
            pgids: ctx.pgids.clone(),
            tree,
            proxy,
            sandboxed,
            alive,
            stop_tx,
            exited,
            next_id: AtomicU64::new(1),
            stdin: to_process,
            pending,
        });

        let init_params = json!({
            "protocol": PROTOCOL_VERSION,
            "pluginId": ctx.plugin_id,
            "dataDir": ctx.storage.dir().to_string_lossy(),
            "sandboxed": sandboxed,
            "owns_host": ctx.owns_host.load(Ordering::SeqCst),
            "config": ctx.storage.resolved_config(&ctx.config_schema),
            "project_config": ctx.storage.project_configs(),
        });
        if let Err(why) = proc.request("plugin.initialize", init_params, INIT_TIMEOUT).await {
            proc.terminate();
            return Err(RpcCallError::Transport(format!("Plugin `{}` failed handshake: {why}", proc.plugin_id)));
        }
        Ok(proc)
    }

    pub(in crate::host::plugins) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    pub(in crate::host::plugins) fn exited(&self) -> tokio::sync::watch::Receiver<bool> {
        self.exited.clone()
    }

    pub(in crate::host::plugins) fn is_sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(in crate::host::plugins) async fn request(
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
        if !self.stdin.send(&payload) {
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
            Err(_) => Err(RpcCallError::timed_out(&self.plugin_id, method, timeout)),
        }
    }

    /// Tells the plugin something that it does not answer.
    pub(in crate::host::plugins) fn notify(&self, method: &str, params: &Value) {
        self.stdin.send(&notification(method, params));
    }

    /// As [`notify`](Self::notify), but waits until the process has room for it, so that what a slow one
    /// has yet to take stays with the caller. Gives whether there still is a process to take it.
    pub(in crate::host::plugins) async fn hand_over(&self, method: &str, params: &Value) -> bool {
        self.stdin.write(&notification(method, params)).await
    }

    pub(in crate::host::plugins) fn terminate(&self) {
        let _ = self.stop_tx.send(true);
        self.alive.store(false, Ordering::SeqCst);
        unregister_pgid(&self.pgids, self.child_pid);
        if let Some(tree) = self.tree.as_ref() {
            tree.end();
        }
        if let Some(proxy) = self.proxy.as_ref() {
            proxy.shutdown();
        }
    }

    /// Terminates the process tree and waits until the child has exited and released OS handles
    /// (such as its working-directory lock on Windows).
    pub(in crate::host::plugins) async fn terminate_and_wait(&self, timeout: Duration) {
        self.terminate();
        let mut exited = self.exited.clone();
        let _ = tokio::time::timeout(timeout, exited.wait_for(|done| *done)).await;
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        let _ = self.stop_tx.send(true);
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

fn is_async_host_method(method: &str) -> bool {
    matches!(method, "auth.get_token" | "sessions.request_approval" | "jobs.start" | "jobs.status" | "jobs.stop")
}

fn required_capability(method: &str) -> Option<&'static str> {
    match method {
        "config.get" => Some(""),
        "canvas.open" | "canvas.update" | "canvas.read" | "canvas.close" => Some("canvas"),
        "dock.set_badge" => Some("dock"),
        "haptics.play" | "haptics.set_trigger" | "haptics.stop" | "haptics.status" => Some("haptics"),
        "audio.play" | "audio.stop" | "audio.status" => Some("audio"),
        "notices.post" | "notices.clear" => Some(NOTICES),
        "speech.partial" | "speech.failed" | "speech.status" => Some(SPEECH),
        "auth.list_accounts" | "auth.get_token" => Some("auth"),
        "sessions.request_approval" => Some("approvals"),
        "tools.register" => Some("tools"),
        "sessions.list"
        | "sessions.get"
        | "sessions.last_reply"
        | "sessions.steps"
        | "sessions.follow"
        | "sessions.unfollow"
        | "projects.list"
        | "agents.list" => Some("sessions.read"),
        "sessions.post_card"
        | "sessions.link_item"
        | "sessions.create"
        | "sessions.send"
        | "sessions.set_model"
        | "sessions.reply_question" => Some("sessions.wake"),
        "jobs.start" | "jobs.status" | "jobs.stop" => Some("jobs"),
        "triggers.schedule" | "triggers.cancel" | "triggers.list" => Some("triggers"),
        "schedules.set" | "schedules.remove" | "schedules.list" | "schedules.start" => Some(SCHEDULES),
        "providers.report_quota" => Some("providers"),
        "storage.get" | "storage.set" | "storage.delete" | "storage.list" => Some("storage"),
        "secrets.get" => Some("secrets"),
        _ => None,
    }
}

enum CheckedRequest<'a> {
    Allowed { id: Value, method: &'a str, params: &'a Value },
    Reply(Value),
    Ignore,
}

fn check_host_request<'a>(ctx: &HostContext, frame: &'a Value) -> CheckedRequest<'a> {
    let Some(id) = frame.get("id").cloned() else {
        return CheckedRequest::Ignore;
    };
    let method = frame["method"].as_str().unwrap_or_default();
    let params = frame.get("params").unwrap_or(&Value::Null);
    let Some(cap) = required_capability(method) else {
        return CheckedRequest::Reply(rpc_err(id, -32601, format!("Unknown Icebow host method `{method}`.")));
    };
    if !cap.is_empty() && !ctx.inject.contains(cap) {
        return CheckedRequest::Reply(rpc_err(
            id,
            -32001,
            format!("Capability `{cap}` is not declared in `inject` for plugin `{}`.", ctx.plugin_id),
        ));
    }
    CheckedRequest::Allowed { id, method, params }
}

pub(in crate::host::plugins) async fn handle_host_request_async(ctx: &HostContext, frame: &Value) -> Option<Value> {
    let (id, method, params) = match check_host_request(ctx, frame) {
        CheckedRequest::Allowed { id, method, params } => (id, method, params),
        CheckedRequest::Reply(err) => return Some(err),
        CheckedRequest::Ignore => return None,
    };

    let outcome = match method {
        "auth.get_token" => dispatch_auth_get_token(ctx, params).await,
        "sessions.request_approval" => dispatch_request_approval(ctx, params).await,
        "jobs.start" => dispatch_jobs_start(ctx, params).await,
        "jobs.status" => dispatch_jobs_status(ctx, params).await,
        "jobs.stop" => dispatch_jobs_stop(ctx, params).await,
        _ => dispatch_host_method(ctx, method, params),
    };
    match outcome {
        Ok(result) => Some(rpc_ok(id, result)),
        Err(why) => Some(rpc_err(id, -32000, format!("{why:#}"))),
    }
}

fn resolve_authorized_auth_spec<'a>(ctx: &'a HostContext, params: &Value) -> Result<&'a PluginAuthSpec> {
    let auth_id = params["auth_id"].as_str().context("requires `auth_id`")?.trim();
    if !ctx.allowed_auth.contains(auth_id) {
        bail!("Auth id `{auth_id}` is not listed in `permissions.auth` for plugin `{}`.", ctx.plugin_id);
    }
    ctx.declared_auth
        .get(auth_id)
        .with_context(|| format!("Auth id `{auth_id}` is not declared in `auth` for plugin `{}`.", ctx.plugin_id))
}

async fn dispatch_auth_get_token(ctx: &HostContext, params: &Value) -> Result<Value> {
    let spec = resolve_authorized_auth_spec(ctx, params)?;
    let account_id = params["account_id"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let requested_scopes: Vec<String> = match params.get("scopes").and_then(Value::as_array) {
        Some(arr) => {
            arr.iter().filter_map(Value::as_str).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
        }
        None => spec.scopes.clone(),
    };
    for scope in &requested_scopes {
        if !spec.scopes.is_empty() && !spec.scopes.iter().any(|allowed| allowed == scope) {
            bail!("Scope `{scope}` is not declared in `auth` (`{}`) for plugin `{}`.", spec.id, ctx.plugin_id);
        }
    }
    let issued = ctx.connectors.get_access_token(&spec.provider, account_id, &requested_scopes).await?;
    // Register issued short-lived token for automatic stderr / host.log redaction.
    ctx.secrets.register_ephemeral_scrub_value(&ctx.plugin_id, &issued.access_token);
    Ok(json!({
        "account_id": issued.account_id,
        "access_token": issued.access_token,
        "credential": issued.credential,
        "expires_at_ms": issued.expires_at_ms,
        "scopes": issued.scopes,
    }))
}

async fn dispatch_request_approval(ctx: &HostContext, params: &Value) -> Result<Value> {
    let session_raw = params["session"].as_str().context("`sessions.request_approval` requires `session`")?.trim();
    let title = params["title"].as_str().context("`sessions.request_approval` requires `title`")?.trim();
    if session_raw.is_empty() || title.is_empty() {
        bail!("`sessions.request_approval` requires non-empty `session` and `title`.");
    }
    let summary = PluginApprovalPrompt::shown(params["summary"].as_str().unwrap_or_default().trim(), 1_200);
    let confirm_label = params["confirm_label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Approve")
        .chars()
        .take(40)
        .collect::<String>();
    let cancel_label = params["cancel_label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Cancel")
        .chars()
        .take(40)
        .collect::<String>();
    let wait_secs = params["wait_secs"].as_u64().unwrap_or(LONGEST_WAIT).clamp(1, LONGEST_WAIT);
    let mut details = Vec::new();
    if let Some(fields) = params.get("fields").and_then(Value::as_array) {
        for field in fields.iter().take(MAX_APPROVAL_FIELDS) {
            let label = field["label"].as_str().unwrap_or_default().trim();
            let text = field["value"].as_str().or_else(|| field["text"].as_str()).unwrap_or_default().trim();
            if !label.is_empty() && !text.is_empty() {
                details.push(RequestDetail {
                    label: label.chars().take(80).collect(),
                    text: PluginApprovalPrompt::shown(text, MAX_APPROVAL_TEXT),
                });
            }
        }
        if let Some(more) = fields.len().checked_sub(MAX_APPROVAL_FIELDS).filter(|more| *more > 0) {
            details
                .push(RequestDetail { label: "Not shown".to_owned(), text: format!("\u{26a0} {more} more fields.") });
        }
    }
    let approved = ctx
        .bridge
        .request_approval(PluginApprovalPrompt {
            session: SessionId(session_raw.to_owned()),
            // The card looks like Icebow's own, so it says who is asking.
            title: format!("Plugin `{}`: {}", ctx.plugin_id, title.chars().take(160).collect::<String>()),
            summary,
            details,
            confirm_label,
            cancel_label,
            wait_secs,
        })
        .await?;
    Ok(json!({ "approved": approved }))
}

fn resolve_plugin_job_folder(ctx: &HostContext, raw_folder: &str) -> Result<PathBuf> {
    let roots = ctx.bridge.workspace_roots();
    super::super::scope::resolve_permitted_workspace_folder(&roots, raw_folder, "`jobs.start`")
}

fn serialize_plugin_job_status(status: &JobStatus) -> Value {
    let state = match status.state {
        JobState::Running => "running",
        JobState::Done => "done",
        JobState::Failed => "failed",
        JobState::Stopped => "stopped",
        JobState::Unknown => "unknown",
    };
    json!({
        "job_id": status.id.0,
        "state": state,
        "exit_code": status.exit_code,
        "tail": status.tail,
        "cut": status.cut,
        "error": status.error,
    })
}

async fn dispatch_jobs_start(ctx: &HostContext, params: &Value) -> Result<Value> {
    let command_key = params["command_key"].as_str().context("`jobs.start` requires `command_key`")?.trim();
    if command_key.is_empty() {
        bail!("`jobs.start` requires a non-empty `command_key`.");
    }
    let field = ctx.config_schema.iter().find(|f| f.key == command_key).with_context(|| {
        format!("Config key `{command_key}` is not declared in `config` for plugin `{}`.", ctx.plugin_id)
    })?;
    if field.kind != PluginConfigKind::String {
        bail!("Config key `{command_key}` must have kind `string` to be run via `jobs.start`.");
    }
    let raw_folder = params["folder"].as_str().context("`jobs.start` requires `folder`")?;
    let folder = resolve_plugin_job_folder(ctx, raw_folder)?;
    let command = ctx
        .storage
        .resolve_project_command(&ctx.config_schema, &folder, command_key)
        .with_context(|| {
            format!(
                "No command configured for `{command_key}` in `{}`. Configure a custom build script for this project first.",
                folder.display()
            )
        })?;
    let timeout_secs = params["timeout_secs"].as_u64().unwrap_or(1800).clamp(1, 3600);

    let tracked_running = ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).running_job_ids();
    for tracked_id in tracked_running {
        match ctx.bridge.job_status(&JobId(tracked_id.clone()), 0).await {
            Ok(status) if matches!(status.state, JobState::Running) => {}
            Ok(_) | Err(_) => {
                ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).finish_job(&tracked_id);
            }
        }
    }

    struct ReservedJobSlot<'a> {
        scope: &'a Mutex<EffectScope>,
        active: bool,
    }
    impl Drop for ReservedJobSlot<'_> {
        fn drop(&mut self) {
            if self.active {
                self.scope.lock().unwrap_or_else(|p| p.into_inner()).release_reserved_job_slot();
            }
        }
    }

    let mut reservation = {
        let scope = ctx.scope.lock().unwrap_or_else(|p| p.into_inner());
        if !scope.try_reserve_job_slot() {
            bail!(
                "Plugin `{}` already has {MAX_CONCURRENT_PLUGIN_JOBS} running host jobs. Wait or stop one first.",
                ctx.plugin_id
            );
        }
        ReservedJobSlot { scope: &ctx.scope, active: true }
    };

    let job_id = ctx.bridge.job_start(&ctx.plugin_id, &command, &folder, timeout_secs).await?;
    reservation.active = false;
    ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).commit_reserved_job(job_id.0.clone());
    Ok(json!({
        "job_id": job_id.0,
        "state": "running",
        "folder": folder.to_string_lossy(),
        "command": command,
    }))
}

async fn dispatch_jobs_status(ctx: &HostContext, params: &Value) -> Result<Value> {
    let raw_id = params["job_id"].as_str().context("`jobs.status` requires `job_id`")?.trim();
    if raw_id.is_empty() {
        bail!("`jobs.status` requires a non-empty `job_id`.");
    }
    if !ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).owns_job(raw_id) {
        bail!("Job `{raw_id}` was not started by plugin `{}`.", ctx.plugin_id);
    }
    let wait_secs = params["wait_secs"].as_u64().unwrap_or(0).min(10);
    let status = ctx.bridge.job_status(&JobId(raw_id.to_owned()), wait_secs).await?;
    if !matches!(status.state, JobState::Running) {
        ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).finish_job(raw_id);
    }
    Ok(serialize_plugin_job_status(&status))
}

async fn dispatch_jobs_stop(ctx: &HostContext, params: &Value) -> Result<Value> {
    let raw_id = params["job_id"].as_str().context("`jobs.stop` requires `job_id`")?.trim();
    if raw_id.is_empty() {
        bail!("`jobs.stop` requires a non-empty `job_id`.");
    }
    if !ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).owns_job(raw_id) {
        bail!("Job `{raw_id}` was not started by plugin `{}`.", ctx.plugin_id);
    }
    let status = ctx.bridge.job_stop(&JobId(raw_id.to_owned())).await?;
    ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).finish_job(raw_id);
    Ok(serialize_plugin_job_status(&status))
}

pub(in crate::host::plugins) fn handle_host_request(ctx: &HostContext, frame: &Value) -> Option<Value> {
    let (id, method, params) = match check_host_request(ctx, frame) {
        CheckedRequest::Allowed { id, method, params } => (id, method, params),
        CheckedRequest::Reply(err) => return Some(err),
        CheckedRequest::Ignore => return None,
    };

    match dispatch_host_method(ctx, method, params) {
        Ok(result) => Some(rpc_ok(id, result)),
        Err(why) => Some(rpc_err(id, -32000, format!("{why:#}"))),
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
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

/// Lets the plugin start or wake a session with `method` once more, unless that would go round in
/// circles or it did so too often just now.
fn take_wake(ctx: &HostContext, method: &str) -> Result<()> {
    let mut scope = ctx.scope.lock().unwrap_or_else(|p| p.into_inner());
    if scope.in_self_origin_hook() {
        bail!("Loop guard: plugin `{}` cannot call `{method}` while handling a self-origin hook event.", ctx.plugin_id);
    }
    scope.try_consume_wake_budget(&ctx.plugin_id)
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
            let scope = parse_scope(params);
            let display = match params["display"].as_str() {
                Some("inline") if matches!(scope, CanvasScope::Session { .. }) => CanvasDisplay::Inline,
                _ => CanvasDisplay::Stage,
            };
            let height = params["height"].as_u64().map(|h| clamp_canvas_height(h.min(u32::MAX as u64) as u32));
            let focus = match params["focus"].as_str() {
                Some("auto") => CanvasFocus::Auto,
                _ => CanvasFocus::Passive,
            };
            let canvas = ctx.bridge.canvas_open(CanvasUpsert {
                scope: &scope,
                producer: &ctx.plugin_id,
                id,
                title,
                html,
                state: &state,
                focus,
                display,
                height,
                mcp_app: None,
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
        "dock.set_badge" => {
            let id = params["id"].as_str().context("`dock.set_badge` requires `id`")?.trim();
            if !ctx.declared_dock_ids.contains(id) {
                bail!("Dock item `{id}` is not declared in `dock` for plugin `{}`.", ctx.plugin_id);
            }
            let clear = params["clear"].as_bool().unwrap_or(false);
            let count = params
                .get("count")
                .and_then(Value::as_u64)
                .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
                .filter(|&n| n > 0);
            let dot = params["dot"].as_bool().unwrap_or(false);
            let tone: PluginDockBadgeTone =
                params.get("tone").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let badge =
                if clear || (count.is_none() && !dot) { None } else { Some(PluginDockBadge { count, dot, tone }) };
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).set_dock_badge(id, badge.clone());
            ctx.bridge.on_settings_changed();
            Ok(json!({ "ok": true, "id": id, "badge": badge }))
        }
        "haptics.play" => {
            let req: HapticPlayRequest = if params.is_null() {
                HapticPlayRequest::default()
            } else {
                serde_json::from_value(params.clone()).context("invalid `haptics.play` parameters")?
            };
            let req = req.sanitized();
            let event_count = req.resolved_events().len();
            {
                let mut scope = ctx.scope.lock().unwrap_or_else(|p| p.into_inner());
                scope.try_consume_haptic_budget(&ctx.plugin_id)?;
                scope.mark_haptics_active(req.target);
            }
            let controller_handled = ctx.bridge.haptics_play(&ctx.plugin_id, req.clone())?;
            Ok(json!({
                "ok": true,
                "target": req.target,
                "style": req.style,
                "event_count": event_count,
                "controller_handled": controller_handled,
            }))
        }
        "haptics.set_trigger" => {
            let req: HapticTriggerRequest = if params.is_null() {
                HapticTriggerRequest::default()
            } else {
                serde_json::from_value(params.clone()).context("invalid `haptics.set_trigger` parameters")?
            };
            let req = req.sanitized();
            {
                let mut scope = ctx.scope.lock().unwrap_or_else(|p| p.into_inner());
                if req.mode != HapticTriggerMode::Off {
                    scope.try_consume_haptic_budget(&ctx.plugin_id)?;
                    scope.mark_haptics_active(HapticTarget::Controller);
                }
            }
            let controller_handled = ctx.bridge.haptics_set_trigger(&ctx.plugin_id, req.clone())?;
            Ok(json!({
                "ok": true,
                "side": req.side,
                "mode": req.mode,
                "controller_handled": controller_handled,
            }))
        }
        "haptics.stop" => {
            let target: HapticTarget =
                params.get("target").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or(HapticTarget::All);
            ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).clear_haptics_active(target);
            let controller_handled = ctx.bridge.haptics_stop(&ctx.plugin_id, target)?;
            Ok(json!({
                "ok": true,
                "target": target,
                "controller_handled": controller_handled,
            }))
        }
        "haptics.status" => Ok(serde_json::to_value(ctx.bridge.haptics_status())?),
        "audio.play" | "audio.stop" | "audio.status" => {
            ctx.sounds.answer(method, params, |session, device| ctx.bridge.speaker(session, device))
        }
        "notices.post" | "notices.clear" => ctx.notices.answer(
            method,
            params,
            |sid| Ok(ctx.bridge.session_get(sid)?.is_some()),
            |plugin, id, notice, session| ctx.bridge.push_plugin_notice(plugin, id, notice, session),
        ),
        "speech.partial" | "speech.failed" | "speech.status" => {
            ctx.speech.answer(method, params, || ctx.bridge.on_settings_changed())
        }
        "tools.register" => {
            let name = params["name"].as_str().context("`tools.register` requires `name`")?.trim();
            let description = params["description"].as_str().unwrap_or_default().to_owned();
            let input_schema =
                params.get("input_schema").cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            // `auto_allow`, `read_only`, `approval`, and `untrusted_output` come strictly from the
            // approved manifest (`icebow-plugin.json`), never from runtime self-grant parameters.
            let policy = ctx.declared_tool_policies.get(name).copied().unwrap_or_default();
            let spec: PluginToolSpec = ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).register_dynamic_tool(
                &ctx.plugin_id,
                name,
                description,
                input_schema,
                policy.read_only,
                policy.auto_allow,
                policy.approval,
                policy.untrusted_output,
            )?;
            ctx.bridge.on_tools_changed();
            Ok(json!({ "mcp_name": spec.mcp_name }))
        }
        "auth.list_accounts" => {
            let spec = resolve_authorized_auth_spec(ctx, params)?;
            let accounts = ctx.connectors.list_accounts_for_provider(&spec.provider);
            Ok(json!({ "accounts": accounts }))
        }
        "sessions.list" => Ok(json!({ "sessions": ctx.bridge.sessions_list()? })),
        "sessions.get" => {
            let id = params["session"].as_str().context("`sessions.get` requires `session`")?;
            Ok(json!({ "session": ctx.bridge.session_get(&SessionId(id.to_owned()))? }))
        }
        "sessions.last_reply" => {
            let id = params["session"].as_str().context("`sessions.last_reply` requires `session`")?;
            let turn = params["turn"].as_u64();
            Ok(json!({ "reply": ctx.bridge.session_last_reply(&SessionId(id.to_owned()), turn)? }))
        }
        "sessions.steps" => {
            let id = params["session"].as_str().context("`sessions.steps` requires `session`")?;
            let turn = params["turn"].as_u64();
            Ok(json!({ "turn": ctx.bridge.session_steps(&SessionId(id.to_owned()), turn)? }))
        }
        "projects.list" => Ok(json!({ "projects": ctx.bridge.all_projects() })),
        "agents.list" => Ok(ctx.bridge.all_agents()),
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
        "config.get" => Ok(json!({
            "config": ctx.storage.resolved_config(&ctx.config_schema),
            "project_config": ctx.storage.project_configs(),
            "owns_host": ctx.owns_host.load(Ordering::SeqCst),
        })),
        "secrets.get" => {
            let key = params["key"].as_str().context("`secrets.get` requires `key`")?.trim();
            if key.starts_with(super::super::manifest::INTERNAL_SECRET_PREFIX) || !ctx.allowed_secrets.contains(key) {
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
            let blocks =
                parse_card_blocks(&params["blocks"]).map_err(|why| anyhow::anyhow!("`sessions.post_card`: {why}."))?;
            if actions.is_empty() && blocks.iter().any(|block| block.field_id().is_some()) {
                bail!("`sessions.post_card` with fields requires an action to send them with.");
            }
            let card = Item::PluginCard {
                plugin: ctx.plugin_id.clone(),
                card_id: card_id.to_owned(),
                title: title.chars().take(200).collect(),
                subtitle,
                body,
                blocks,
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
            let model = params["model"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let effort = params["effort"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let strict_model = params["strict_model"].as_bool().unwrap_or(true);
            let origin_meta = sanitize_origin_meta(params.get("origin_meta"))?;
            take_wake(ctx, method)?;
            let req = PluginSessionCreate {
                prompt,
                folders: &folders,
                agent,
                model,
                effort,
                strict_model,
                origin_meta: origin_meta.as_ref(),
            };
            let created = ctx.bridge.session_create(&ctx.plugin_id, &req)?;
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
            let model = params["model"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let effort = params["effort"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let strict_model = params["strict_model"].as_bool().unwrap_or(true);
            let origin_meta = sanitize_origin_meta(params.get("origin_meta"))?;
            take_wake(ctx, method)?;
            let req = PluginSessionSend { prompt, model, effort, strict_model, origin_meta: origin_meta.as_ref() };
            let sent = ctx.bridge.session_send(&ctx.plugin_id, &SessionId(session_raw.to_owned()), &req)?;
            Ok(json!({ "session": sent.0 }))
        }
        "sessions.set_model" => {
            let session_raw = params["session"].as_str().context("`sessions.set_model` requires `session`")?.trim();
            if session_raw.is_empty() {
                bail!("`sessions.set_model` requires non-empty `session`.");
            }
            let model = params["model"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let effort = params["effort"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let reset = params["reset"].as_bool().unwrap_or(false);
            if !reset && model.is_none() && effort.is_none() {
                bail!("`sessions.set_model` requires `model`, `effort`, or `reset: true`.");
            }
            if ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).in_self_origin_hook() {
                bail!(
                    "Loop guard: plugin `{}` cannot call `sessions.set_model` while handling a self-origin hook event.",
                    ctx.plugin_id
                );
            }
            let req = PluginSessionSetModel { model, effort, reset };
            ctx.bridge.session_set_model(&ctx.plugin_id, &SessionId(session_raw.to_owned()), &req)
        }
        "sessions.reply_question" => {
            let session_raw =
                params["session"].as_str().context("`sessions.reply_question` requires `session`")?.trim();
            let text = params["text"]
                .as_str()
                .or_else(|| params["answer"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("`sessions.reply_question` requires non-empty `text`")?;
            if session_raw.is_empty() {
                bail!("`sessions.reply_question` requires non-empty `session`.");
            }
            if ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).in_self_origin_hook() {
                bail!(
                    "Loop guard: plugin `{}` cannot call `sessions.reply_question` while handling a self-origin hook event.",
                    ctx.plugin_id
                );
            }
            let answered =
                ctx.bridge.session_reply_question(&ctx.plugin_id, &SessionId(session_raw.to_owned()), text)?;
            Ok(json!({ "answered": answered }))
        }
        "triggers.schedule" => {
            let spec: ScheduleSpec = serde_json::from_value(params.clone()).context("invalid schedule spec")?;
            spec.validate(min_interval_secs())?;
            let now = now_unix_ms();
            let next_ms = spec.compute_next_ms(now).context("could not compute next schedule run")?;
            ctx.triggers.set(&ctx.plugin_id, &spec, next_ms)?;
            ctx.bridge.on_settings_changed();
            Ok(json!({ "id": spec.id, "next_run_ms": next_ms, "cadence": spec.cadence_label() }))
        }
        "triggers.cancel" => {
            let id = params["id"].as_str().context("`triggers.cancel` requires `id`")?.trim();
            let removed = ctx.triggers.cancel(&ctx.plugin_id, id)?;
            ctx.bridge.on_settings_changed();
            Ok(json!({ "removed": removed }))
        }
        "triggers.list" => {
            let rows = ctx.triggers.of(&ctx.plugin_id)?;
            let items: Vec<Value> = rows
                .into_iter()
                .map(|r| {
                    json!({
                        "id": r.id,
                        "declarative": r.declarative,
                        "next_run_ms": r.next_run_ms,
                        "last_run_ms": r.last_run_ms,
                        "last_status": r.last_status,
                    })
                })
                .collect();
            Ok(json!({ "schedules": items }))
        }
        "schedules.set" | "schedules.remove" | "schedules.list" | "schedules.start" => {
            let runs_here = ctx.bridge.schedules_run_here(&ctx.plugin_id);
            ctx.kept.answer(method, params, runs_here, |id| {
                take_wake(ctx, method)?;
                ctx.bridge.schedule_begin(id)
            })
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

const MAX_ORIGIN_META_BYTES: usize = 4 * 1024;

fn sanitize_origin_meta(raw: Option<&Value>) -> Result<Option<Value>> {
    let Some(val) = raw else { return Ok(None) };
    if val.is_null() {
        return Ok(None);
    }
    if !val.is_object() {
        bail!("`origin_meta` must be a JSON object.");
    }
    let encoded = serde_json::to_string(val).context("invalid `origin_meta` JSON")?;
    if encoded.len() > MAX_ORIGIN_META_BYTES {
        bail!("`origin_meta` exceeds the {MAX_ORIGIN_META_BYTES}-byte limit.");
    }
    Ok(Some(val.clone()))
}

pub(in crate::host::plugins) fn sanitize_plugin_link(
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

pub(in crate::host::plugins) fn sanitize_tray_url(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let authority_has_userinfo = trimmed
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|auth| auth.contains('@'));
    let allowed = !authority_has_userinfo
        && reqwest::Url::parse(trimmed).ok().is_some_and(|parsed| {
            parsed.username().is_empty()
                && parsed.password().is_none()
                && match parsed.scheme() {
                    "https" => parsed.host_str().is_some(),
                    "http" => matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
                    _ => false,
                }
        });
    if !allowed {
        bail!(
            "Plugin tray link `url` must use `https://` (or loopback `http://127.0.0.1` / `http://localhost`) without embedded credentials."
        );
    }
    Ok(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_that_is_too_long_tells_which_request_it_was() {
        let long = "x".repeat(20_000);
        let lines = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"audio.play\",\"params\":{{\"data\":\"{long}\"}}}}\n\
             {{\"id\":8,\"result\":\"{long}\"}}\n{{\"params\":\"{long}\",\"id\":9,\"method\":\"m\"}}\n{{}}\n"
        );
        let (mut reader, mut buf) = (BufReader::new(lines.as_bytes()), Vec::new());
        let mut told = Vec::new();
        while let Some(whole) = read_bounded_line(&mut reader, &mut buf, 10_000).await.unwrap() {
            assert!(whole || buf.len() <= OVERSIZED_HEAD);
            told.push((whole, cut_request_id(&buf)));
        }
        // The second is an answer, and the third says too late which it is.
        assert_eq!(told, [(false, Some(json!(7))), (false, None), (false, None), (true, None)]);
    }
}
