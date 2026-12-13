//! First-class two-way Rex messaging bridge over Alton's built-in Tailscale (`tsnet`).
//!
//! - **Alton → Rex:** dials each enabled Rex server's `wss://<rex-host>:<port>/api/control`
//!   endpoint directly through Alton's built-in `tsnet` sidecar (`alton-link`), negotiates
//!   `rex.control.v1`, and exposes `list`, `send`, and `read` for Alton agents and UI.
//! - **Rex → Alton:** registers Alton as a named Rex client (`label: "alton"`) advertising
//!   `alton.list_sessions`, `alton.message_session`, `alton.start_session`, and
//!   `alton.read_session` via `client.keymap`. Any shell, Lua script, or coding agent inside
//!   Rex can talk back to Alton with `rex -C alton do <action>` even when neither machine has
//!   the system Tailscale app installed.

mod client;
mod config;
mod hub;
mod query;
mod stream;
mod transport;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use alton_link::TsnetSupervisor;
use alton_proto::{
    ConsultSidecar, DEFAULT_REX_PORT, EmbeddedTailscaleState, Event, Item, JobShell, RexHostConfig, RexHostDetail,
    RexHostState, RexHostStatus, RexListSnapshot, RexPaneSnapshot, RexSessionInfo, Saying, SessionId, SessionState,
    SessionSummary, SidecarAccess, SidecarContextMode, TailscalePeer,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast, oneshot};

pub(crate) use self::client::alton_client_actions;
pub(crate) use self::hub::{
    BlockKey as RexBlockKey, HubEvent as RexHubEvent, RexStreamGuard, RexStreamHub, RexStreamSubscription,
};
use self::{
    client::{
        BlockEventCallback, HostsChangedCallback, ListChangedCallback, PerformHandler, RexBlockEvent,
        RexBlockEventKind, RexClient, RexPerformReply, RexPerformRequest,
    },
    config::{
        active_magic_dns_suffix, encode_terminal_input, format_inbound_rex_message, format_outbound_rex_reply,
        load_configs, make_rex_id, make_rex_id_among, save_configs, tail_lines,
    },
    hub::{BoxFuture, OpenedStream, RexChunkStream, RexStreamBackend},
    query::{fetch_rex_sessions, fetch_terminal_meta, resolve_rex_block},
    stream::{BoxedRexStream, REX_TERMINAL_SUBPROTOCOL, RexTerminalStream, decode_ticket},
    transport::{
        RexDataTarget, RexEndpoint, default_label_for_endpoint, dial_control, dial_data_hello, dial_data_resume,
        normalize_rex_endpoint_input, parse_rex_endpoint,
    },
};

/// Active live `rex.data.terminal.v1` stream for a watched Rex terminal block.
pub(crate) struct RexLiveStream {
    pub host_id: String,
    pub session_id: String,
    pub block_id: String,
    pub target: RexDataTarget,
    stream: RexTerminalStream<BoxedRexStream>,
}

impl RexLiveStream {
    pub(crate) fn channel_nonce(&self) -> u64 {
        self.stream.channel_nonce()
    }

    pub(crate) fn reconnect_token(&self) -> [u8; 16] {
        self.stream.reconnect_token()
    }

    pub(crate) fn bytes_received(&self) -> u64 {
        self.stream.bytes_received()
    }

    pub(crate) async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        self.stream.next_chunk().await
    }
}

struct LiveStreamAdapter(RexLiveStream);

impl RexChunkStream for LiveStreamAdapter {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>>> {
        Box::pin(async move { self.0.next_chunk().await })
    }

    fn bytes_received(&self) -> u64 {
        self.0.bytes_received()
    }

    fn reconnect_token(&self) -> [u8; 16] {
        self.0.reconnect_token()
    }
}

struct BridgeStreamBackend {
    bridge: Weak<RexBridge>,
}

impl BridgeStreamBackend {
    fn new(bridge: &Arc<RexBridge>) -> Arc<Self> {
        Arc::new(Self { bridge: Arc::downgrade(bridge) })
    }
}

impl RexStreamBackend for BridgeStreamBackend {
    fn open_stream(&self, key: RexBlockKey) -> BoxFuture<'static, Result<OpenedStream>> {
        let bridge = self.bridge.clone();
        Box::pin(async move {
            let Some(bridge) = bridge.upgrade() else {
                bail!("Rex bridge shut down");
            };
            let blk = (!key.2.is_empty()).then_some(key.2.as_str());
            let live = bridge.open_terminal_stream(&key.0, &key.1, blk).await?;
            Ok(OpenedStream {
                host_id: live.host_id.clone(),
                session_id: live.session_id.clone(),
                block_id: live.block_id.clone(),
                target: live.target.clone(),
                nonce: live.channel_nonce(),
                stream: Box::new(LiveStreamAdapter(live)),
            })
        })
    }

    fn resume_stream(
        &self,
        key: RexBlockKey,
        target: RexDataTarget,
        reconnect_token: [u8; 16],
        bytes_received: u64,
    ) -> BoxFuture<'static, Result<OpenedStream>> {
        let bridge = self.bridge.clone();
        Box::pin(async move {
            let Some(bridge) = bridge.upgrade() else {
                bail!("Rex bridge shut down");
            };
            let live = bridge
                .resume_terminal_stream(key.0, key.1, key.2, target, reconnect_token, bytes_received)
                .await?;
            Ok(OpenedStream {
                host_id: live.host_id.clone(),
                session_id: live.session_id.clone(),
                block_id: live.block_id.clone(),
                target: live.target.clone(),
                nonce: live.channel_nonce(),
                stream: Box::new(LiveStreamAdapter(live)),
            })
        })
    }

    fn read_vt_fallback(&self, key: RexBlockKey) -> BoxFuture<'static, Result<(RexBlockKey, Vec<u8>)>> {
        let bridge = self.bridge.clone();
        Box::pin(async move {
            let Some(bridge) = bridge.upgrade() else {
                bail!("Rex bridge shut down");
            };
            let blk = (!key.2.is_empty()).then_some(key.2.as_str());
            let (h_id, s_id, b_id, vt) = bridge.read_vt_fallback(&key.0, &key.1, blk).await?;
            Ok(((h_id, s_id, b_id), vt))
        })
    }

    fn resize(&self, key: &RexBlockKey, cols: u16, rows: u16) -> Result<()> {
        let Some(bridge) = self.bridge.upgrade() else {
            return Ok(());
        };
        bridge.resize(&key.0, &key.1, &key.2, cols, rows)
    }
}
use super::{ActiveErrand, Pairing, Pushes};
use crate::host::shared::{Change, Shared};

const REX_CLIENT_LABEL: &str = "alton";
const REX_RPC_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REX_WAIT_SECONDS: u64 = 25;
const DEFAULT_REX_WAIT_SESSION_SECONDS: u64 = 8;
const MAX_ALTON_TO_REX_WAIT_SECONDS: u64 = 90;
const MAX_REX_READ_LINES: usize = 1000;
const DEFAULT_REX_READ_LINES: usize = 120;
const REX_WAKE_WINDOW: Duration = Duration::from_secs(60);
const REX_WAKE_LIMIT_PER_MIN: usize = 12;
const REX_SUBMIT_PAUSE: Duration = Duration::from_millis(40);
const REX_WATCH_TTL: Duration = Duration::from_secs(15 * 60);
const REX_REPLY_BACK_TTL: Duration = Duration::from_secs(15 * 60);
const RECENT_OUTBOUND_TTL: Duration = Duration::from_secs(30 * 60);
const REX_WATCH_TAIL_LINES: usize = 80;
const REX_BLOCKED_PUSH_COOLDOWN: Duration = Duration::from_secs(10);
const REX_LIST_REFRESH_DEBOUNCE: Duration = Duration::from_millis(150);
const MAX_REX_SESSION_LABEL_CHARS: usize = 128;
const MAX_REX_NOTIFY_TITLE_CHARS: usize = 120;
const MAX_REX_NOTIFY_BODY_CHARS: usize = 400;
const MAX_HAND_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_HAND_FILENAME_CHARS: usize = 128;

#[derive(Debug, Clone)]
struct RexWatchOutcome {
    status: String,
    output: String,
}

struct BlockWatch {
    watch_id: u64,
    alton_session: Option<SessionId>,
    host_label: String,
    session_label: String,
    block_label: String,
    created_at: Instant,
    saw_working: bool,
    /// Suppresses premature parent `Done` phone pushes while Alton is waiting on this Rex pane.
    _errand: Option<ActiveErrand>,
    /// Synchronous inline waiter from `message_rex` / `start_rex` (`seconds > 0`).
    waiter: Option<oneshot::Sender<RexWatchOutcome>>,
    /// Whether to asynchronously wake `alton_session` if no synchronous waiter consumes the event.
    wake_on_done: bool,
}

#[derive(Debug, Clone)]
struct WatchContext {
    alton_session: Option<SessionId>,
    session_label: String,
    block_label: String,
}

/// Unified view of either a user-configured Rex host (`rex.json`) or a remote Rex host
/// auto-discovered from a connected Rex home server's `hosts.list` RPC.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostEntry {
    id: String,
    label: String,
    host: String,
    port: u16,
    endpoints: Vec<String>,
    enabled: bool,
    notify_blocked: bool,
    icon: Option<String>,
    discovered_from: Option<String>,
    parent_id: Option<String>,
    rex_entry_id: Option<String>,
    remote_host_id: Option<String>,
}

impl HostEntry {
    fn from_config(cfg: &RexHostConfig) -> Self {
        Self {
            id: cfg.id.clone(),
            label: cfg.label.clone(),
            host: cfg.host.clone(),
            port: cfg.port,
            endpoints: vec![cfg.host.clone()],
            enabled: cfg.enabled,
            notify_blocked: cfg.notify_blocked,
            icon: cfg.icon.clone(),
            discovered_from: None,
            parent_id: None,
            rex_entry_id: None,
            remote_host_id: None,
        }
    }

    fn matches(&self, query: &str) -> bool {
        self.id.eq_ignore_ascii_case(query)
            || self.label.eq_ignore_ascii_case(query)
            || self.host.eq_ignore_ascii_case(query)
            || self.host.split('.').next().is_some_and(|short| short.eq_ignore_ascii_case(query))
            || self.endpoints.iter().any(|ep| ep.eq_ignore_ascii_case(query))
    }

    fn parsed_endpoints(&self, magic_dns_suffix: Option<&str>) -> Vec<RexEndpoint> {
        self.endpoints
            .iter()
            .filter_map(|ep| parse_rex_endpoint(ep, self.port, magic_dns_suffix).ok())
            .collect()
    }

    fn can_dial(&self, tsnet_running: bool, magic_dns_suffix: Option<&str>) -> bool {
        if !self.enabled {
            return false;
        }
        let parsed = self.parsed_endpoints(magic_dns_suffix);
        if parsed.is_empty() {
            return tsnet_running;
        }
        parsed.iter().any(|ep| !ep.requires_tailscale() || tsnet_running)
    }
}

#[derive(Default)]
struct HostRuntime {
    state: RexHostState,
    client: Option<RexClient>,
    data_target: Option<RexDataTarget>,
    client_id: Option<String>,
    client_label: Option<String>,
    reconnect_token: Option<String>,
    session_count: usize,
    blocked_blocks: HashSet<(String, String)>,
    error: Option<String>,
    wake_times: VecDeque<Instant>,
}

/// Result returned when an inbound Rex action delivers a message or starts an Alton session.
pub(in crate::host) struct RexSessionDelivery {
    pub session: SessionId,
    pub turn: Option<u64>,
    pub held: Option<String>,
}

pub(in crate::host) type SessionSender = Arc<dyn Fn(&Saying, &str) -> Result<RexSessionDelivery> + Send + Sync>;
pub(in crate::host) type ConsultHandler = Arc<dyn Fn(&ConsultSidecar) -> Result<Value> + Send + Sync>;
pub(in crate::host) type HandedRefresher = Arc<dyn Fn(&SessionId) -> Result<()> + Send + Sync>;
pub(in crate::host) type ComputersProvider = Arc<dyn Fn() -> Value + Send + Sync>;

/// Remote job command forwarded from Rex (`alton.run_on_computer` / `alton.remote_job`) into `Errands`.
#[derive(Debug, Clone)]
pub(crate) enum RexJobRequest {
    Run {
        computer: String,
        command: String,
        summary: Option<String>,
        folder: Option<String>,
        shell: JobShell,
        session: Option<SessionId>,
        timeout_secs: u64,
        wait_secs: u64,
    },
    Wait {
        job: String,
        wait_secs: u64,
    },
    Stop {
        job: String,
    },
}

pub(crate) type RexJobRunner = Arc<
    dyn Fn(RexJobRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value>> + Send>> + Send + Sync,
>;

/// Manages persisted Rex server targets, their built-in `tsnet` control connections, outbound
/// Alton → Rex calls, and inbound Rex → Alton action requests.
pub(in crate::host) struct RexBridge {
    shared: Arc<Shared>,
    pairing: Arc<Pairing>,
    tsnet: Arc<TsnetSupervisor>,
    session_sender: std::sync::OnceLock<SessionSender>,
    consult_handler: std::sync::OnceLock<ConsultHandler>,
    handed_refresher: std::sync::OnceLock<HandedRefresher>,
    computers_provider: std::sync::OnceLock<ComputersProvider>,
    job_runner: std::sync::OnceLock<RexJobRunner>,
    pushes: std::sync::OnceLock<Weak<Pushes>>,
    configs: Mutex<Vec<RexHostConfig>>,
    discovered: Mutex<Vec<HostEntry>>,
    runtimes: Mutex<HashMap<String, HostRuntime>>,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    watches: Mutex<HashMap<(String, String, String), BlockWatch>>,
    watch_seq: AtomicU64,
    recent_outbound: Mutex<HashMap<(SessionId, String, String, String), Instant>>,
    blocked_pushed: Mutex<HashMap<(String, String, String), (Instant, String)>>,
    pane_events: broadcast::Sender<(String, String, String)>,
    stream_hub: std::sync::OnceLock<Arc<RexStreamHub>>,
    config_notify: Arc<Notify>,
    list_refresh: Arc<Notify>,
    allow_anonymous_requesters: bool,
}

impl RexBridge {
    pub(in crate::host) fn new(shared: Arc<Shared>, pairing: Arc<Pairing>, tsnet: Arc<TsnetSupervisor>) -> Arc<Self> {
        let configs = load_configs(shared.home());
        let mut runtimes = HashMap::new();
        for cfg in &configs {
            runtimes.insert(cfg.id.clone(), HostRuntime::default());
        }
        let (pane_events, _) = broadcast::channel(128);
        let bridge = Arc::new(Self {
            shared,
            pairing,
            tsnet,
            session_sender: std::sync::OnceLock::new(),
            consult_handler: std::sync::OnceLock::new(),
            handed_refresher: std::sync::OnceLock::new(),
            computers_provider: std::sync::OnceLock::new(),
            job_runner: std::sync::OnceLock::new(),
            pushes: std::sync::OnceLock::new(),
            configs: Mutex::new(configs),
            discovered: Mutex::new(Vec::new()),
            runtimes: Mutex::new(runtimes),
            tasks: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashMap::new()),
            watch_seq: AtomicU64::new(1),
            recent_outbound: Mutex::new(HashMap::new()),
            blocked_pushed: Mutex::new(HashMap::new()),
            pane_events,
            stream_hub: std::sync::OnceLock::new(),
            config_notify: Arc::new(Notify::new()),
            list_refresh: Arc::new(Notify::new()),
            allow_anonymous_requesters: false,
        });
        let _ = bridge.stream_hub.set(RexStreamHub::new(BridgeStreamBackend::new(&bridge)));
        bridge
    }

    pub(in crate::host) fn stream_hub(&self) -> Arc<RexStreamHub> {
        self.stream_hub.get().expect("RexStreamHub initialized in RexBridge::new").clone()
    }

    /// Resolves a host query (`id`, `label`, or MagicDNS host) plus `(session, block)` into the
    /// canonical key used by [`RexStreamHub`].
    pub(in crate::host) fn watch_key(&self, host: &str, session: &str, block: Option<&str>) -> RexBlockKey {
        (self.resolve_host_id(host), session.to_owned(), block.unwrap_or_default().to_owned())
    }

    fn resolve_host_id(&self, host_query: &str) -> String {
        let query = host_query.trim();
        if !query.is_empty()
            && let Some(entry) = self.find_host(query)
        {
            return entry.id;
        }
        query.to_owned()
    }

    /// Triggers a coalesced Rex session/pane list refresh broadcast to all connected Alton clients.
    pub(in crate::host) fn schedule_list_refresh(&self) {
        self.list_refresh.notify_one();
    }

    /// Subscribes to live `(host_id, session_id, block_id)` change notifications fired whenever a
    /// Rex pane emits a terminal event or receives input from Alton.
    pub(in crate::host) fn subscribe_pane_events(&self) -> broadcast::Receiver<(String, String, String)> {
        self.pane_events.subscribe()
    }

    pub(in crate::host) fn attach_session_sender(&self, sender: SessionSender) {
        let _ = self.session_sender.set(sender);
    }

    pub(in crate::host) fn attach_consult_handler(&self, handler: ConsultHandler) {
        let _ = self.consult_handler.set(handler);
    }

    pub(in crate::host) fn attach_handed_refresher(&self, refresher: HandedRefresher) {
        let _ = self.handed_refresher.set(refresher);
    }

    pub(in crate::host) fn attach_computers_provider(&self, provider: ComputersProvider) {
        let _ = self.computers_provider.set(provider);
    }

    pub(in crate::host) fn attach_job_runner(&self, runner: RexJobRunner) {
        let _ = self.job_runner.set(runner);
    }

    pub(in crate::host) fn attach_pushes(&self, pushes: &Arc<Pushes>) {
        let _ = self.pushes.set(Arc::downgrade(pushes));
    }

    /// Starts the background supervisor that reconciles configured Rex hosts whenever built-in
    /// Tailscale connects/disconnects or the Rex host list changes.
    pub(in crate::host) fn begin(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        handle.spawn(async move {
            let mut ts_rx = this.tsnet.watch_status();
            let mut last_running = false;
            loop {
                let status = ts_rx.borrow().clone();
                let running = status.enabled && status.state == EmbeddedTailscaleState::Running;
                if running != last_running {
                    last_running = running;
                    this.pairing.sync_allowed_tsnet_targets();
                }
                this.reconcile(running);
                tokio::select! {
                    changed = ts_rx.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    _ = this.config_notify.notified() => {}
                }
            }
        });

        // Coalesce Rex session/pane/label change events into a single fresh `RexListSnapshot`
        // broadcast so all connected Alton clients (desktop + mobile) stay in sync live.
        let refresh_this = self.clone();
        handle.spawn(async move {
            loop {
                refresh_this.list_refresh.notified().await;
                tokio::time::sleep(REX_LIST_REFRESH_DEBOUNCE).await;
                if let Ok(snap) = refresh_this.list_snapshot(None).await {
                    refresh_this.shared.tell(Change::RexList(Box::new(snap)));
                }
            }
        });
    }

    fn all_hosts(&self) -> Vec<HostEntry> {
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
        let discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<HostEntry> = configs.iter().map(HostEntry::from_config).collect();
        out.extend(discovered.iter().cloned());
        out
    }

    fn find_host(&self, query: &str) -> Option<HostEntry> {
        self.all_hosts().into_iter().find(|h| h.matches(query))
    }

    /// Returns canonical `<host>:<port>` targets for every enabled Tailscale Rex host (configured
    /// or discovered via `hosts.list`) so `Pairing` can push them into `alton-tsnet`'s SSRF dial
    /// allowlist alongside paired Alton peers.
    pub(in crate::host) fn allowed_tsnet_targets(&self) -> Vec<String> {
        let suffix = active_magic_dns_suffix(&self.tsnet.status());
        let mut out = Vec::new();
        for entry in self.all_hosts().into_iter().filter(|h| h.enabled) {
            for ep in entry.parsed_endpoints(suffix.as_deref()) {
                if let Some(target) = ep.tsnet_allowlist_target(suffix.as_deref())
                    && !out.iter().any(|existing| existing == &target)
                {
                    out.push(target);
                }
            }
        }
        out
    }

    /// Snapshot of all configured and discovered Rex hosts and their live bridge states (included
    /// in `HostSettings`).
    pub(in crate::host) fn statuses(&self) -> Vec<RexHostStatus> {
        let hosts = self.all_hosts();
        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        hosts
            .into_iter()
            .map(|entry| {
                let rt = runtimes.get(&entry.id);
                RexHostStatus {
                    id: entry.id,
                    label: entry.label,
                    host: entry.host,
                    port: entry.port,
                    enabled: entry.enabled,
                    notify_blocked: entry.notify_blocked,
                    state: rt.map_or(RexHostState::Disconnected, |r| r.state),
                    client_label: rt.and_then(|r| {
                        (r.state == RexHostState::Connected)
                            .then(|| r.client_label.clone().unwrap_or_else(|| REX_CLIENT_LABEL.to_owned()))
                    }),
                    client_id: rt.and_then(|r| r.client_id.clone()),
                    session_count: rt.map_or(0, |r| r.session_count),
                    blocked_count: rt.map_or(0, |r| r.blocked_blocks.len()),
                    error: rt.and_then(|r| r.error.clone()),
                    icon: entry.icon,
                    discovered_from: entry.discovered_from,
                }
            })
            .collect()
    }

    /// Adds or updates a Rex host configuration, persists `<ALTON_HOME>/rex.json`, updates the
    /// `tsnet` dial allowlist, and triggers immediate connection when reachable.
    pub(in crate::host) fn add_host(
        self: &Arc<Self>,
        label: Option<String>,
        raw_host: String,
        port: Option<u16>,
    ) -> Result<RexHostStatus> {
        if let Some(p) = port
            && p == 0
        {
            bail!("Rex port must be between 1 and 65535.");
        }
        let (host, parsed_port) = normalize_rex_endpoint_input(&raw_host)?;
        let port = port.or(parsed_port).unwrap_or(DEFAULT_REX_PORT);
        let default_label = default_label_for_endpoint(&host);
        let label =
            label.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).unwrap_or(default_label);

        let id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = configs.iter_mut().find(|c| c.host.eq_ignore_ascii_case(&host) && c.port == port) {
                existing.label = label;
                existing.enabled = true;
                let id = existing.id.clone();
                save_configs(self.shared.home(), &configs)?;
                id
            } else {
                let id = make_rex_id(&label, &configs);
                configs.push(RexHostConfig {
                    id: id.clone(),
                    label,
                    host,
                    port,
                    enabled: true,
                    notify_blocked: true,
                    icon: None,
                });
                save_configs(self.shared.home(), &configs)?;
                id
            }
        };

        self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).entry(id.clone()).or_default();
        self.pairing.sync_allowed_tsnet_targets();
        self.restart_host_task(&id);
        self.config_notify.notify_one();
        self.shared.tell(Change::Settings);

        self.statuses()
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| anyhow::anyhow!("Rex host `{id}` not found after saving"))
    }

    pub(in crate::host) fn remove_host(self: &Arc<Self>, id: &str) -> Result<()> {
        let id = id.trim();
        let removed_id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let found = configs
                .iter()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
                .map(|c| c.id.clone());
            if let Some(ref rid) = found {
                configs.retain(|c| &c.id != rid);
                save_configs(self.shared.home(), &configs)?;
            }
            found
        };
        let Some(removed_id) = removed_id else {
            bail!("Rex host `{id}` not found.");
        };
        self.stop_host_task(&removed_id);
        self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).remove(&removed_id);
        self.clear_discovered_for_parent(&removed_id);
        self.pairing.sync_allowed_tsnet_targets();
        self.config_notify.notify_one();
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();
        Ok(())
    }

    pub(in crate::host) fn set_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<RexHostStatus> {
        let (resolved_id, is_configured) = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cfg) = configs
                .iter_mut()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
            {
                cfg.enabled = enabled;
                let resolved_id = cfg.id.clone();
                save_configs(self.shared.home(), &configs)?;
                (resolved_id, true)
            } else {
                drop(configs);
                let mut discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry) = discovered.iter_mut().find(|h| h.matches(id)) else {
                    bail!("Rex host `{id}` not found.");
                };
                entry.enabled = enabled;
                (entry.id.clone(), false)
            }
        };

        if !enabled {
            self.stop_host_task(&resolved_id);
            if is_configured {
                self.clear_discovered_for_parent(&resolved_id);
            }
        }
        self.pairing.sync_allowed_tsnet_targets();
        self.config_notify.notify_one();
        self.shared.tell(Change::Settings);

        self.statuses()
            .into_iter()
            .find(|s| s.id == resolved_id)
            .ok_or_else(|| anyhow::anyhow!("Rex host `{resolved_id}` not found"))
    }

    pub(in crate::host) fn set_notify_blocked(
        self: &Arc<Self>,
        id: &str,
        notify_blocked: bool,
    ) -> Result<RexHostStatus> {
        let resolved_id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cfg) = configs
                .iter_mut()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
            {
                cfg.notify_blocked = notify_blocked;
                let resolved_id = cfg.id.clone();
                save_configs(self.shared.home(), &configs)?;
                resolved_id
            } else {
                drop(configs);
                let mut discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry) = discovered.iter_mut().find(|h| h.matches(id)) else {
                    bail!("Rex host `{id}` not found.");
                };
                entry.notify_blocked = notify_blocked;
                entry.id.clone()
            }
        };
        self.shared.tell(Change::Settings);

        self.statuses()
            .into_iter()
            .find(|s| s.id == resolved_id)
            .ok_or_else(|| anyhow::anyhow!("Rex host `{resolved_id}` not found"))
    }

    /// Queries peers currently visible on Alton's built-in Tailscale tailnet.
    pub(in crate::host) async fn tailnet_peers(&self) -> Result<Vec<TailscalePeer>> {
        let mut peers = self.tsnet.peers().await?;
        peers.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.hostname.cmp(&b.hostname)));
        Ok(peers)
    }

    /// Lists configured and discovered Rex hosts and, for every connected host, its live sessions
    /// and terminal blocks (including title, pwd, and OSC 7501 program status) as a typed
    /// [`RexListSnapshot`].
    pub(in crate::host) async fn list_snapshot(self: &Arc<Self>, host_filter: Option<&str>) -> Result<RexListSnapshot> {
        let filter = host_filter.map(str::trim).filter(|s| !s.is_empty());
        let hosts = self.all_hosts();
        let matched: Vec<HostEntry> =
            hosts.into_iter().filter(|entry| filter.is_none_or(|f| entry.matches(f))).collect();

        if let Some(f) = filter
            && matched.is_empty()
        {
            bail!("No configured Rex host matches `{f}`. Add it in Settings -> Network -> Rex.");
        }

        let mut hosts_out = Vec::with_capacity(matched.len());
        for entry in matched {
            let (status, client_opt) = {
                let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
                let rt = runtimes.get(&entry.id);
                let status = RexHostStatus {
                    id: entry.id.clone(),
                    label: entry.label.clone(),
                    host: entry.host.clone(),
                    port: entry.port,
                    enabled: entry.enabled,
                    notify_blocked: entry.notify_blocked,
                    state: rt.map_or(RexHostState::Disconnected, |r| r.state),
                    client_label: rt.and_then(|r| {
                        (r.state == RexHostState::Connected)
                            .then(|| r.client_label.clone().unwrap_or_else(|| REX_CLIENT_LABEL.to_owned()))
                    }),
                    client_id: rt.and_then(|r| r.client_id.clone()),
                    session_count: rt.map_or(0, |r| r.session_count),
                    blocked_count: rt.map_or(0, |r| r.blocked_blocks.len()),
                    error: rt.and_then(|r| r.error.clone()),
                    icon: entry.icon.clone(),
                    discovered_from: entry.discovered_from.clone(),
                };
                let client = rt.and_then(|r| r.client.clone());
                (status, client)
            };

            let mut sessions = Vec::new();
            let mut query_error = None;
            if let Some(client) = client_opt {
                match fetch_rex_sessions(&client).await {
                    Ok(list) => {
                        self.sync_blocked_from_sessions(&entry.id, &list);
                        sessions = list;
                    }
                    Err(err) => query_error = Some(err.to_string()),
                }
            }
            hosts_out.push(RexHostDetail {
                id: status.id,
                label: status.label,
                host: status.host,
                port: status.port,
                enabled: status.enabled,
                notify_blocked: status.notify_blocked,
                state: status.state,
                client_label: status.client_label,
                error: query_error.or(status.error),
                sessions,
                icon: status.icon,
                discovered_from: status.discovered_from,
            });
        }

        let sample_label =
            hosts_out.iter().find_map(|h| h.client_label.as_deref()).unwrap_or(REX_CLIENT_LABEL).to_owned();
        Ok(RexListSnapshot {
            hosts: hosts_out,
            rex_reply_hint: format!(
                "From any Rex pane, call `rex -C {sample_label} actions` or `rex -C {sample_label} do alton.message_session session=<id> message=... reply_back=true --json`."
            ),
        })
    }

    /// Lists configured Rex hosts and, for every connected host, its live sessions and terminal
    /// blocks (including title, pwd, and OSC 7501 program status).
    pub(in crate::host) async fn list(self: &Arc<Self>, host_filter: Option<&str>) -> Result<Value> {
        let snap = self.list_snapshot(host_filter).await?;
        Ok(serde_json::to_value(snap)?)
    }

    /// Sends text/instructions to a Rex terminal block, wrapping multiline prompts in bracketed
    /// paste when `submit` is true, optionally pressing Enter (`\r`), appending a reply hint for
    /// coding agents, arming an OSC 7501 auto-wake watch (with push suppression), and optionally
    /// waiting inline up to `wait_seconds` for completion.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) async fn send(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        message: &str,
        submit: bool,
        notify_on_done: bool,
        include_reply_hint: bool,
        from_session: Option<&SessionId>,
        wait_seconds: u64,
    ) -> Result<Value> {
        if message.is_empty() {
            bail!("message_rex needs a non-empty `message`.");
        }
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();
        let target = resolve_rex_block(&client, session, block).await?;

        let wire_text = if include_reply_hint && let Some(sid) = from_session {
            format!(
                "{message}\n(To reply back to Alton session {0}, run: rex -C {active_label} do alton.message_session session={0} message=\"...\" reply_back=true --json)",
                sid.0
            )
        } else {
            message.to_owned()
        };

        let wait_secs = wait_seconds.min(MAX_ALTON_TO_REX_WAIT_SECONDS);
        let want_async_watch = notify_on_done && submit && from_session.is_some();
        let want_watch = want_async_watch || wait_secs > 0;
        let watch_key = (cfg.id.clone(), target.session_id.clone(), target.block_id.clone());

        let armed = if want_watch {
            let (waiter_tx, waiter_rx) = if wait_secs > 0 {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let watch_id = self.arm_block_watch(
                cfg.id.clone(),
                cfg.label.clone(),
                target.session_id.clone(),
                target.session_label.clone(),
                target.block_id.clone(),
                target.block_label.clone(),
                from_session.cloned(),
                want_async_watch,
                waiter_tx,
            );
            Some((watch_id, waiter_rx))
        } else {
            None
        };

        let (bytes_written, submitted) =
            match write_terminal_message(&client, &target.session_id, &target.block_id, &wire_text, submit).await {
                Ok(written) => written,
                Err(err) => {
                    if let Some((watch_id, _)) = armed {
                        self.disarm_block_watch(&watch_key, watch_id);
                    }
                    return Err(err);
                }
            };

        if let Some(sid) = from_session {
            self.record_outbound_send(sid, &cfg.id, &target.session_id, &target.block_id);
        }

        let _ = self.pane_events.send(watch_key.clone());

        let mut watching_status = want_async_watch;
        let mut out = json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": target.session_id,
            "session_label": target.session_label,
            "block_id": target.block_id,
            "block_label": target.block_label,
            "bytes_written": bytes_written,
            "submitted": submitted,
            "watching_status": watching_status,
            "client_label": active_label,
        });

        if let Some((watch_id, Some(waiter_rx))) = armed {
            let waited =
                self.await_block_watch(&client, &watch_key, watch_id, waiter_rx, wait_secs, want_async_watch).await;
            watching_status = waited.watching_status;
            out["watching_status"] = json!(watching_status);
            out["completed"] = json!(waited.completed);
            out["waiting"] = json!(waited.waiting);
            if let Some(status) = waited.status {
                out["status"] = json!(status);
            }
            if let Some(output) = waited.output {
                out["output"] = json!(output);
            }
        }

        Ok(out)
    }

    /// Creates a new Rex session with one terminal block (`com.superlogical.terminal.shell`),
    /// optionally labeled, started in `cwd`, and running an initial `command`. When invoked from
    /// an Alton session, sets `ALTON_SESSION`/`ALTON_REX_CLIENT` (plus `ALTON_REPLY_HINT` when
    /// `include_reply_hint` is true), optionally arms an OSC 7501 auto-wake watch (with push
    /// suppression), and optionally waits inline up to `wait_seconds` for completion.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) async fn start(
        self: &Arc<Self>,
        host: &str,
        label: Option<&str>,
        cwd: Option<&str>,
        command: Option<&str>,
        notify_on_done: bool,
        include_reply_hint: bool,
        from_session: Option<&SessionId>,
        wait_seconds: u64,
    ) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();
        let reply_hint = if include_reply_hint && let Some(sid) = from_session {
            Some(format!(
                "rex -C {active_label} do alton.message_session session={} message=\"...\" reply_back=true --json",
                sid.0
            ))
        } else {
            None
        };

        let clean_label = label.map(str::trim).filter(|s| !s.is_empty());
        let clean_cwd = cwd.map(str::trim).filter(|s| !s.is_empty());
        let clean_cmd = command.map(str::trim).filter(|s| !s.is_empty());

        let mut options = serde_json::Map::new();
        if let Some(dir) = clean_cwd {
            options.insert("cwd".to_owned(), json!(dir));
        }
        if let Some(cmd) = clean_cmd {
            let input = if cmd.ends_with('\r') || cmd.ends_with('\n') { cmd.to_owned() } else { format!("{cmd}\r") };
            options.insert("initial_input".to_owned(), json!(input));
        }
        if let Some(sid) = from_session {
            let mut env = serde_json::Map::new();
            env.insert("ALTON_SESSION".to_owned(), json!(sid.0));
            env.insert("ALTON_REX_CLIENT".to_owned(), json!(active_label));
            if let Some(ref hint) = reply_hint {
                env.insert("ALTON_REPLY_HINT".to_owned(), json!(hint));
            }
            options.insert("env".to_owned(), Value::Object(env));
        }

        let mut block = serde_json::Map::new();
        block.insert("flavor".to_owned(), json!("com.superlogical.terminal.shell"));
        if let Some(lbl) = clean_label {
            block.insert("label".to_owned(), json!(lbl));
        }
        if !options.is_empty() {
            block.insert("options".to_owned(), Value::Object(options));
        }

        let mut payload = serde_json::Map::new();
        if let Some(lbl) = clean_label {
            payload.insert("label".to_owned(), json!(lbl));
        }
        payload.insert(
            "initial_windows".to_owned(),
            json!([{
                "window_label": "main",
                "layout": { "block": Value::Object(block) }
            }]),
        );

        let created = client
            .call("session.create", Value::Object(payload), REX_RPC_TIMEOUT)
            .await
            .context("create Rex session")?;
        let session_id = created["session_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex session.create returned no session_id"))?
            .to_owned();
        let block_id = created["initial_windows"]
            .as_array()
            .and_then(|wins| wins.first())
            .and_then(|w| w["block_ids"].as_array())
            .and_then(|ids| ids.first())
            .and_then(|id| id.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex session.create returned no terminal block_id"))?
            .to_owned();

        let session_label = if let Some(lbl) = clean_label {
            lbl.to_owned()
        } else {
            client
                .call("session.list", json!({}), Duration::from_secs(3))
                .await
                .ok()
                .and_then(|list| {
                    list["sessions"]
                        .as_array()?
                        .iter()
                        .find(|s| s["session_id"].as_str() == Some(session_id.as_str()))
                        .and_then(|s| s["label"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| session_id.clone())
        };
        let block_label = clean_label.unwrap_or_default().to_owned();

        let wait_secs = wait_seconds.min(MAX_ALTON_TO_REX_WAIT_SECONDS);
        let want_async_watch = notify_on_done && from_session.is_some();
        let want_watch = want_async_watch || wait_secs > 0;
        let watch_key = (cfg.id.clone(), session_id.clone(), block_id.clone());

        let armed = if want_watch {
            let (waiter_tx, waiter_rx) = if wait_secs > 0 {
                let (tx, rx) = oneshot::channel();
                (Some(tx), Some(rx))
            } else {
                (None, None)
            };
            let watch_id = self.arm_block_watch(
                cfg.id.clone(),
                cfg.label.clone(),
                session_id.clone(),
                session_label.clone(),
                block_id.clone(),
                block_label.clone(),
                from_session.cloned(),
                want_async_watch,
                waiter_tx,
            );
            Some((watch_id, waiter_rx))
        } else {
            None
        };

        let _ = self.pane_events.send(watch_key.clone());
        self.schedule_list_refresh();

        let mut watching_status = want_async_watch;
        let mut out = json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": session_id,
            "session_label": session_label,
            "block_id": block_id,
            "block_label": block_label,
            "watching_status": watching_status,
            "client_label": active_label,
            "reply_hint": reply_hint,
        });

        if let Some((watch_id, Some(waiter_rx))) = armed {
            let waited =
                self.await_block_watch(&client, &watch_key, watch_id, waiter_rx, wait_secs, want_async_watch).await;
            watching_status = waited.watching_status;
            out["watching_status"] = json!(watching_status);
            out["completed"] = json!(waited.completed);
            out["waiting"] = json!(waited.waiting);
            if let Some(status) = waited.status {
                out["status"] = json!(status);
            }
            if let Some(output) = waited.output {
                out["output"] = json!(output);
            }
        }

        Ok(out)
    }

    /// Creates a new shell terminal block inside an existing Rex session (via `session.new_split`,
    /// falling back to `session.new_window` when the anchor block is unavailable).
    pub(in crate::host) async fn add_pane(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        anchor_block: Option<&str>,
        cwd: Option<&str>,
    ) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();

        let mut block = serde_json::Map::new();
        block.insert("flavor".to_owned(), json!("com.superlogical.terminal.shell"));
        if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            block.insert("options".to_owned(), json!({ "cwd": dir }));
        }
        let layout = json!({ "block": Value::Object(block) });

        let mut split_req = serde_json::Map::new();
        split_req.insert("session_id".to_owned(), json!(session));
        if let Some(anchor) = anchor_block.map(str::trim).filter(|s| !s.is_empty()) {
            split_req.insert("anchor_id".to_owned(), json!(anchor));
        }
        split_req.insert("direction".to_owned(), json!("horizontal"));
        split_req.insert("side".to_owned(), json!("after"));
        split_req.insert("layout".to_owned(), layout.clone());
        split_req.insert("focus".to_owned(), json!(true));

        let resp = match client.call("session.new_split", Value::Object(split_req), REX_RPC_TIMEOUT).await {
            Ok(val) => val,
            Err(_) => client
                .call(
                    "session.new_window",
                    json!({
                        "session_id": session,
                        "layout": layout,
                        "focus": true,
                    }),
                    REX_RPC_TIMEOUT,
                )
                .await
                .context("create new Rex pane")?,
        };

        let block_id = resp["block_ids"]
            .as_array()
            .and_then(|ids| ids.first())
            .and_then(|id| id.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex returned no block_id for new pane"))?
            .to_owned();

        let session_label = client
            .call("session.list", json!({}), Duration::from_secs(3))
            .await
            .ok()
            .and_then(|list| {
                list["sessions"]
                    .as_array()?
                    .iter()
                    .find(|s| s["session_id"].as_str() == Some(session))
                    .and_then(|s| s["label"].as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| session.to_owned());

        let _ = self.pane_events.send((cfg.id.clone(), session.to_owned(), block_id.clone()));
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": session,
            "session_label": session_label,
            "block_id": block_id,
            "block_label": "",
            "watching_status": false,
            "client_label": active_label,
        }))
    }

    /// Closes a terminal block inside a Rex session (`block.close`).
    pub(in crate::host) async fn close_pane(self: &Arc<Self>, host: &str, session: &str, block: &str) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        client
            .call(
                "block.close",
                json!({
                    "session_id": session,
                    "block_id": block,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("close Rex pane")?;

        let removed_blocked = {
            let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            runtimes
                .get_mut(&cfg.id)
                .is_some_and(|rt| rt.blocked_blocks.remove(&(session.to_owned(), block.to_owned())))
        };
        if removed_blocked {
            self.shared.tell(Change::Settings);
        }
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "session_id": session,
            "block_id": block,
        }))
    }

    /// Renames a Rex session via `session.set_label`. An empty label clears the custom name so
    /// the Rex server assigns its default generated name.
    pub(in crate::host) async fn rename_session(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        label: &str,
    ) -> Result<Value> {
        let trimmed = label.trim();
        if trimmed.chars().count() > MAX_REX_SESSION_LABEL_CHARS {
            bail!("Rex session name must be {MAX_REX_SESSION_LABEL_CHARS} characters or fewer.");
        }
        if trimmed.chars().any(char::is_control) {
            bail!("Rex session name cannot contain control characters.");
        }
        let (cfg, client) = self.connected_client(host)?;
        client
            .call(
                "session.set_label",
                json!({
                    "session_id": session,
                    "label": trimmed,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("rename Rex session")?;
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "session_id": session,
            "label": trimmed,
        }))
    }

    /// Reads screen/scrollback text plus live metadata (title, pwd, OSC 7501 status) from a Rex
    /// terminal block as a typed [`RexPaneSnapshot`].
    pub(in crate::host) async fn read_snapshot(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
    ) -> Result<RexPaneSnapshot> {
        let (cfg, client) = self.connected_client(host)?;
        let target = resolve_rex_block(&client, session, block).await?;
        let max_lines = lines.unwrap_or(DEFAULT_REX_READ_LINES).clamp(1, MAX_REX_READ_LINES);

        let fmt_resp = client
            .call(
                "com.superlogical.terminal.format",
                json!({
                    "session_id": target.session_id,
                    "block_id": target.block_id,
                    "args": {
                        "format": "text",
                        "trim": true,
                        "unwrap": true,
                    },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("read Rex terminal output")?;

        let raw_text = fmt_resp["content"].as_str().unwrap_or_default();
        let tail = tail_lines(raw_text, max_lines);

        let (title, pwd, program_state, program_kind, program_detail) =
            fetch_terminal_meta(&client, &target.session_id, &target.block_id).await;

        Ok(RexPaneSnapshot {
            host_id: cfg.id,
            host: cfg.label,
            session_id: target.session_id,
            session_label: target.session_label,
            block_id: target.block_id,
            block_label: target.block_label,
            title,
            pwd,
            program_state,
            program_kind,
            program_detail,
            output: tail,
        })
    }

    /// Reads screen/scrollback text plus live metadata (title, pwd, OSC 7501 status) from a Rex
    /// terminal block.
    pub(in crate::host) async fn read(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
    ) -> Result<Value> {
        let snap = self.read_snapshot(host, session, block, lines).await?;
        Ok(serde_json::to_value(snap)?)
    }

    /// Writes raw interactive keystrokes/bytes straight to a Rex terminal block without a
    /// `session.list` lookup, enqueueing in strict FIFO order on the live control WebSocket.
    pub(in crate::host) fn write_raw(&self, host: &str, session_id: &str, block_id: &str, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let (cfg, client) = self.connected_client(host)?;
        let text = String::from_utf8_lossy(data);
        client.fire(
            "com.superlogical.terminal.write",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "args": { "data": text },
            }),
        )?;
        let _ = self.pane_events.send((cfg.id, session_id.to_owned(), block_id.to_owned()));
        Ok(())
    }

    /// Requests a new column/row size for a Rex terminal block on the live control WebSocket and
    /// records the owning watcher on [`RexStreamHub`] so departing watchers auto-fit whoever stays.
    pub(in crate::host) fn resize_from(
        &self,
        host: &str,
        session_id: &str,
        block_id: &str,
        cols: u16,
        rows: u16,
        watcher_id: Option<u64>,
    ) -> Result<()> {
        if cols == 0 || rows == 0 {
            return Ok(());
        }
        self.resize(host, session_id, block_id, cols, rows)?;
        let key = self.watch_key(host, session_id, Some(block_id));
        self.stream_hub().record_resize(&key, watcher_id, (cols, rows));
        Ok(())
    }

    /// Requests a new column/row size for a Rex terminal block on the live control WebSocket.
    pub(in crate::host) fn resize(
        &self,
        host: &str,
        session_id: &str,
        block_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<()> {
        if cols == 0 || rows == 0 {
            return Ok(());
        }
        let (cfg, client) = self.connected_client(host)?;
        client.fire(
            "com.superlogical.terminal.resize",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "args": {
                    "columns": cols,
                    "rows": rows,
                },
            }),
        )?;
        let _ = self.pane_events.send((cfg.id, session_id.to_owned(), block_id.to_owned()));
        Ok(())
    }

    /// Opens a real-time `rex.data.terminal.v1` binary stream (`/api/data`) for one Rex terminal block.
    pub(in crate::host) async fn open_terminal_stream(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
    ) -> Result<RexLiveStream> {
        let (entry, client, data_target) = self.connected_client_with_target(host)?;
        let (session_id, block_id) = match block {
            Some(blk) if session.starts_with("session:") && blk.starts_with("block:") => {
                (session.to_owned(), blk.to_owned())
            }
            _ => {
                let target = resolve_rex_block(&client, session, block).await?;
                (target.session_id, target.block_id)
            }
        };

        // `data.connect` requires an explicit session attachment (`session.attach_all` alone is not enough).
        let _ = client.call("session.attach", json!({ "session_id": session_id }), Duration::from_secs(5)).await;

        let ticket_resp = client
            .call(
                "data.connect",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "data_ref_id": "terminal",
                    "subprotocol": REX_TERMINAL_SUBPROTOCOL,
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("request Rex terminal data ticket")?;
        let ticket_str = ticket_resp["ticket"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Rex data.connect returned no ticket"))?;
        let ticket = decode_ticket(ticket_str)?;

        let stream = dial_data_hello(&self.tsnet, &data_target, ticket).await?;
        Ok(RexLiveStream { host_id: entry.id, session_id, block_id, target: data_target, stream })
    }

    /// Resumes a previously dropped `rex.data.terminal.v1` data stream from `bytes_received`.
    pub(in crate::host) async fn resume_terminal_stream(
        self: &Arc<Self>,
        host_id: String,
        session_id: String,
        block_id: String,
        target: RexDataTarget,
        reconnect_token: [u8; 16],
        bytes_received: u64,
    ) -> Result<RexLiveStream> {
        let stream = dial_data_resume(&self.tsnet, &target, reconnect_token, bytes_received).await?;
        Ok(RexLiveStream { host_id, session_id, block_id, target, stream })
    }

    /// Fallback snapshot formatted with VT escape sequences (`format: "vt"`) when `/api/data` is unavailable.
    pub(in crate::host) async fn read_vt_fallback(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
    ) -> Result<(String, String, String, Vec<u8>)> {
        let (cfg, client) = self.connected_client(host)?;
        let target = resolve_rex_block(&client, session, block).await?;
        let resp = client
            .call(
                "com.superlogical.terminal.format",
                json!({
                    "session_id": target.session_id,
                    "block_id": target.block_id,
                    "args": {
                        "format": "vt",
                        "trim": false,
                        "unwrap": false,
                    },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("read Rex terminal VT snapshot")?;
        let content = resp["content"].as_str().unwrap_or_default().as_bytes().to_vec();
        Ok((cfg.id, target.session_id, target.block_id, content))
    }

    fn connected_client(&self, host_query: &str) -> Result<(HostEntry, RexClient)> {
        let (entry, client, _) = self.connected_client_with_target(host_query)?;
        Ok((entry, client))
    }

    fn connected_client_with_target(&self, host_query: &str) -> Result<(HostEntry, RexClient, RexDataTarget)> {
        let query = host_query.trim();
        let hosts = self.all_hosts();
        let entry = if query.is_empty() {
            let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            let connected: Vec<HostEntry> =
                hosts.iter().filter(|h| runtimes.get(&h.id).is_some_and(|r| r.client.is_some())).cloned().collect();
            match connected.len() {
                1 => connected.into_iter().next().unwrap(),
                0 => bail!("No Rex server is currently connected. Configure one in Settings -> Network -> Rex."),
                _ => bail!("Multiple Rex servers are connected; specify `host` (from list_rex)."),
            }
        } else {
            hosts.into_iter().find(|h| h.matches(query)).ok_or_else(|| {
                anyhow::anyhow!("Unknown Rex host `{query}`. Call list_rex to see connected Rex hosts.")
            })?
        };

        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.get(&entry.id);
        let Some(client) = rt.and_then(|r| r.client.clone()) else {
            let why = rt.and_then(|r| r.error.as_deref()).unwrap_or("not connected yet");
            bail!("Rex host `{}` ({}) is not connected: {why}", entry.label, entry.host);
        };
        let Some(data_target) = rt.and_then(|r| r.data_target.clone()) else {
            bail!("Rex host `{}` ({}) has no active transport target", entry.label, entry.host);
        };
        Ok((entry, client, data_target))
    }

    fn reconcile(self: &Arc<Self>, tsnet_running: bool) {
        let suffix = active_magic_dns_suffix(&self.tsnet.status());
        let hosts = self.all_hosts();
        let desired_ids: std::collections::HashSet<String> = hosts
            .iter()
            .filter(|h| h.can_dial(tsnet_running, suffix.as_deref()))
            .map(|h| h.id.clone())
            .collect();

        // Stop tasks that are no longer desired.
        let to_stop: Vec<String> = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            tasks.keys().filter(|id| !desired_ids.contains(*id)).cloned().collect()
        };
        for id in to_stop {
            self.stop_host_task(&id);
        }

        // Start supervisor tasks for newly desired hosts.
        for entry in hosts {
            if !desired_ids.contains(&entry.id) {
                continue;
            }
            let already_running = {
                let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
                tasks.get(&entry.id).is_some_and(|h| !h.is_finished())
            };
            if !already_running {
                self.spawn_host_task(entry);
            }
        }
    }

    fn restart_host_task(self: &Arc<Self>, id: &str) {
        self.stop_host_task(id);
        let st = self.tsnet.status();
        let ts_running = st.enabled && st.state == EmbeddedTailscaleState::Running;
        let suffix = active_magic_dns_suffix(&st);
        let entry = self.all_hosts().into_iter().find(|h| h.id == id);
        if let Some(entry) = entry.filter(|h| h.can_dial(ts_running, suffix.as_deref())) {
            self.spawn_host_task(entry);
        }
    }

    fn stop_host_task(&self, id: &str) {
        if let Some(handle) = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
            handle.abort();
        }
        self.clear_watches_for_host(id);
        let mut changed = false;
        if let Some(rt) = self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get_mut(id) {
            if let Some(client) = rt.client.take() {
                client.close();
            }
            rt.data_target = None;
            if rt.state != RexHostState::Disconnected
                || rt.error.is_some()
                || rt.session_count != 0
                || !rt.blocked_blocks.is_empty()
            {
                rt.state = RexHostState::Disconnected;
                rt.client_id = None;
                rt.session_count = 0;
                rt.blocked_blocks.clear();
                rt.error = None;
                changed = true;
            }
        }
        if changed {
            self.shared.tell(Change::Settings);
            self.schedule_list_refresh();
        }
    }

    fn clear_discovered_for_parent(&self, parent_id: &str) {
        let removed_ids: Vec<String> = {
            let mut discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> =
                discovered.iter().filter(|h| h.parent_id.as_deref() == Some(parent_id)).map(|h| h.id.clone()).collect();
            discovered.retain(|h| h.parent_id.as_deref() != Some(parent_id));
            ids
        };
        for child_id in removed_ids {
            self.stop_host_task(&child_id);
            self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).remove(&child_id);
        }
    }

    /// Queries `hosts.list` on a connected configured Rex server and reconciles its remote hosts
    /// (such as cloud machines added via SSH or Tailscale in Rex) as live Alton Rex targets.
    async fn sync_discovered_hosts(
        self: &Arc<Self>,
        parent_id: &str,
        parent_label: &str,
        welcome_server_host_id: Option<String>,
        client: &RexClient,
    ) {
        let Ok(resp) = client.call("hosts.list", json!({}), REX_RPC_TIMEOUT).await else {
            return;
        };
        let self_host_id = match welcome_server_host_id {
            Some(id) => Some(id),
            None => client
                .call("server.status", json!({}), Duration::from_secs(3))
                .await
                .ok()
                .and_then(|v| v["host_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned)),
        };

        let raw_hosts = resp["hosts"].as_array().cloned().unwrap_or_default();
        self.apply_discovered_hosts(parent_id, parent_label, self_host_id.as_deref(), &raw_hosts);
    }

    fn apply_discovered_hosts(
        self: &Arc<Self>,
        parent_id: &str,
        parent_label: &str,
        parent_server_host_id: Option<&str>,
        raw_hosts: &[Value],
    ) {
        let configured = self.configs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let (to_stop, to_restart, changed) = {
            let mut discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
            let prev_children: Vec<HostEntry> =
                discovered.iter().filter(|h| h.parent_id.as_deref() == Some(parent_id)).cloned().collect();
            let mut other_children: Vec<HostEntry> =
                discovered.iter().filter(|h| h.parent_id.as_deref() != Some(parent_id)).cloned().collect();

            let mut used_ids: Vec<String> = configured.iter().map(|c| c.id.clone()).collect();
            used_ids.extend(other_children.iter().map(|h| h.id.clone()));

            let mut next_children: Vec<HostEntry> = Vec::new();
            let mut to_restart: Vec<String> = Vec::new();

            for item in raw_hosts {
                let label = item["label"].as_str().map(str::trim).unwrap_or_default();
                let endpoints: Vec<String> = item["endpoints"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned))
                    .collect();
                if label.is_empty() || endpoints.is_empty() {
                    continue;
                }
                let rex_entry_id = item["id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let remote_host_id = item["host_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
                let icon = item["icon"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);

                // Skip entries referring to the parent Rex server itself.
                if let (Some(self_id), Some(rem_id)) = (parent_server_host_id, remote_host_id.as_deref())
                    && self_id == rem_id
                {
                    continue;
                }
                // Skip entries already configured manually in rex.json.
                let already_configured = configured.iter().any(|c| {
                    c.label.eq_ignore_ascii_case(label)
                        || endpoints.iter().any(|ep| {
                            ep.eq_ignore_ascii_case(&c.host)
                                || parse_rex_endpoint(ep, DEFAULT_REX_PORT, None).ok().is_some_and(|parsed| {
                                    parse_rex_endpoint(&c.host, c.port, None).ok() == Some(parsed)
                                })
                        })
                });
                if already_configured {
                    continue;
                }
                // Skip duplicates already discovered from another configured Rex home server.
                let already_other = other_children.iter().any(|h| {
                    h.label.eq_ignore_ascii_case(label)
                        || (remote_host_id.is_some() && h.remote_host_id == remote_host_id)
                });
                if already_other {
                    continue;
                }

                let existing = prev_children.iter().find(|h| {
                    (rex_entry_id.is_some() && h.rex_entry_id == rex_entry_id) || h.label.eq_ignore_ascii_case(label)
                });

                let (id, enabled, notify_blocked, endpoints_changed) = match existing {
                    Some(prev) => {
                        let ep_changed = prev.endpoints != endpoints;
                        (prev.id.clone(), prev.enabled, prev.notify_blocked, ep_changed)
                    }
                    None => (make_rex_id_among(label, &used_ids), true, true, false),
                };
                used_ids.push(id.clone());
                if endpoints_changed {
                    to_restart.push(id.clone());
                }

                next_children.push(HostEntry {
                    id,
                    label: label.to_owned(),
                    host: endpoints[0].clone(),
                    port: DEFAULT_REX_PORT,
                    endpoints,
                    enabled,
                    notify_blocked,
                    icon,
                    discovered_from: Some(parent_label.to_owned()),
                    parent_id: Some(parent_id.to_owned()),
                    rex_entry_id,
                    remote_host_id,
                });
            }

            let next_ids: HashSet<&str> = next_children.iter().map(|h| h.id.as_str()).collect();
            let to_stop: Vec<String> =
                prev_children.iter().filter(|h| !next_ids.contains(h.id.as_str())).map(|h| h.id.clone()).collect();
            let changed = prev_children != next_children;
            other_children.extend(next_children);
            *discovered = other_children;
            (to_stop, to_restart, changed)
        };

        for id in to_stop {
            self.stop_host_task(&id);
            self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        }
        if changed || !to_restart.is_empty() {
            {
                let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
                for entry in self.discovered.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                    runtimes.entry(entry.id.clone()).or_default();
                }
            }
            self.pairing.sync_allowed_tsnet_targets();
            for id in to_restart {
                self.restart_host_task(&id);
            }
            self.config_notify.notify_one();
            self.shared.tell(Change::Settings);
            self.schedule_list_refresh();
        }
    }

    fn spawn_host_task(self: &Arc<Self>, entry: HostEntry) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        let host_id = entry.id.clone();
        let is_configured = entry.parent_id.is_none();
        let task = handle.spawn(async move {
            let mut backoff = Duration::from_secs(2);
            loop {
                let ts_status = this.tsnet.status();
                let ts_running = ts_status.enabled && ts_status.state == EmbeddedTailscaleState::Running;
                let suffix = active_magic_dns_suffix(&ts_status);

                let candidates: Vec<RexEndpoint> = entry
                    .endpoints
                    .iter()
                    .filter_map(|raw| parse_rex_endpoint(raw, entry.port, suffix.as_deref()).ok())
                    .filter(|ep| {
                        if ep.requires_tailscale() && !ts_running {
                            return false;
                        }
                        if let RexEndpoint::Unix { path } = ep
                            && !path.exists()
                            && entry.endpoints.len() > 1
                        {
                            return false;
                        }
                        true
                    })
                    .collect();

                if candidates.is_empty() {
                    this.set_host_state(
                        &entry.id,
                        RexHostState::Error,
                        None,
                        None,
                        None,
                        Some("No reachable Rex endpoint available.".to_owned()),
                    );
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    continue;
                }

                this.set_host_state(&entry.id, RexHostState::Connecting, None, None, None, None);

                let prev_token = this
                    .runtimes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&entry.id)
                    .and_then(|r| r.reconnect_token.clone());

                let mut connected = None;
                let mut last_err = None;
                for ep in &candidates {
                    let on_perform = this.make_perform_handler(entry.id.clone(), entry.label.clone());
                    let on_block_event = this.make_block_event_handler(entry.id.clone());
                    let on_list_changed: ListChangedCallback = {
                        let bridge = this.clone();
                        Arc::new(move || bridge.schedule_list_refresh())
                    };
                    let on_hosts_changed: Option<HostsChangedCallback> = is_configured.then(|| {
                        let bridge = this.clone();
                        let pid = entry.id.clone();
                        let plabel = entry.label.clone();
                        Arc::new(move || {
                            let bridge = bridge.clone();
                            let pid = pid.clone();
                            let plabel = plabel.clone();
                            tokio::spawn(async move {
                                let client = bridge
                                    .runtimes
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get(&pid)
                                    .and_then(|r| r.client.clone());
                                if let Some(c) = client {
                                    let self_id = c.welcome().server_host_id.clone();
                                    bridge.sync_discovered_hosts(&pid, &plabel, self_id, &c).await;
                                }
                            });
                        }) as HostsChangedCallback
                    });
                    let fallback_label = machine_client_label();
                    let on_sessions = {
                        let bridge = this.clone();
                        let id = entry.id.clone();
                        Arc::new(move |count: usize| {
                            let mut changed = false;
                            if let Some(rt) = bridge.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&id)
                                && rt.session_count != count
                            {
                                rt.session_count = count;
                                changed = true;
                            }
                            if changed {
                                bridge.shared.tell(Change::Settings);
                            }
                        })
                    };

                    match dial_control(
                        &this.tsnet,
                        ep,
                        suffix.as_deref(),
                        REX_CLIENT_LABEL,
                        &fallback_label,
                        prev_token.as_deref(),
                        on_perform,
                        Some(on_sessions),
                        Some(on_block_event),
                        Some(on_list_changed),
                        on_hosts_changed,
                    )
                    .await
                    {
                        Ok(res) => {
                            connected = Some(res);
                            break;
                        }
                        Err(err) => {
                            last_err = Some(format!("{err:#}"));
                        }
                    }
                }

                match connected {
                    Some((client, io_task, data_target)) => {
                        backoff = Duration::from_secs(2);
                        let welcome = client.welcome().clone();
                        let self_host_id = welcome.server_host_id.clone();
                        let initial_client = client.clone();
                        this.set_host_state(
                            &entry.id,
                            RexHostState::Connected,
                            Some(client),
                            Some(data_target),
                            Some(welcome),
                            None,
                        );
                        {
                            let bridge = this.clone();
                            let sync_id = entry.id.clone();
                            let sync_label = entry.label.clone();
                            let sync_client = initial_client.clone();
                            tokio::spawn(async move {
                                if let Ok(sessions) = fetch_rex_sessions(&sync_client).await {
                                    bridge.sync_blocked_from_sessions(&sync_id, &sessions);
                                }
                                if is_configured {
                                    bridge.sync_discovered_hosts(&sync_id, &sync_label, self_host_id, &sync_client).await;
                                }
                            });
                        }
                        let _ = io_task.await;
                        this.set_host_state(
                            &entry.id,
                            RexHostState::Disconnected,
                            None,
                            None,
                            None,
                            Some("Connection closed; reconnecting\u{2026}".to_owned()),
                        );
                    }
                    None => {
                        this.set_host_state(
                            &entry.id,
                            RexHostState::Error,
                            None,
                            None,
                            None,
                            last_err.or_else(|| Some("Could not connect to Rex server.".to_owned())),
                        );
                    }
                }

                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        });
        self.tasks.lock().unwrap_or_else(|e| e.into_inner()).insert(host_id, task);
    }

    fn set_host_state(
        &self,
        id: &str,
        state: RexHostState,
        client: Option<RexClient>,
        data_target: Option<RexDataTarget>,
        welcome: Option<client::RexWelcome>,
        error: Option<String>,
    ) {
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.entry(id.to_owned()).or_default();
        rt.state = state;
        rt.client = client;
        rt.data_target = data_target;
        if let Some(w) = welcome {
            rt.client_id = w.client_id;
            rt.client_label = Some(w.client_label);
            if w.reconnect_token.is_some() {
                rt.reconnect_token = w.reconnect_token;
            }
        } else if state != RexHostState::Connected {
            rt.session_count = 0;
            rt.blocked_blocks.clear();
            rt.client_label = None;
        }
        rt.error = error;
        drop(runtimes);
        if state != RexHostState::Connected {
            self.clear_watches_for_host(id);
        }
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();
    }

    fn clear_watches_for_host(&self, host_id: &str) {
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        watches.retain(|(h, _, _), _| h != host_id);
    }

    fn make_perform_handler(self: &Arc<Self>, host_id: String, host_label: String) -> PerformHandler {
        let this = self.clone();
        Arc::new(move |req: RexPerformRequest| {
            let bridge = this.clone();
            let host_id = host_id.clone();
            let host_label = host_label.clone();
            Box::pin(async move { bridge.handle_perform(&host_id, &host_label, req).await })
        })
    }

    async fn handle_perform(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: RexPerformRequest,
    ) -> RexPerformReply {
        if !self.allow_anonymous_requesters && req.requester_principal_kind == "anonymous" {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Refusing anonymous Rex requester; connect over Tailscale or local socket.".to_owned(),
            };
        }

        match req.action.as_str() {
            "alton.list_sessions" => self.action_list_sessions(&req.args),
            "alton.read_session" => self.action_read_session(&req.args),
            "alton.message_session" => self.action_message_session(host_id, host_label, &req).await,
            "alton.start_session" => self.action_start_session(host_id, host_label, &req).await,
            "alton.wait_session" => self.action_wait_session(host_id, &req).await,
            "alton.list_computers" => self.action_list_computers(),
            "alton.consult" => self.action_consult(host_id, host_label, &req).await,
            "alton.notify" => self.action_notify(host_id, host_label, &req),
            "alton.hand_file" => self.action_hand_file(&req.args),
            "alton.run_on_computer" => self.action_run_on_computer(host_id, &req).await,
            "alton.remote_job" => self.action_remote_job(&req).await,
            other => RexPerformReply::Err {
                code: "not_supported".to_owned(),
                message: format!("Unknown Alton action `{other}`."),
            },
        }
    }

    fn check_wake_budget(&self, host_id: &str) -> Result<(), String> {
        let now = Instant::now();
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.entry(host_id.to_owned()).or_default();
        while rt.wake_times.front().is_some_and(|t| now.duration_since(*t) > REX_WAKE_WINDOW) {
            rt.wake_times.pop_front();
        }
        if rt.wake_times.len() >= REX_WAKE_LIMIT_PER_MIN {
            return Err(format!(
                "Rate limit exceeded: at most {REX_WAKE_LIMIT_PER_MIN} Rex -> Alton session wakes per minute."
            ));
        }
        rt.wake_times.push_back(now);
        Ok(())
    }

    fn action_list_sessions(&self, args: &Value) -> RexPerformReply {
        let running_only = args["running_only"].as_bool().unwrap_or(false);
        let store = self.shared.store();
        let sessions: Vec<SessionSummary> = match store.snapshot() {
            Ok(Event::Snapshot { sessions, .. }) => sessions,
            Ok(_) => Vec::new(),
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };
        let projects = store.projects().unwrap_or_default();
        drop(store);

        let items: Vec<Value> = sessions
            .into_iter()
            .filter(|s| !s.archived && (!running_only || s.state == SessionState::Running))
            .map(|s| {
                json!({
                    "session": s.id.0,
                    "title": s.title,
                    "state": format!("{:?}", s.state).to_ascii_lowercase(),
                    "says": s.says,
                    "projects": s.projects,
                    "agent": s.agent,
                    "updated_ms": s.updated_ms,
                })
            })
            .collect();
        let proj_items: Vec<Value> = projects.into_iter().map(|p| json!({ "name": p.name, "path": p.path })).collect();

        let mut payload = json!({
            "computer": alton_link::machine_name(),
            "sessions": items,
            "projects": proj_items,
        });
        if let Some(provider) = self.computers_provider.get() {
            let overview = provider();
            if let Some(agents) = overview.get("agents") {
                payload["agents"] = agents.clone();
            }
        }
        RexPerformReply::Ok(payload)
    }

    fn action_list_computers(&self) -> RexPerformReply {
        let Some(provider) = self.computers_provider.get() else {
            return RexPerformReply::Ok(json!({
                "computer": alton_link::machine_name(),
                "agents": [],
                "paired_computers": [],
            }));
        };
        RexPerformReply::Ok(provider())
    }

    async fn action_consult(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: &RexPerformRequest,
    ) -> RexPerformReply {
        let Some(agent) =
            req.args["agent"].as_str().map(|s| s.trim().trim_start_matches('@')).filter(|s| !s.is_empty())
        else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message:
                    "`agent` is required (e.g. codex, claude, agy). Call alton.list_computers to see enabled providers."
                        .to_owned(),
            };
        };
        let Some(request) = req.args["request"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`request` is required.".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(consult_handler) = self.consult_handler.get().cloned() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Alton host sidecars are not ready.".to_owned(),
            };
        };

        let access = match req.args["access"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            None => SidecarAccess::ReadOnly,
            Some(raw) => match SidecarAccess::parse(raw) {
                Some(parsed) => parsed,
                None => {
                    return RexPerformReply::Err {
                        code: "bad_request".to_owned(),
                        message: format!("Unknown `access` `{raw}` (use read_only or workspace)."),
                    };
                }
            },
        };
        let parent_session =
            req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| SessionId(s.to_owned()));
        let model = req.args["model"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let effort = req.args["effort"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let reset = req.args["reset"].as_bool().unwrap_or(false);

        let wait_secs = req.args["wait_seconds"].as_u64().unwrap_or(0).min(MAX_REX_WAIT_SECONDS);
        let need_listener = wait_secs > 0 || reply_target.is_some();
        let mut changes = need_listener.then(|| self.shared.listen());
        let started_at = Instant::now();

        let formatted = format_inbound_rex_message(host_label, req, request, reply_target.is_some());
        let consult_req = ConsultSidecar {
            session: parent_session,
            agent: agent.to_owned(),
            model,
            effort,
            access,
            context_mode: SidecarContextMode::Auto,
            text: formatted,
            reset,
            wait_seconds: None,
            ..ConsultSidecar::default()
        };

        let invoked = match tokio::task::spawn_blocking(move || consult_handler(&consult_req)).await {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => return RexPerformReply::Err { code: "bad_request".to_owned(), message: err.to_string() },
            Err(err) => return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        };

        let sidecar = &invoked["sidecar_invoked"];
        let child_id = sidecar["child"].as_str().unwrap_or_default().to_owned();
        let parent_id = sidecar["parent"].as_str().unwrap_or_default().to_owned();
        let child_sid = SessionId(child_id.clone());

        let mut carried_reply = None;
        if wait_secs > 0
            && !child_id.is_empty()
            && let Some(ref mut rx) = changes
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&child_sid, rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "session": child_id,
                "parent": parent_id,
                "agent": sidecar["agent"],
                "handle": sidecar["handle"],
                "name": sidecar["name"],
                "model": sidecar["model"],
                "access": sidecar["access"],
                "state": format!("{state:?}").to_ascii_lowercase(),
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let (Some((rex_session, rex_block)), Some(rx)) = (reply_target, changes)
            && !child_id.is_empty()
        {
            self.spawn_reply_back(host_id.to_owned(), rex_session, rex_block, child_sid, started_at, rx, carried_reply);
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            format!(
                "Sidecar reply will be delivered back to this Rex pane automatically. Check progress with `rex -C {active_label} do alton.read_session session={child_id} --json`."
            )
        } else {
            format!(
                "Call `rex -C {active_label} do alton.wait_session session={child_id} --json` or `alton.read_session` for the sidecar reply."
            )
        };
        RexPerformReply::Ok(json!({
            "session": child_id,
            "parent": parent_id,
            "agent": sidecar["agent"],
            "handle": sidecar["handle"],
            "name": sidecar["name"],
            "model": sidecar["model"],
            "access": sidecar["access"],
            "state": "running",
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    fn action_notify(&self, host_id: &str, host_label: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(raw_title) = req.args["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err { code: "bad_request".to_owned(), message: "`title` is required.".to_owned() };
        };
        if raw_title.chars().count() > MAX_REX_NOTIFY_TITLE_CHARS {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: format!("`title` must be {MAX_REX_NOTIFY_TITLE_CHARS} characters or fewer."),
            };
        }
        let body = req.args["body"].as_str().map(str::trim).filter(|s| !s.is_empty());
        if let Some(b) = body
            && b.chars().count() > MAX_REX_NOTIFY_BODY_CHARS
        {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: format!("`body` must be {MAX_REX_NOTIFY_BODY_CHARS} characters or fewer."),
            };
        }
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let linked_session =
            req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| SessionId(s.to_owned()));
        if let Some(ref sid) = linked_session
            && self.shared.store().summary(sid).ok().flatten().is_none()
        {
            return RexPerformReply::Err {
                code: "not_found".to_owned(),
                message: format!("Session `{}` does not exist on this Alton host.", sid.0),
            };
        }
        let Some(pushes) = self.pushes.get().and_then(Weak::upgrade) else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Alton push notifications are not initialized on this host.".to_owned(),
            };
        };
        let notice = alton_proto::notice::rex_notify(host_label, raw_title, body);
        pushes.push_rex_blocked(notice, linked_session.clone(), None);
        RexPerformReply::Ok(json!({
            "sent": true,
            "host": host_label,
            "title": raw_title,
            "session": linked_session.map(|s| s.0),
        }))
    }

    fn action_hand_file(&self, args: &Value) -> RexPerformReply {
        let Some(raw_session) = args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required (e.g. session=w1275).".to_owned(),
            };
        };
        let Some(raw_filename) = args["filename"].as_str() else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`filename` is required.".to_owned(),
            };
        };
        let filename = match sanitize_handed_filename(raw_filename) {
            Ok(name) => name,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        let session = SessionId(raw_session.to_owned());
        if !crate::attached::valid_session(&session) || self.shared.store().summary(&session).ok().flatten().is_none() {
            return RexPerformReply::Err {
                code: "not_found".to_owned(),
                message: format!("Session `{raw_session}` does not exist on this Alton host."),
            };
        }

        let text_opt = args.get("content").and_then(Value::as_str);
        let b64_opt = args.get("content_base64").and_then(Value::as_str);
        let bytes = match (text_opt, b64_opt) {
            (Some(text), None) => text.as_bytes().to_vec(),
            (None, Some(b64)) => match decode_base64_bytes(b64) {
                Ok(decoded) => decoded,
                Err(err) => return RexPerformReply::Err { code: "bad_request".to_owned(), message: err.to_string() },
            },
            (Some(_), Some(_)) => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: "Specify either `content` or `content_base64`, not both.".to_owned(),
                };
            }
            (None, None) => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: "Specify either `content` (UTF-8 text) or `content_base64`.".to_owned(),
                };
            }
        };

        let append = args["append"].as_bool().unwrap_or(false);
        let dir = self.shared.home().join("handed").join(&session.0);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
        }
        let target = dir.join(&filename);
        let existing_len = match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                if !meta.is_file() {
                    return RexPerformReply::Err {
                        code: "refused".to_owned(),
                        message: format!("`{filename}` is not a regular file."),
                    };
                }
                if append { meta.len() as usize } else { 0 }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
            Err(err) => return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        };
        let total = existing_len.saturating_add(bytes.len());
        if total > MAX_HAND_FILE_BYTES {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: format!("Handed file exceeds maximum size ({MAX_HAND_FILE_BYTES} bytes)."),
            };
        }

        let write_res = if append {
            use std::io::Write;
            std::fs::OpenOptions::new().create(true).append(true).open(&target).and_then(|mut f| f.write_all(&bytes))
        } else {
            std::fs::write(&target, &bytes)
        };
        if let Err(err) = write_res {
            return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
        }
        if let Some(refresh) = self.handed_refresher.get() {
            let _ = refresh(&session);
        }

        RexPerformReply::Ok(json!({
            "session": session.0,
            "filename": filename,
            "bytes_written": bytes.len(),
            "total_bytes": total,
            "append": append,
            "path": target.display().to_string(),
        }))
    }

    async fn action_run_on_computer(&self, host_id: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(computer) = req.args["computer"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`computer` is required (use \"here\" or a name from alton.list_computers).".to_owned(),
            };
        };
        let Some(command) = req.args["command"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`command` is required.".to_owned(),
            };
        };
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(runner) = self.job_runner.get().cloned() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Remote job runner is not available on this Alton host.".to_owned(),
            };
        };

        let shell = match req.args["shell"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("default") => JobShell::Default,
            Some("powershell") => JobShell::Powershell,
            Some("cmd") => JobShell::Cmd,
            Some("sh") => JobShell::Sh,
            Some(other) => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: format!("Unknown `shell` `{other}` (use default, sh, powershell, or cmd)."),
                };
            }
        };
        let session =
            req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| SessionId(s.to_owned()));
        let summary = req.args["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let folder = req.args["folder"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let timeout_secs = req.args["timeout_seconds"].as_u64().unwrap_or(0);
        let wait_secs =
            req.args["wait_seconds"].as_u64().unwrap_or(DEFAULT_REX_WAIT_SESSION_SECONDS).min(MAX_REX_WAIT_SECONDS);

        match runner(RexJobRequest::Run {
            computer: computer.to_owned(),
            command: command.to_owned(),
            summary,
            folder,
            shell,
            session,
            timeout_secs,
            wait_secs,
        })
        .await
        {
            Ok(val) => RexPerformReply::Ok(val),
            Err(err) => RexPerformReply::Err { code: "refused".to_owned(), message: err.to_string() },
        }
    }

    async fn action_remote_job(&self, req: &RexPerformRequest) -> RexPerformReply {
        let Some(job) = req.args["job"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`job` is required (e.g. job=j1).".to_owned(),
            };
        };
        let Some(runner) = self.job_runner.get().cloned() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Remote job runner is not available on this Alton host.".to_owned(),
            };
        };
        let action = req.args["action"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("wait");
        let job_req = match action {
            "wait" => RexJobRequest::Wait {
                job: job.to_owned(),
                wait_secs: req.args["wait_seconds"]
                    .as_u64()
                    .unwrap_or(DEFAULT_REX_WAIT_SESSION_SECONDS)
                    .min(MAX_REX_WAIT_SECONDS),
            },
            "stop" => RexJobRequest::Stop { job: job.to_owned() },
            other => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: format!("Unknown `action` `{other}` (use wait or stop)."),
                };
            }
        };
        match runner(job_req).await {
            Ok(val) => RexPerformReply::Ok(val),
            Err(err) => RexPerformReply::Err { code: "not_found".to_owned(), message: err.to_string() },
        }
    }

    fn action_read_session(&self, args: &Value) -> RexPerformReply {
        let Some(raw_id) = args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required (e.g. session=w1275).".to_owned(),
            };
        };
        let session = SessionId(raw_id.to_owned());
        let store = self.shared.store();
        let summary = match store.summary(&session) {
            Ok(Some(s)) => s,
            Ok(None) => {
                return RexPerformReply::Err {
                    code: "not_found".to_owned(),
                    message: format!("Session `{raw_id}` does not exist on this Alton host."),
                };
            }
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };
        let last_reply = store.conversation(&session).ok().and_then(|items| {
            items.into_iter().rev().find_map(|timed| match timed.item {
                Item::Message { text, .. } => Some(text),
                _ => None,
            })
        });
        drop(store);

        RexPerformReply::Ok(json!({
            "session": summary.id.0,
            "title": summary.title,
            "state": format!("{:?}", summary.state).to_ascii_lowercase(),
            "says": summary.says,
            "last_reply": last_reply,
        }))
    }

    async fn action_message_session(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: &RexPerformRequest,
    ) -> RexPerformReply {
        let Some(raw_id) = req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required.".to_owned(),
            };
        };
        let Some(message) = req.args["message"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`message` is required.".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(send_session) = self.session_sender.get() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Alton host sessions are not ready.".to_owned(),
            };
        };

        let session = SessionId(raw_id.to_owned());
        let exists = self.shared.store().summary(&session).ok().flatten().is_some();
        if !exists {
            return RexPerformReply::Err {
                code: "not_found".to_owned(),
                message: format!("Session `{raw_id}` does not exist on this Alton host."),
            };
        }

        let wait_secs = req.args["wait_seconds"].as_u64().unwrap_or(0).min(MAX_REX_WAIT_SECONDS);
        let need_listener = wait_secs > 0 || reply_target.is_some();
        let mut changes = need_listener.then(|| self.shared.listen());
        let started_at = Instant::now();

        let origin = format!("rex:{host_id}");
        let formatted = format_inbound_rex_message(host_label, req, message, reply_target.is_some());
        let said = Saying { session: Some(session.clone()), text: formatted, ..Saying::default() };

        let sent = match send_session(&said, &origin) {
            Ok(sent) => sent,
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };

        let mut carried_reply = None;
        if wait_secs > 0
            && let Some(ref mut rx) = changes
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&session, rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "delivered": true,
                "session": session.0,
                "state": format!("{state:?}").to_ascii_lowercase(),
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let (Some((rex_session, rex_block)), Some(rx)) = (reply_target, changes) {
            self.spawn_reply_back(
                host_id.to_owned(),
                rex_session,
                rex_block,
                sent.session.clone(),
                started_at,
                rx,
                carried_reply,
            );
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            format!(
                "Alton's final reply will be delivered back to this Rex pane automatically. You can also check status with `rex -C {active_label} do alton.read_session session={} --json`.",
                sent.session.0
            )
        } else {
            format!(
                "Call `rex -C {active_label} do alton.wait_session session={} --json` or `alton.read_session` to get the reply.",
                sent.session.0
            )
        };
        RexPerformReply::Ok(json!({
            "delivered": true,
            "session": sent.session.0,
            "turn": sent.turn,
            "held": sent.held,
            "state": "running",
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    async fn action_start_session(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: &RexPerformRequest,
    ) -> RexPerformReply {
        let Some(prompt) = req.args["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`prompt` is required.".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(send_session) = self.session_sender.get() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Alton host sessions are not ready.".to_owned(),
            };
        };

        let mut folders = Vec::new();
        if let Some(raw_folder) = req.args["folder"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            let projects = self.shared.store().projects().unwrap_or_default();
            let candidate = std::fs::canonicalize(raw_folder).unwrap_or_else(|_| PathBuf::from(raw_folder));
            let matched = projects.into_iter().find(|proj| {
                let p = PathBuf::from(&proj.path);
                let canon = std::fs::canonicalize(&p).unwrap_or(p);
                canon == candidate || proj.name.eq_ignore_ascii_case(raw_folder)
            });
            let Some(proj) = matched else {
                return RexPerformReply::Err {
                    code: "refused".to_owned(),
                    message: format!(
                        "Folder `{raw_folder}` is not a registered project in Alton. Call alton.list_sessions to see available projects."
                    ),
                };
            };
            folders.push(proj.path);
        }

        let wait_secs = req.args["wait_seconds"].as_u64().unwrap_or(0).min(MAX_REX_WAIT_SECONDS);
        let need_listener = wait_secs > 0 || reply_target.is_some();
        let mut changes = need_listener.then(|| self.shared.listen());
        let started_at = Instant::now();

        let agent = req.args["agent"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let formatted = format_inbound_rex_message(host_label, req, prompt, reply_target.is_some());
        let said = Saying { session: None, text: formatted, folders, agent, ..Saying::default() };
        let origin = format!("rex:{host_id}");

        let sent = match send_session(&said, &origin) {
            Ok(sent) => sent,
            Err(err) => return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        };

        let mut carried_reply = None;
        if wait_secs > 0
            && let Some(ref mut rx) = changes
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&sent.session, rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "session": sent.session.0,
                "state": format!("{state:?}").to_ascii_lowercase(),
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let (Some((rex_session, rex_block)), Some(rx)) = (reply_target, changes) {
            self.spawn_reply_back(
                host_id.to_owned(),
                rex_session,
                rex_block,
                sent.session.clone(),
                started_at,
                rx,
                carried_reply,
            );
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            format!(
                "Alton's final reply will be delivered back to this Rex pane automatically. You can also check status with `rex -C {active_label} do alton.read_session session={} --json`.",
                sent.session.0
            )
        } else {
            format!(
                "Call `rex -C {active_label} do alton.wait_session session={} --json` or `alton.read_session` to get the reply.",
                sent.session.0
            )
        };
        RexPerformReply::Ok(json!({
            "session": sent.session.0,
            "state": "running",
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    async fn action_wait_session(self: &Arc<Self>, host_id: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(raw_id) = req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required (e.g. session=w1275).".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        let session = SessionId(raw_id.to_owned());
        let mut rx = self.shared.listen();
        let started_at = Instant::now();

        let summary = match self.shared.store().summary(&session) {
            Ok(Some(s)) => s,
            Ok(None) => {
                return RexPerformReply::Err {
                    code: "not_found".to_owned(),
                    message: format!("Session `{raw_id}` does not exist on this Alton host."),
                };
            }
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };

        if summary.state != SessionState::Running {
            let reply_text = self.last_session_reply(&session);
            return RexPerformReply::Ok(json!({
                "session": summary.id.0,
                "state": format!("{:?}", summary.state).to_ascii_lowercase(),
                "completed": true,
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let wait_secs =
            req.args["wait_seconds"].as_u64().unwrap_or(DEFAULT_REX_WAIT_SESSION_SECONDS).min(MAX_REX_WAIT_SECONDS);
        let mut carried_reply = None;
        if wait_secs > 0
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&session, &mut rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "session": session.0,
                "state": format!("{state:?}").to_ascii_lowercase(),
                "completed": true,
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let Some((rex_session, rex_block)) = reply_target {
            self.spawn_reply_back(
                host_id.to_owned(),
                rex_session,
                rex_block,
                session.clone(),
                started_at,
                rx,
                carried_reply,
            );
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            "Still running; Alton's final reply will be delivered back to this Rex pane automatically.".to_owned()
        } else {
            format!(
                "Still running. Call `rex -C {active_label} do alton.wait_session session={} reply_back=true --json` or poll again.",
                session.0
            )
        };
        RexPerformReply::Ok(json!({
            "session": session.0,
            "state": "running",
            "completed": false,
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    fn last_session_reply(&self, session: &SessionId) -> Option<String> {
        self.shared.store().conversation(session).ok().and_then(|items| {
            items.into_iter().rev().find_map(|t| match t.item {
                Item::Message { text, .. } => Some(text),
                _ => None,
            })
        })
    }

    async fn wait_for_session_turn(
        &self,
        session: &SessionId,
        rx: &mut broadcast::Receiver<Change>,
        wait: Duration,
        carried_reply: &mut Option<String>,
    ) -> Option<(SessionState, Option<String>)> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(Change::Item { session: sid, timed })) if sid == *session => {
                    if let Item::Message { text, .. } = timed.item {
                        *carried_reply = Some(text);
                    }
                }
                Ok(Ok(Change::Shell(Event::Session { session: summary, .. })))
                    if summary.id == *session && summary.state != SessionState::Running =>
                {
                    let reply = carried_reply.clone().or_else(|| self.last_session_reply(session));
                    return Some((summary.state, reply));
                }
                Ok(Ok(_)) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    if let Ok(Some(summary)) = self.shared.store().summary(session)
                        && summary.state != SessionState::Running
                    {
                        let reply = carried_reply.clone().or_else(|| self.last_session_reply(session));
                        return Some((summary.state, reply));
                    }
                }
                Ok(Err(_)) | Err(_) => return None,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_reply_back(
        self: &Arc<Self>,
        host_id: String,
        rex_session: String,
        rex_block: Option<String>,
        alton_session: SessionId,
        started_at: Instant,
        mut rx: broadcast::Receiver<Change>,
        mut carried_reply: Option<String>,
    ) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let bridge = self.clone();
        handle.spawn(async move {
            let Some((state, reply_text)) =
                bridge.wait_for_session_turn(&alton_session, &mut rx, REX_REPLY_BACK_TTL, &mut carried_reply).await
            else {
                return;
            };
            let client =
                bridge.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get(&host_id).and_then(|r| r.client.clone());
            let Some(client) = client else {
                return;
            };
            let (target_session_id, target_block_id) = match rex_block.as_deref() {
                Some(blk) if rex_session.starts_with("session:") && blk.starts_with("block:") => {
                    (rex_session, blk.to_owned())
                }
                _ => match resolve_rex_block(&client, &rex_session, rex_block.as_deref()).await {
                    Ok(resolved) => (resolved.session_id, resolved.block_id),
                    Err(_) => return,
                },
            };
            // If the Alton agent already called `message_rex` for this pane during the turn, skip
            // automatic reply_back so the Rex pane doesn't receive a duplicate message.
            if bridge.sent_outbound_since(&alton_session, &host_id, &target_session_id, &target_block_id, started_at) {
                return;
            }
            let active_label = client.welcome().client_label.clone();
            let computer = alton_link::machine_name();
            let state_str = format!("{state:?}").to_ascii_lowercase();
            let text = format_outbound_rex_reply(
                computer.as_deref(),
                &alton_session.0,
                &state_str,
                reply_text.as_deref(),
                &active_label,
            );
            let _ = write_terminal_message(&client, &target_session_id, &target_block_id, &text, true).await;
            let _ = bridge.pane_events.send((host_id, target_session_id, target_block_id));
        });
    }

    fn record_outbound_send(&self, alton_session: &SessionId, host_id: &str, session_id: &str, block_id: &str) {
        let now = Instant::now();
        let mut recent = self.recent_outbound.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|_, ts| now.duration_since(*ts) < RECENT_OUTBOUND_TTL);
        recent.insert((alton_session.clone(), host_id.to_owned(), session_id.to_owned(), block_id.to_owned()), now);
    }

    fn sent_outbound_since(
        &self,
        alton_session: &SessionId,
        host_id: &str,
        session_id: &str,
        block_id: &str,
        since: Instant,
    ) -> bool {
        let recent = self.recent_outbound.lock().unwrap_or_else(|e| e.into_inner());
        recent
            .get(&(alton_session.clone(), host_id.to_owned(), session_id.to_owned(), block_id.to_owned()))
            .is_some_and(|ts| *ts >= since)
    }

    fn active_client_label(&self, host_id: &str) -> String {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
            .and_then(|r| r.client_label.clone())
            .unwrap_or_else(|| REX_CLIENT_LABEL.to_owned())
    }

    #[allow(clippy::too_many_arguments)]
    fn arm_block_watch(
        self: &Arc<Self>,
        host_id: String,
        host_label: String,
        session_id: String,
        session_label: String,
        block_id: String,
        block_label: String,
        alton_session: Option<SessionId>,
        wake_on_done: bool,
        waiter: Option<oneshot::Sender<RexWatchOutcome>>,
    ) -> u64 {
        let now = Instant::now();
        let watch_id = self.watch_seq.fetch_add(1, Ordering::Relaxed);
        let errand = alton_session
            .as_ref()
            .and_then(|sid| self.pushes.get().and_then(Weak::upgrade).map(|p| p.track_errand(sid)));
        let key = (host_id, session_id, block_id);
        {
            let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
            watches.retain(|_, w| now.duration_since(w.created_at) < REX_WATCH_TTL);
            watches.insert(
                key.clone(),
                BlockWatch {
                    watch_id,
                    alton_session,
                    host_label,
                    session_label,
                    block_label,
                    created_at: now,
                    saw_working: false,
                    _errand: errand,
                    waiter,
                    wake_on_done,
                },
            );
        }
        // Release expired watches proactively so `ActiveErrand` push suppression never lingers past TTL.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let bridge = self.clone();
            handle.spawn(async move {
                tokio::time::sleep(REX_WATCH_TTL).await;
                bridge.disarm_block_watch(&key, watch_id);
            });
        }
        watch_id
    }

    fn disarm_block_watch(&self, key: &(String, String, String), watch_id: u64) {
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        if watches.get(key).is_some_and(|w| w.watch_id == watch_id) {
            watches.remove(key);
        }
    }

    async fn await_block_watch(
        &self,
        client: &RexClient,
        key: &(String, String, String),
        watch_id: u64,
        waiter_rx: oneshot::Receiver<RexWatchOutcome>,
        wait_secs: u64,
        keep_async_watch: bool,
    ) -> WaitedRexWatch {
        match tokio::time::timeout(Duration::from_secs(wait_secs), waiter_rx).await {
            Ok(Ok(outcome)) => WaitedRexWatch {
                completed: true,
                waiting: false,
                watching_status: false,
                status: Some(outcome.status),
                output: Some(outcome.output),
            },
            Ok(Err(_)) => {
                WaitedRexWatch { completed: false, waiting: false, watching_status: false, status: None, output: None }
            }
            Err(_) => {
                let mut still_watching = false;
                {
                    let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(w) = watches.get_mut(key)
                        && w.watch_id == watch_id
                    {
                        if keep_async_watch {
                            w.waiter = None;
                            still_watching = true;
                        } else {
                            watches.remove(key);
                        }
                    }
                }
                let (_, _, program_state, _, _) = fetch_terminal_meta(client, &key.1, &key.2).await;
                let output = fetch_watch_tail(client, &key.1, &key.2).await;
                WaitedRexWatch {
                    completed: false,
                    waiting: true,
                    watching_status: still_watching,
                    status: program_state.or_else(|| Some("running".to_owned())),
                    output: (!output.is_empty()).then_some(output),
                }
            }
        }
    }

    fn make_block_event_handler(self: &Arc<Self>, host_id: String) -> BlockEventCallback {
        let this = self.clone();
        Arc::new(move |ev: RexBlockEvent| {
            this.handle_block_event(&host_id, ev);
        })
    }

    fn handle_block_event(self: &Arc<Self>, host_id: &str, ev: RexBlockEvent) {
        let now = Instant::now();
        let key = (host_id.to_owned(), ev.session_id.clone(), ev.block_id.clone());
        let _ = self.pane_events.send(key.clone());

        if matches!(ev.kind, RexBlockEventKind::Activity) {
            return;
        }

        // Check for a watched Alton session before consuming the watch so blocked-pane phone
        // pushes can deep-link into the originating Alton session when one exists.
        let watch_snapshot = {
            let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
            watches.retain(|_, w| now.duration_since(w.created_at) < REX_WATCH_TTL);
            watches.get(&key).map(|w| WatchContext {
                alton_session: w.alton_session.clone(),
                session_label: w.session_label.clone(),
                block_label: w.block_label.clone(),
            })
        };

        self.update_blocked_tracking(host_id, &ev);
        self.maybe_push_blocked(host_id, &ev, watch_snapshot.as_ref(), now);

        let triggered: Option<(BlockWatch, String)> = {
            let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
            watches.retain(|_, w| now.duration_since(w.created_at) < REX_WATCH_TTL);
            let Some(watch) = watches.get_mut(&key) else {
                return;
            };
            match &ev.kind {
                RexBlockEventKind::ProgramStatus { state, kind, detail } => {
                    if state == "working" {
                        watch.saw_working = true;
                        None
                    } else if matches!(state.as_str(), "done" | "blocked" | "error")
                        || (state == "idle" && watch.saw_working)
                    {
                        let mut desc = state.clone();
                        if let Some(k) = kind {
                            desc.push_str(&format!(" ({k})"));
                        }
                        if let Some(d) = detail {
                            desc.push_str(&format!(": {d}"));
                        }
                        watches.remove(&key).map(|w| (w, desc))
                    } else {
                        None
                    }
                }
                RexBlockEventKind::ChildExited { exit_code } => {
                    let desc = match exit_code {
                        Some(code) => format!("exited (code {code})"),
                        None => "exited".to_owned(),
                    };
                    watches.remove(&key).map(|w| (w, desc))
                }
                RexBlockEventKind::Activity => None,
            }
        };

        let Some((mut watch, status_desc)) = triggered else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let bridge = self.clone();
        let host_id = host_id.to_owned();
        handle.spawn(async move {
            let client = bridge
                .runtimes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&host_id)
                .and_then(|r| r.client.clone());
            let tail = match client {
                Some(ref client) => fetch_watch_tail(client, &ev.session_id, &ev.block_id).await,
                None => String::new(),
            };

            // If a synchronous `message_rex`/`start_rex` call is still waiting inline, hand it the
            // result directly. If it timed out concurrently, fall through to async session wake.
            if let Some(waiter) = watch.waiter.take()
                && waiter.send(RexWatchOutcome { status: status_desc.clone(), output: tail.clone() }).is_ok()
            {
                return;
            }

            if !watch.wake_on_done {
                return;
            }
            let Some(alton_session) = watch.alton_session else {
                return;
            };
            if bridge.check_wake_budget(&host_id).is_err() {
                return;
            }
            let Some(send_session) = bridge.session_sender.get() else {
                return;
            };
            let sess_name = if watch.session_label.is_empty() { &ev.session_id } else { &watch.session_label };
            let blk_name = if watch.block_label.is_empty() { &ev.block_id } else { &watch.block_label };
            let body = if tail.is_empty() {
                format!(
                    "[Rex update · {} · session {} · block {} is now {status_desc}]\n\n(To inspect or reply, call `read_rex` or `message_rex` with host=\"{}\", session=\"{}\", block=\"{}\".)",
                    watch.host_label, sess_name, blk_name, watch.host_label, ev.session_id, ev.block_id
                )
            } else {
                format!(
                    "[Rex update · {} · session {} · block {} is now {status_desc}]\n\nRecent terminal output:\n```\n{tail}\n```\n\n(To reply or continue, call `message_rex` with host=\"{}\", session=\"{}\", block=\"{}\".)",
                    watch.host_label, sess_name, blk_name, watch.host_label, ev.session_id, ev.block_id
                )
            };
            let said = Saying { session: Some(alton_session), text: body, ..Saying::default() };
            let _ = send_session(&said, &format!("rex:{host_id}"));
        });
    }

    /// Tracks currently blocked Rex blocks per host so `HostSettings.rex_hosts[*].blocked_count`
    /// updates live for Alton's sidebar/top-bar attention badge without polling.
    fn update_blocked_tracking(&self, host_id: &str, ev: &RexBlockEvent) {
        let block_key = (ev.session_id.clone(), ev.block_id.clone());
        let is_blocked = matches!(&ev.kind, RexBlockEventKind::ProgramStatus { state, .. } if state == "blocked");
        let changed = {
            let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = runtimes.get_mut(host_id) {
                if is_blocked { rt.blocked_blocks.insert(block_key) } else { rt.blocked_blocks.remove(&block_key) }
            } else {
                false
            }
        };
        if changed {
            self.shared.tell(Change::Settings);
            self.schedule_list_refresh();
        }
    }

    fn sync_blocked_from_sessions(&self, host_id: &str, sessions: &[RexSessionInfo]) {
        let mut live_blocked = HashSet::new();
        for sess in sessions {
            for blk in &sess.blocks {
                if blk.program_state.as_deref() == Some("blocked") {
                    live_blocked.insert((sess.session_id.clone(), blk.block_id.clone()));
                }
            }
        }
        let changed = {
            let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = runtimes.get_mut(host_id) {
                let mut diff = false;
                if rt.blocked_blocks != live_blocked {
                    rt.blocked_blocks = live_blocked;
                    diff = true;
                }
                if rt.session_count != sessions.len() {
                    rt.session_count = sessions.len();
                    diff = true;
                }
                diff
            } else {
                false
            }
        };
        if changed {
            self.shared.tell(Change::Settings);
            self.schedule_list_refresh();
        }
    }

    /// Sends an end-to-end encrypted phone push notification when any Rex pane transitions into
    /// OSC 7501 `blocked` state (`permission`, `question`, `auth`, etc.), deduplicated per block
    /// so heartbeats never spam the phone.
    fn maybe_push_blocked(
        self: &Arc<Self>,
        host_id: &str,
        ev: &RexBlockEvent,
        watch: Option<&WatchContext>,
        now: Instant,
    ) {
        let key = (host_id.to_owned(), ev.session_id.clone(), ev.block_id.clone());
        let (kind, detail) = match &ev.kind {
            RexBlockEventKind::ProgramStatus { state, kind, detail } if state == "blocked" => {
                (kind.clone(), detail.clone())
            }
            _ => {
                self.blocked_pushed.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                return;
            }
        };

        let host_cfg = self.find_host(host_id);
        let Some(cfg) = host_cfg.filter(|c| c.enabled && c.notify_blocked) else {
            return;
        };
        let Some(pushes) = self.pushes.get().and_then(Weak::upgrade) else {
            return;
        };

        let sig = format!("{}|{}", kind.as_deref().unwrap_or(""), detail.as_deref().unwrap_or(""));
        {
            let mut pushed = self.blocked_pushed.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((last_at, last_sig)) = pushed.get(&key)
                && (*last_sig == sig || now.duration_since(*last_at) < REX_BLOCKED_PUSH_COOLDOWN)
            {
                return;
            }
            pushed.insert(key, (now, sig));
        }

        let linked_session = watch.and_then(|w| w.alton_session.clone());
        let known_sess_label = watch.map(|w| w.session_label.clone()).filter(|s| !s.is_empty());
        let known_blk_label = watch.map(|w| w.block_label.clone()).filter(|s| !s.is_empty());
        let session_id = ev.session_id.clone();
        let block_id = ev.block_id.clone();
        let host_label = cfg.label.clone();
        let host_id = host_id.to_owned();
        let bridge = self.clone();

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            let client =
                bridge.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get(&host_id).and_then(|r| r.client.clone());

            let mut session_label = known_sess_label;
            let mut block_label = known_blk_label;
            let mut snippet: Option<String> = None;

            if let Some(client) = client {
                let quick = Duration::from_secs(2);
                if session_label.is_none()
                    && let Ok(list) = client.call("session.list", json!({}), quick).await
                {
                    session_label = list["sessions"]
                        .as_array()
                        .and_then(|arr| arr.iter().find(|s| s["session_id"].as_str() == Some(&session_id)))
                        .and_then(|s| s["label"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if block_label.is_none()
                    && let Ok(blocks) =
                        client.call("session.list_blocks", json!({ "session_id": session_id }), quick).await
                {
                    block_label = blocks["blocks"]
                        .as_array()
                        .and_then(|arr| arr.iter().find(|b| b["block_id"].as_str() == Some(&block_id)))
                        .and_then(|b| b["label"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                }
                if detail.as_deref().is_none_or(|d| d.trim().is_empty())
                    && let Ok(fmt) = client
                        .call(
                            "com.superlogical.terminal.format",
                            json!({
                                "session_id": session_id,
                                "block_id": block_id,
                                "args": { "format": "text", "trim": true, "unwrap": true },
                            }),
                            quick,
                        )
                        .await
                    && let Some(content) = fmt["content"].as_str()
                {
                    snippet = last_meaningful_line(content);
                }
            }

            let notice = alton_proto::notice::rex_blocked(
                &host_label,
                session_label.as_deref(),
                block_label.as_deref(),
                kind.as_deref(),
                detail.as_deref(),
                snippet.as_deref(),
            );
            let short_block: String = block_id
                .strip_prefix("block:")
                .unwrap_or(&block_id)
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .take(24)
                .collect();
            let collapse_key = format!("rex-{short_block}");
            pushes.push_rex_blocked(notice, linked_session, Some(&collapse_key));
        });
    }
}

fn sanitize_handed_filename(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("`filename` must not be empty.".to_owned());
    }
    if name.chars().count() > MAX_HAND_FILENAME_CHARS {
        return Err(format!("`filename` must be {MAX_HAND_FILENAME_CHARS} characters or fewer."));
    }
    if name == "."
        || name == ".."
        || name.starts_with('.')
        || name.contains(['/', '\\', '\0'])
        || name.chars().any(char::is_control)
    {
        return Err(
            "`filename` must be a plain file name with no path separators, leading dots, or control characters."
                .to_owned(),
        );
    }
    Ok(name.to_owned())
}

fn decode_base64_bytes(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => bail!("invalid base64 character 0x{b:02x}"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn last_meaningful_line(content: &str) -> Option<String> {
    content
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && line.chars().any(|c| c.is_alphanumeric()))
        .map(ToOwned::to_owned)
}

struct WaitedRexWatch {
    completed: bool,
    waiting: bool,
    watching_status: bool,
    status: Option<String>,
    output: Option<String>,
}

fn resolve_reply_back_target(req: &RexPerformRequest) -> Result<Option<(String, Option<String>)>, String> {
    if req.args["reply_back"].as_bool() != Some(true) {
        return Ok(None);
    }
    let session = req.args["reply_session"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| req.session_id.clone());
    let Some(session) = session else {
        return Err("`reply_back=true` requires running inside a Rex pane or passing `reply_session`.".to_owned());
    };
    let block = req.args["reply_block"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| req.block_id.clone());
    Ok(Some((session, block)))
}

async fn write_terminal_message(
    client: &RexClient,
    session_id: &str,
    block_id: &str,
    text: &str,
    submit: bool,
) -> Result<(u64, bool)> {
    let (payload, send_enter) = encode_terminal_input(text, submit);
    let mut bytes_written = 0u64;
    if !payload.is_empty() {
        let write_resp = client
            .call(
                "com.superlogical.terminal.write",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "args": { "data": payload },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("write message to Rex terminal")?;
        bytes_written += write_resp["bytes_written"].as_u64().unwrap_or(payload.len() as u64);
    }
    if send_enter {
        if !payload.is_empty() {
            tokio::time::sleep(REX_SUBMIT_PAUSE).await;
        }
        let enter_resp = client
            .call(
                "com.superlogical.terminal.write",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "args": { "data": "\r" },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("send Enter to Rex terminal")?;
        bytes_written += enter_resp["bytes_written"].as_u64().unwrap_or(1);
    }
    Ok((bytes_written, send_enter))
}

async fn fetch_watch_tail(client: &RexClient, session_id: &str, block_id: &str) -> String {
    client
        .call(
            "com.superlogical.terminal.format",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "args": { "format": "text", "trim": true, "unwrap": true },
            }),
            Duration::from_secs(5),
        )
        .await
        .ok()
        .and_then(|v| v["content"].as_str().map(|s| tail_lines(s, REX_WATCH_TAIL_LINES)))
        .unwrap_or_default()
}

fn machine_client_label() -> String {
    sanitize_client_label(alton_link::machine_name().as_deref().unwrap_or_default())
}

fn sanitize_client_label(machine: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in machine.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() { REX_CLIENT_LABEL.to_owned() } else { format!("{REX_CLIENT_LABEL}-{slug}") }
}

#[cfg(test)]
mod tests;
