//! First-class two-way Rex messaging bridge over Icebow's built-in Tailscale (`tsnet`), SSH tunnels,
//! Unix domain sockets, and HTTP/HTTPS endpoints.
//!
//! - **Icebow → Rex:** dials each enabled Rex server's control endpoint (`outbound`), negotiates
//!   `rex.control.v1`, and exposes `list`, `send`, `start`, `read`, and live terminal streaming.
//! - **Rex → Icebow:** registers Icebow as a named Rex client (`label: "icebow"`) advertising
//!   `icebow.list_sessions`, `icebow.message_session`, `icebow.start_session`, and
//!   `icebow.read_session` via `client.keymap` (`inbound`).

mod client;
mod config;
mod hub;
mod inbound;
mod outbound;
mod query;
mod regroup;
mod stream;
mod transport;
mod watches;

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, Weak, atomic::AtomicU64},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use icebow_link::TsnetSupervisor;
use icebow_proto::{
    ConsultSidecar, DEFAULT_REX_PORT, EmbeddedTailscaleState, JobShell, RexHostConfig, RexHostState, RexHostStatus,
    Saying, SessionId, SyncedRexHost, TailscalePeer, canonical_rex_sync_key, rex_endpoint_is_local,
    rex_endpoint_matches_machine,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

pub(crate) use self::client::icebow_client_actions;
pub(crate) use self::hub::{
    BlockKey as RexBlockKey, HubEvent as RexHubEvent, RexStreamGuard, RexStreamHub, RexStreamSubscription,
};
use self::{
    client::{HostsChangedCallback, ListChangedCallback, RexClient},
    config::{
        DiscoveredHostOverride, RexSyncMeta, active_magic_dns_suffix, discovered_override_key, load_configs,
        load_discovered_overrides, load_sync_meta, make_rex_id, make_rex_id_among, save_configs,
        save_discovered_overrides, save_sync_meta,
    },
    hub::{BoxFuture, OpenedStream, RexChunkStream, RexStreamBackend},
    query::fetch_rex_sessions,
    stream::{BoxedRexStream, RexTerminalStream},
    transport::{
        RexDataTarget, RexEndpoint, default_label_for_endpoint, dial_control, normalize_rex_endpoint_input,
        parse_rex_endpoint,
    },
    watches::{BlockWatch, PendingBlockedPush},
};
use super::{Pairing, Pushes};
use crate::host::shared::{Change, Settings, Shared};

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
            let live =
                bridge.resume_terminal_stream(key.0, key.1, key.2, target, reconnect_token, bytes_received).await?;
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

    fn is_host_paused(&self, host: &str) -> bool {
        let Some(bridge) = self.bridge.upgrade() else {
            return true;
        };
        bridge.is_host_paused(host)
    }
}

const REX_CLIENT_LABEL: &str = "icebow";
const REX_RPC_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REX_WAIT_SECONDS: u64 = 25;
const DEFAULT_REX_WAIT_SESSION_SECONDS: u64 = 8;
const MAX_ICEBOW_TO_REX_WAIT_SECONDS: u64 = 90;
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
const REX_BLOCKED_PUSH_HOLD_MS: u64 = 800;
const REX_AUTH_SIGNING_IN_POLL_MS: u64 = 1200;
const REX_LIST_REFRESH_DEBOUNCE: Duration = Duration::from_millis(150);
const MAX_REX_SESSION_LABEL_CHARS: usize = 128;
const MAX_REX_NOTIFY_TITLE_CHARS: usize = 120;
const MAX_REX_NOTIFY_BODY_CHARS: usize = 400;
const MAX_HAND_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_HAND_FILENAME_CHARS: usize = 128;

/// Unified view of either a user-configured Rex host (`rex.json`) or a remote Rex host
/// auto-discovered from a connected Rex home server's `hosts.list` RPC.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostEntry {
    pub id: String,
    pub label: String,
    pub host: String,
    pub port: u16,
    pub endpoints: Vec<String>,
    pub enabled: bool,
    pub notify_blocked: bool,
    pub icon: Option<String>,
    pub discovered_from: Option<String>,
    pub parent_id: Option<String>,
    pub rex_entry_id: Option<String>,
    pub remote_host_id: Option<String>,
}

impl HostEntry {
    fn from_config(cfg: &RexHostConfig) -> Self {
        let mut endpoints = Vec::with_capacity(1 + cfg.endpoints.len());
        endpoints.push(cfg.host.clone());
        for ep in &cfg.endpoints {
            let t = ep.trim();
            if !t.is_empty() && !endpoints.iter().any(|e| e.eq_ignore_ascii_case(t)) {
                endpoints.push(t.to_owned());
            }
        }
        Self {
            id: cfg.id.clone(),
            label: cfg.label.clone(),
            host: cfg.host.clone(),
            port: cfg.port,
            endpoints,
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
        self.endpoints.iter().filter_map(|ep| parse_rex_endpoint(ep, self.port, magic_dns_suffix).ok()).collect()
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
    server_host_id: Option<String>,
    reconnect_token: Option<String>,
    session_count: usize,
    blocked_blocks: HashSet<(String, String)>,
    error: Option<String>,
    wake_times: VecDeque<Instant>,
}

/// Result returned when an inbound Rex action delivers a message or starts an Icebow session.
pub(in crate::host) struct RexSessionDelivery {
    pub session: SessionId,
    pub turn: Option<u64>,
    pub held: Option<String>,
}

pub(in crate::host) type SessionSender = Arc<dyn Fn(&Saying, &str) -> Result<RexSessionDelivery> + Send + Sync>;
pub(in crate::host) type ConsultHandler = Arc<dyn Fn(&ConsultSidecar) -> Result<Value> + Send + Sync>;
pub(in crate::host) type HandedRefresher = Arc<dyn Fn(&SessionId) -> Result<()> + Send + Sync>;
pub(in crate::host) type ComputersProvider = Arc<dyn Fn() -> Value + Send + Sync>;

/// Remote job command forwarded from Rex (`icebow.run_on_computer` / `icebow.remote_job`) into `Errands`.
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

fn build_host_status(entry: &HostEntry, rt: Option<&HostRuntime>, is_local: bool) -> RexHostStatus {
    let extra_endpoints: Vec<String> =
        entry.endpoints.iter().filter(|ep| !ep.eq_ignore_ascii_case(&entry.host)).cloned().collect();
    RexHostStatus {
        id: entry.id.clone(),
        label: entry.label.clone(),
        host: entry.host.clone(),
        endpoints: extra_endpoints,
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
        server_host_id: rt.and_then(|r| r.server_host_id.clone()).or_else(|| entry.remote_host_id.clone()),
        is_local,
    }
}

type OutboundSendKey = (SessionId, String, String, String);
type BlockedPushMap = HashMap<RexBlockKey, (Instant, String, String)>;

/// Manages persisted and discovered Rex server targets, their control connections, outbound
/// Icebow → Rex calls, and inbound Rex → Icebow action requests.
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
    sync_meta: Mutex<RexSyncMeta>,
    discovered: Mutex<Vec<HostEntry>>,
    discovered_overrides: Mutex<HashMap<String, DiscoveredHostOverride>>,
    known_magic_dns_suffix: Mutex<Option<String>>,
    runtimes: Mutex<HashMap<String, HostRuntime>>,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    watches: Mutex<HashMap<RexBlockKey, BlockWatch>>,
    watch_seq: AtomicU64,
    recent_outbound: Mutex<HashMap<OutboundSendKey, Instant>>,
    blocked_pushed: Mutex<BlockedPushMap>,
    blocked_pending: Mutex<HashMap<RexBlockKey, PendingBlockedPush>>,
    blocked_seq: AtomicU64,
    blocked_push_hold_ms: AtomicU64,
    auth_signing_in_poll_ms: AtomicU64,
    pane_events: broadcast::Sender<(String, String, String)>,
    resize_events: broadcast::Sender<(String, String, String)>,
    stream_hub: std::sync::OnceLock<Arc<RexStreamHub>>,
    config_notify: Arc<Notify>,
    list_refresh: Arc<Notify>,
    allow_anonymous_requesters: bool,
}

impl RexBridge {
    pub(in crate::host) fn new(shared: Arc<Shared>, pairing: Arc<Pairing>, tsnet: Arc<TsnetSupervisor>) -> Arc<Self> {
        let configs = load_configs(shared.home());
        let sync_meta = load_sync_meta(shared.home());
        let discovered_overrides = load_discovered_overrides(shared.home());
        let initial_suffix = active_magic_dns_suffix(&tsnet.status());
        let mut runtimes = HashMap::new();
        for cfg in &configs {
            runtimes.insert(cfg.id.clone(), HostRuntime::default());
        }
        let (pane_events, _) = broadcast::channel(128);
        let (resize_events, _) = broadcast::channel(128);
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
            sync_meta: Mutex::new(sync_meta),
            discovered: Mutex::new(Vec::new()),
            discovered_overrides: Mutex::new(discovered_overrides),
            known_magic_dns_suffix: Mutex::new(initial_suffix),
            runtimes: Mutex::new(runtimes),
            tasks: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashMap::new()),
            watch_seq: AtomicU64::new(1),
            recent_outbound: Mutex::new(HashMap::new()),
            blocked_pushed: Mutex::new(HashMap::new()),
            blocked_pending: Mutex::new(HashMap::new()),
            blocked_seq: AtomicU64::new(1),
            blocked_push_hold_ms: AtomicU64::new(REX_BLOCKED_PUSH_HOLD_MS),
            auth_signing_in_poll_ms: AtomicU64::new(REX_AUTH_SIGNING_IN_POLL_MS),
            pane_events,
            resize_events,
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

    /// Returns `true` when `host_query` refers to a Rex host that was intentionally
    /// disconnected/paused (`enabled == false`) or removed, so stream watchers park cleanly
    /// instead of emitting "not connected yet" error banners.
    pub(in crate::host) fn is_host_paused(&self, host_query: &str) -> bool {
        let query = host_query.trim();
        if query.is_empty() {
            return false;
        }
        self.all_hosts().into_iter().find(|h| h.matches(query)).is_none_or(|h| !h.enabled)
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

    /// Triggers a coalesced Rex session/pane list refresh broadcast to all connected Icebow clients.
    pub(in crate::host) fn schedule_list_refresh(&self) {
        self.list_refresh.notify_one();
    }

    /// Subscribes to live `(host_id, session_id, block_id)` change notifications fired whenever a
    /// Rex pane emits a terminal event or receives input from Icebow.
    pub(in crate::host) fn subscribe_pane_events(&self) -> broadcast::Receiver<(String, String, String)> {
        self.pane_events.subscribe()
    }

    /// Subscribes to `(host_id, session_id, block_id)` resize notifications for `vt_only` fallback
    /// watchers without triggering metadata snapshot polls mid-`SIGWINCH` redraw on live streams.
    pub(in crate::host) fn subscribe_resize_events(&self) -> broadcast::Receiver<(String, String, String)> {
        self.resize_events.subscribe()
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
        // broadcast so all connected Icebow clients (desktop + mobile) stay in sync live.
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

    fn effective_magic_dns_suffix(&self) -> Option<String> {
        let live = active_magic_dns_suffix(&self.tsnet.status());
        let mut guard = self.known_magic_dns_suffix.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref s) = live {
            *guard = Some(s.clone());
        }
        live.or_else(|| guard.clone())
    }

    /// Returns canonical `<host>:<port>` targets for every enabled Tailscale Rex host (configured
    /// or discovered via `hosts.list`) so `Pairing` can push them into `icebow-tsnet`'s SSRF dial
    /// allowlist alongside paired Icebow peers.
    pub(in crate::host) fn allowed_tsnet_targets(&self) -> Vec<String> {
        let suffix = self.effective_magic_dns_suffix();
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

    fn local_machine_names(&self) -> Vec<String> {
        let mut names = Vec::with_capacity(4);
        if let Some(name) = Settings::host_name(&self.shared) {
            names.push(name);
        }
        if let Some(name) = icebow_link::machine_name()
            && !names.iter().any(|n| n.eq_ignore_ascii_case(&name))
        {
            names.push(name);
        }
        let ts = self.tsnet.status();
        if let Some(h) = ts.hostname.filter(|s| !s.trim().is_empty()) {
            names.push(h);
        }
        if let Some(d) = ts.dns_name.filter(|s| !s.trim().is_empty()) {
            names.push(d);
        }
        names
    }

    fn entry_is_local(&self, entry: &HostEntry, machine_names: &[&str]) -> bool {
        if entry.endpoints.iter().any(|ep| rex_endpoint_is_local(ep)) || rex_endpoint_is_local(&entry.host) {
            return true;
        }
        if entry.discovered_from.is_some() {
            return false;
        }
        rex_endpoint_matches_machine(&entry.host, machine_names)
            || entry.endpoints.iter().any(|ep| rex_endpoint_matches_machine(ep, machine_names))
    }

    /// Snapshot of all configured and discovered Rex hosts and their live bridge states (included
    /// in `HostSettings`).
    pub(in crate::host) fn statuses(&self) -> Vec<RexHostStatus> {
        let hosts = self.all_hosts();
        let owned_names = self.local_machine_names();
        let name_refs: Vec<&str> = owned_names.iter().map(String::as_str).collect();
        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        hosts
            .into_iter()
            .map(|entry| {
                let is_local = self.entry_is_local(&entry, &name_refs);
                build_host_status(&entry, runtimes.get(&entry.id), is_local)
            })
            .collect()
    }

    fn status_and_client_for_entry(&self, entry: &HostEntry) -> (RexHostStatus, Option<RexClient>) {
        let owned_names = self.local_machine_names();
        let name_refs: Vec<&str> = owned_names.iter().map(String::as_str).collect();
        let is_local = self.entry_is_local(entry, &name_refs);
        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.get(&entry.id);
        let status = build_host_status(entry, rt, is_local);
        let client = rt.and_then(|r| r.client.clone());
        (status, client)
    }

    fn client_for_host(&self, host_id: &str) -> Option<RexClient> {
        self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get(host_id).and_then(|r| r.client.clone())
    }

    fn active_client_label(&self, host_id: &str) -> String {
        self.runtimes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(host_id)
            .and_then(|r| r.client_label.clone())
            .unwrap_or_else(|| REX_CLIENT_LABEL.to_owned())
    }

    pub(super) fn record_outbound_send(
        &self,
        icebow_session: &SessionId,
        host_id: &str,
        session_id: &str,
        block_id: &str,
    ) {
        let now = Instant::now();
        let mut recent = self.recent_outbound.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|_, ts| now.duration_since(*ts) < RECENT_OUTBOUND_TTL);
        recent.insert((icebow_session.clone(), host_id.to_owned(), session_id.to_owned(), block_id.to_owned()), now);
    }

    pub(super) fn sent_outbound_since(
        &self,
        icebow_session: &SessionId,
        host_id: &str,
        session_id: &str,
        block_id: &str,
        since: Instant,
    ) -> bool {
        let recent = self.recent_outbound.lock().unwrap_or_else(|e| e.into_inner());
        recent
            .get(&(icebow_session.clone(), host_id.to_owned(), session_id.to_owned(), block_id.to_owned()))
            .is_some_and(|ts| *ts >= since)
    }

    pub(super) fn has_recent_outbound(
        &self,
        icebow_session: &SessionId,
        host_id: &str,
        rex_session: Option<&str>,
        rex_block: Option<&str>,
    ) -> bool {
        let Some(rs) = rex_session.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        let now = Instant::now();
        let mut recent = self.recent_outbound.lock().unwrap_or_else(|e| e.into_inner());
        recent.retain(|_, ts| now.duration_since(*ts) < RECENT_OUTBOUND_TTL);
        match rex_block.map(str::trim).filter(|s| !s.is_empty()) {
            Some(rb) => {
                recent.contains_key(&(icebow_session.clone(), host_id.to_owned(), rs.to_owned(), rb.to_owned()))
            }
            None => recent.keys().any(|(sid, hid, s, _)| sid == icebow_session && hid == host_id && s == rs),
        }
    }

    pub(super) fn check_wake_budget(&self, host_id: &str) -> Result<(), String> {
        let now = Instant::now();
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.entry(host_id.to_owned()).or_default();
        while rt.wake_times.front().is_some_and(|t| now.duration_since(*t) > REX_WAKE_WINDOW) {
            rt.wake_times.pop_front();
        }
        if rt.wake_times.len() >= REX_WAKE_LIMIT_PER_MIN {
            return Err(format!(
                "Rate limit exceeded: at most {REX_WAKE_LIMIT_PER_MIN} Rex -> Icebow session wakes per minute."
            ));
        }
        rt.wake_times.push_back(now);
        Ok(())
    }

    pub(super) fn remove_blocked_block(&self, host_id: &str, session_id: &str, block_id: &str) {
        let removed = {
            let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            runtimes
                .get_mut(host_id)
                .is_some_and(|rt| rt.blocked_blocks.remove(&(session_id.to_owned(), block_id.to_owned())))
        };
        if removed {
            self.shared.tell(Change::Settings);
        }
    }

    pub(super) fn remove_blocked_session(&self, host_id: &str, session_id: &str) {
        let removed = {
            let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            runtimes.get_mut(host_id).is_some_and(|rt| {
                let before = rt.blocked_blocks.len();
                rt.blocked_blocks.retain(|(sid, _)| sid != session_id);
                rt.blocked_blocks.len() != before
            })
        };
        if removed {
            self.shared.tell(Change::Settings);
        }
    }

    pub(super) fn set_blocked_block(&self, host_id: &str, session_id: String, block_id: String, is_blocked: bool) {
        let block_key = (session_id, block_id);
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

    pub(super) fn replace_blocked_blocks(
        &self,
        host_id: &str,
        live_blocked: HashSet<(String, String)>,
        session_count: usize,
    ) {
        let changed = {
            let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(rt) = runtimes.get_mut(host_id) {
                let mut diff = false;
                if rt.blocked_blocks != live_blocked {
                    rt.blocked_blocks = live_blocked;
                    diff = true;
                }
                if rt.session_count != session_count {
                    rt.session_count = session_count;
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

    /// Adds or updates a Rex host configuration, persists `<ICEBOW_HOME>/rex.json`, updates the
    /// `tsnet` dial allowlist, and triggers immediate connection when reachable.
    #[cfg(test)]
    pub(in crate::host) fn add_host(
        self: &Arc<Self>,
        label: Option<String>,
        raw_host: String,
        port: Option<u16>,
    ) -> Result<RexHostStatus> {
        self.add_host_with_options(label, raw_host, port, Vec::new(), None)
    }

    /// Adds or updates a Rex host configuration with optional ordered fallback endpoints and host icon.
    pub(in crate::host) fn add_host_with_options(
        self: &Arc<Self>,
        label: Option<String>,
        raw_host: String,
        port: Option<u16>,
        extra_endpoints: Vec<String>,
        icon: Option<String>,
    ) -> Result<RexHostStatus> {
        if let Some(p) = port
            && p == 0
        {
            bail!("Rex port must be between 1 and 65535.");
        }
        let (host, parsed_port) = normalize_rex_endpoint_input(&raw_host)?;
        let port = port.or(parsed_port).unwrap_or(DEFAULT_REX_PORT);
        let suffix = self.effective_magic_dns_suffix();
        if let Ok(parsed) = parse_rex_endpoint(&host, port, suffix.as_deref())
            && parsed.points_into_icebow_home(self.shared.home())
        {
            bail!("Rex Unix socket endpoint must not point inside Icebow's own home directory.");
        }
        let mut normalized_extras = Vec::new();
        for raw_ep in extra_endpoints {
            let t = raw_ep.trim();
            if t.is_empty() {
                continue;
            }
            let (ep, ep_port) = normalize_rex_endpoint_input(t)?;
            let ep = format_fallback_endpoint(ep, ep_port);
            if let Ok(parsed) = parse_rex_endpoint(&ep, port, suffix.as_deref())
                && parsed.points_into_icebow_home(self.shared.home())
            {
                bail!("Rex Unix socket endpoint must not point inside Icebow's own home directory.");
            }
            if !ep.eq_ignore_ascii_case(&host)
                && !normalized_extras.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&ep))
            {
                normalized_extras.push(ep);
            }
        }
        let default_label = default_label_for_endpoint(&host);
        let label =
            label.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).unwrap_or(default_label);
        let explicit_icon = icon.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);

        let (id, sync_key) = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let (id, saved_cfg) = if let Some(existing) =
                configs.iter_mut().find(|c| c.host.eq_ignore_ascii_case(&host) && c.port == port)
            {
                existing.label = label;
                existing.enabled = true;
                if !normalized_extras.is_empty() {
                    existing.endpoints = normalized_extras;
                }
                if explicit_icon.is_some() {
                    existing.icon = explicit_icon;
                }
                let id = existing.id.clone();
                let snapshot = existing.clone();
                save_configs(self.shared.home(), &configs)?;
                (id, snapshot)
            } else {
                let id = make_rex_id(&label, &configs);
                let new_cfg = RexHostConfig {
                    id: id.clone(),
                    label,
                    host,
                    endpoints: normalized_extras,
                    port,
                    enabled: true,
                    notify_blocked: true,
                    icon: explicit_icon,
                };
                configs.push(new_cfg.clone());
                save_configs(self.shared.home(), &configs)?;
                (id, new_cfg)
            };
            let key = portable_rex_spec(&saved_cfg, suffix.as_deref()).map(|(k, ..)| k);
            if let Some(ref k) = key {
                let mut meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
                meta.record_active(k.clone());
                let _ = save_sync_meta(self.shared.home(), &meta);
            }
            (id, key)
        };
        let _ = sync_key;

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

    /// Updates a configured Rex server's display label, icon, and/or ordered endpoints list.
    /// Validates all inputs before mutating in-memory configuration so rejected edits never leave
    /// partial changes behind.
    pub(in crate::host) fn update_host(
        self: &Arc<Self>,
        id: &str,
        label: Option<String>,
        icon: Option<String>,
        endpoints: Option<Vec<String>>,
    ) -> Result<RexHostStatus> {
        let id = id.trim();
        let suffix = self.effective_magic_dns_suffix();
        let mut need_restart = false;
        let updated_id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let Some(pos) = configs.iter().position(|c| c.id == id || c.label.eq_ignore_ascii_case(id)) else {
                bail!("Rex host `{id}` not found.");
            };
            let mut candidate = configs[pos].clone();
            if let Some(new_label) = label {
                let trimmed = new_label.trim();
                if !trimmed.is_empty() {
                    candidate.label = trimmed.to_owned();
                }
            }
            if let Some(new_icon) = icon {
                let trimmed = new_icon.trim();
                candidate.icon = (!trimmed.is_empty()).then(|| trimmed.to_owned());
            }
            if let Some(raw_endpoints) = endpoints {
                let mut primary: Option<(String, Option<u16>)> = None;
                let mut fallbacks: Vec<String> = Vec::new();
                for raw_ep in raw_endpoints {
                    let t = raw_ep.trim();
                    if t.is_empty() {
                        continue;
                    }
                    let (ep, ep_port) = normalize_rex_endpoint_input(t)?;
                    let check_str = format_fallback_endpoint(ep.clone(), ep_port);
                    if let Ok(parsed) = parse_rex_endpoint(&check_str, candidate.port, suffix.as_deref())
                        && parsed.points_into_icebow_home(self.shared.home())
                    {
                        bail!("Rex Unix socket endpoint must not point inside Icebow's own home directory.");
                    }
                    if primary.is_none() {
                        primary = Some((ep, ep_port));
                    } else {
                        let stored = format_fallback_endpoint(ep, ep_port);
                        let (ref prim_host, prim_port) = *primary.as_ref().unwrap();
                        let prim_full = format_fallback_endpoint(prim_host.clone(), prim_port);
                        if !stored.eq_ignore_ascii_case(&prim_full)
                            && !fallbacks.iter().any(|existing: &String| existing.eq_ignore_ascii_case(&stored))
                        {
                            fallbacks.push(stored);
                        }
                    }
                }
                let Some((primary_host, primary_port)) = primary else {
                    bail!("Rex host must keep at least one endpoint.");
                };
                let next_port = primary_port.unwrap_or(candidate.port);
                if candidate.host != primary_host || candidate.port != next_port || candidate.endpoints != fallbacks {
                    candidate.host = primary_host;
                    candidate.port = next_port;
                    candidate.endpoints = fallbacks;
                    need_restart = true;
                }
            }
            let old_key = portable_rex_spec(&configs[pos], suffix.as_deref()).map(|(k, ..)| k);
            let new_key = portable_rex_spec(&candidate, suffix.as_deref()).map(|(k, ..)| k);
            let updated_id = candidate.id.clone();
            let mut next_configs = configs.clone();
            next_configs[pos] = candidate;
            save_configs(self.shared.home(), &next_configs)?;
            *configs = next_configs;
            if old_key.is_some() || new_key.is_some() {
                let mut meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
                if old_key != new_key
                    && let Some(old_k) = old_key
                {
                    meta.record_deleted(old_k);
                }
                if let Some(new_k) = new_key {
                    meta.record_active(new_k);
                }
                let _ = save_sync_meta(self.shared.home(), &meta);
            }
            updated_id
        };

        if need_restart {
            self.pairing.sync_allowed_tsnet_targets();
            self.restart_host_task(&updated_id);
        }
        self.config_notify.notify_one();
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();

        self.statuses()
            .into_iter()
            .find(|s| s.id == updated_id)
            .ok_or_else(|| anyhow::anyhow!("Rex host `{updated_id}` not found after updating"))
    }

    pub(in crate::host) fn remove_host(self: &Arc<Self>, id: &str) -> Result<()> {
        let id = id.trim();
        let suffix = self.effective_magic_dns_suffix();
        let removed_id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let found = configs
                .iter()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
                .cloned();
            if let Some(ref removed_cfg) = found {
                configs.retain(|c| c.id != removed_cfg.id);
                save_configs(self.shared.home(), &configs)?;
                if let Some((sync_key, ..)) = portable_rex_spec(removed_cfg, suffix.as_deref()) {
                    let mut meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
                    meta.record_deleted(sync_key);
                    let _ = save_sync_meta(self.shared.home(), &meta);
                }
            }
            found.map(|c| c.id)
        };
        let Some(removed_id) = removed_id else {
            bail!("Rex host `{id}` not found.");
        };
        self.stop_host_task(&removed_id);
        self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).remove(&removed_id);
        self.clear_discovered_for_parent(&removed_id);
        {
            let prefix = format!("{removed_id}::");
            let mut overrides = self.discovered_overrides.lock().unwrap_or_else(|e| e.into_inner());
            let before = overrides.len();
            overrides.retain(|k, _| !k.starts_with(&prefix));
            if overrides.len() != before {
                let _ = save_discovered_overrides(self.shared.home(), &overrides);
            }
        }
        self.pairing.sync_allowed_tsnet_targets();
        self.config_notify.notify_one();
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();
        Ok(())
    }

    pub(in crate::host) fn set_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<RexHostStatus> {
        let suffix = self.effective_magic_dns_suffix();
        let (resolved_id, is_configured) = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cfg) = configs
                .iter_mut()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
            {
                cfg.enabled = enabled;
                let resolved_id = cfg.id.clone();
                let sync_key = portable_rex_spec(cfg, suffix.as_deref()).map(|(k, ..)| k);
                save_configs(self.shared.home(), &configs)?;
                if let Some(k) = sync_key {
                    let mut meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
                    meta.record_active(k);
                    let _ = save_sync_meta(self.shared.home(), &meta);
                }
                (resolved_id, true)
            } else {
                drop(configs);
                let (id, override_key, notify_blocked) = {
                    let mut discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(entry) = discovered.iter_mut().find(|h| h.matches(id)) else {
                        bail!("Rex host `{id}` not found.");
                    };
                    entry.enabled = enabled;
                    let okey = entry
                        .parent_id
                        .as_deref()
                        .map(|pid| discovered_override_key(pid, entry.rex_entry_id.as_deref(), &entry.label));
                    (entry.id.clone(), okey, entry.notify_blocked)
                };
                if let Some(okey) = override_key {
                    let mut overrides = self.discovered_overrides.lock().unwrap_or_else(|e| e.into_inner());
                    overrides.insert(okey, DiscoveredHostOverride { enabled, notify_blocked });
                    let _ = save_discovered_overrides(self.shared.home(), &overrides);
                }
                (id, false)
            }
        };

        if !enabled {
            self.stop_host_task(&resolved_id);
            if is_configured {
                self.clear_discovered_for_parent(&resolved_id);
            }
        } else if let Some(hub) = self.stream_hub.get() {
            let label = self.all_hosts().into_iter().find(|h| h.id == resolved_id).map(|h| h.label);
            hub.wake_host(&resolved_id, label.as_deref());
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
        let suffix = self.effective_magic_dns_suffix();
        let resolved_id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cfg) = configs
                .iter_mut()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
            {
                cfg.notify_blocked = notify_blocked;
                let resolved_id = cfg.id.clone();
                let sync_key = portable_rex_spec(cfg, suffix.as_deref()).map(|(k, ..)| k);
                save_configs(self.shared.home(), &configs)?;
                if let Some(k) = sync_key {
                    let mut meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
                    meta.record_active(k);
                    let _ = save_sync_meta(self.shared.home(), &meta);
                }
                resolved_id
            } else {
                drop(configs);
                let (id, override_key, enabled) = {
                    let mut discovered = self.discovered.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(entry) = discovered.iter_mut().find(|h| h.matches(id)) else {
                        bail!("Rex host `{id}` not found.");
                    };
                    entry.notify_blocked = notify_blocked;
                    let okey = entry
                        .parent_id
                        .as_deref()
                        .map(|pid| discovered_override_key(pid, entry.rex_entry_id.as_deref(), &entry.label));
                    (entry.id.clone(), okey, entry.enabled)
                };
                if let Some(okey) = override_key {
                    let mut overrides = self.discovered_overrides.lock().unwrap_or_else(|e| e.into_inner());
                    overrides.insert(okey, DiscoveredHostOverride { enabled, notify_blocked });
                    let _ = save_discovered_overrides(self.shared.home(), &overrides);
                }
                id
            }
        };
        self.shared.tell(Change::Settings);

        self.statuses()
            .into_iter()
            .find(|s| s.id == resolved_id)
            .ok_or_else(|| anyhow::anyhow!("Rex host `{resolved_id}` not found"))
    }

    /// Builds the portable cross-device LWW snapshot of user-configured routable Rex servers and
    /// tombstones included in `SharedConfig`. Purely machine-local (`unix://`, loopback) servers
    /// stay scoped to this host and are omitted.
    pub(in crate::host) fn synced_snapshot(&self) -> BTreeMap<String, SyncedRexHost> {
        let suffix = self.effective_magic_dns_suffix();
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
        let meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = BTreeMap::new();
        for cfg in configs.iter() {
            let Some((key, primary_host, primary_port, extra_endpoints)) = portable_rex_spec(cfg, suffix.as_deref())
            else {
                continue;
            };
            let updated_ms = meta.updated_ms.get(&key).copied().unwrap_or(1).max(1);
            out.insert(
                key,
                SyncedRexHost {
                    updated_ms,
                    label: cfg.label.clone(),
                    host: primary_host,
                    endpoints: extra_endpoints,
                    port: primary_port,
                    enabled: cfg.enabled,
                    notify_blocked: cfg.notify_blocked,
                    icon: cfg.icon.clone(),
                    deleted: false,
                },
            );
        }
        for (key, ts) in &meta.tombstones {
            if !out.contains_key(key) && *ts > 0 {
                out.insert(key.clone(), SyncedRexHost { updated_ms: *ts, deleted: true, ..Default::default() });
            }
        }
        out
    }

    /// Applies incoming synced Rex servers and tombstones from `SharedConfig` using LWW rules.
    /// Returns `true` when local configuration or sync metadata changed.
    pub(in crate::host) fn apply_synced(self: &Arc<Self>, incoming: &BTreeMap<String, SyncedRexHost>) -> Result<bool> {
        let suffix = self.effective_magic_dns_suffix();
        let mut to_stop: Vec<(String, bool)> = Vec::new();
        let mut to_clear_discovered: Vec<(String, bool)> = Vec::new();
        let mut to_restart: Vec<String> = Vec::new();
        let (configs_changed, meta_changed) = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let mut meta = self.sync_meta.lock().unwrap_or_else(|e| e.into_inner());
            let mut configs_changed = false;
            let mut meta_changed = false;

            for (raw_key, entry) in incoming {
                if entry.updated_ms == 0 {
                    continue;
                }
                let key = raw_key.trim().to_ascii_lowercase();
                if key.is_empty() {
                    continue;
                }
                let local_idx = configs.iter().position(|c| config_matches_sync_key(c, &key, suffix.as_deref()));
                let local_key = local_idx
                    .and_then(|i| portable_rex_spec(&configs[i], suffix.as_deref()).map(|(k, ..)| k))
                    .unwrap_or_else(|| key.clone());
                let local_ts =
                    meta.prev_ts(&key).max(meta.prev_ts(&local_key)).max(if local_idx.is_some() { 1 } else { 0 });
                if entry.updated_ms < local_ts {
                    continue;
                }

                if entry.deleted {
                    if let Some(idx) = local_idx {
                        let removed = configs.remove(idx);
                        to_stop.push((removed.id.clone(), true));
                        to_clear_discovered.push((removed.id.clone(), true));
                        configs_changed = true;
                    }
                    if meta.updated_ms.remove(&key).is_some() {
                        meta_changed = true;
                    }
                    if local_key != key && meta.updated_ms.remove(&local_key).is_some() {
                        meta_changed = true;
                    }
                    if meta.tombstones.get(&key).copied() != Some(entry.updated_ms) {
                        meta.tombstones.insert(key.clone(), entry.updated_ms);
                        meta_changed = true;
                    }
                    continue;
                }

                // Validate incoming endpoints and strictly reject machine-local transports so a
                // remote peer can never inject a local unix:// socket or loopback URL here.
                if entry.port == 0 {
                    continue;
                }
                let Ok((norm_host, parsed_port)) = normalize_rex_endpoint_input(&entry.host) else {
                    continue;
                };
                if rex_endpoint_is_local(&norm_host) {
                    continue;
                }
                let next_port = parsed_port.unwrap_or(entry.port);
                if let Ok(parsed) = parse_rex_endpoint(&norm_host, next_port, suffix.as_deref())
                    && parsed.points_into_icebow_home(self.shared.home())
                {
                    continue;
                }
                let mut norm_fallbacks: Vec<String> = Vec::new();
                for raw_ep in &entry.endpoints {
                    let t = raw_ep.trim();
                    if t.is_empty() || rex_endpoint_is_local(t) {
                        continue;
                    }
                    let Ok((ep, ep_port)) = normalize_rex_endpoint_input(t) else { continue };
                    let formatted = format_fallback_endpoint(ep, ep_port);
                    if rex_endpoint_is_local(&formatted) {
                        continue;
                    }
                    if let Ok(parsed) = parse_rex_endpoint(&formatted, next_port, suffix.as_deref())
                        && parsed.points_into_icebow_home(self.shared.home())
                    {
                        continue;
                    }
                    if !formatted.eq_ignore_ascii_case(&norm_host)
                        && !norm_fallbacks.iter().any(|existing| existing.eq_ignore_ascii_case(&formatted))
                    {
                        norm_fallbacks.push(formatted);
                    }
                }
                let label = {
                    let trimmed = entry.label.trim();
                    if trimmed.is_empty() { default_label_for_endpoint(&norm_host) } else { trimmed.to_owned() }
                };
                let icon = entry.icon.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);

                if let Some(idx) = local_idx {
                    let existing = &mut configs[idx];
                    let prev_cfg = existing.clone();
                    if rex_endpoint_is_local(&existing.host) {
                        // Preserve this computer's local primary endpoint (e.g. unix:// socket)
                        // while syncing its routable fallback endpoints and metadata.
                        let mut merged_eps: Vec<String> =
                            existing.endpoints.iter().filter(|ep| rex_endpoint_is_local(ep)).cloned().collect();
                        let primary_fb = format_fallback_endpoint(
                            norm_host.clone(),
                            (next_port != DEFAULT_REX_PORT).then_some(next_port),
                        );
                        if !merged_eps.iter().any(|e| e.eq_ignore_ascii_case(&primary_fb)) {
                            merged_eps.push(primary_fb);
                        }
                        for fb in norm_fallbacks {
                            if !merged_eps.iter().any(|e| e.eq_ignore_ascii_case(&fb)) {
                                merged_eps.push(fb);
                            }
                        }
                        existing.endpoints = merged_eps;
                    } else {
                        existing.host = norm_host;
                        existing.port = next_port;
                        existing.endpoints = norm_fallbacks;
                    }
                    existing.label = label;
                    existing.icon = icon;
                    existing.enabled = entry.enabled;
                    existing.notify_blocked = entry.notify_blocked;

                    let cfg_diff = *existing != prev_cfg;
                    if cfg_diff {
                        configs_changed = true;
                        let endpoints_or_enable_changed = existing.host != prev_cfg.host
                            || existing.port != prev_cfg.port
                            || existing.endpoints != prev_cfg.endpoints
                            || existing.enabled != prev_cfg.enabled;
                        if endpoints_or_enable_changed {
                            if !existing.enabled {
                                to_stop.push((existing.id.clone(), false));
                                to_clear_discovered.push((existing.id.clone(), false));
                            } else {
                                to_restart.push(existing.id.clone());
                            }
                        }
                    }
                } else {
                    let id = make_rex_id(&label, &configs);
                    let enabled = entry.enabled;
                    configs.push(RexHostConfig {
                        id: id.clone(),
                        label,
                        host: norm_host,
                        endpoints: norm_fallbacks,
                        port: next_port,
                        enabled,
                        notify_blocked: entry.notify_blocked,
                        icon,
                    });
                    configs_changed = true;
                    if enabled {
                        to_restart.push(id);
                    }
                }

                if meta.tombstones.remove(&key).is_some() {
                    meta_changed = true;
                }
                if meta.updated_ms.get(&key).copied() != Some(entry.updated_ms) {
                    meta.updated_ms.insert(key, entry.updated_ms);
                    meta_changed = true;
                }
            }

            if configs_changed {
                save_configs(self.shared.home(), &configs)?;
            }
            if meta_changed {
                let _ = save_sync_meta(self.shared.home(), &meta);
            }
            (configs_changed, meta_changed)
        };

        for (id, remove_runtime) in to_stop {
            self.stop_host_task(&id);
            if remove_runtime {
                self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            }
        }
        for (id, purge_overrides) in to_clear_discovered {
            self.clear_discovered_for_parent(&id);
            if purge_overrides {
                let prefix = format!("{id}::");
                let mut overrides = self.discovered_overrides.lock().unwrap_or_else(|e| e.into_inner());
                let before = overrides.len();
                overrides.retain(|k, _| !k.starts_with(&prefix));
                if overrides.len() != before {
                    let _ = save_discovered_overrides(self.shared.home(), &overrides);
                }
            }
        }
        for id in to_restart {
            self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).entry(id.clone()).or_default();
            self.restart_host_task(&id);
        }
        if configs_changed {
            self.pairing.sync_allowed_tsnet_targets();
            self.config_notify.notify_one();
            self.schedule_list_refresh();
        }
        Ok(configs_changed || meta_changed)
    }

    /// Queries peers currently visible on Icebow's built-in Tailscale tailnet.
    pub(in crate::host) async fn tailnet_peers(&self) -> Result<Vec<TailscalePeer>> {
        let mut peers = self.tsnet.peers().await?;
        peers.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.hostname.cmp(&b.hostname)));
        Ok(peers)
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
        let suffix = self.effective_magic_dns_suffix();
        let hosts = self.all_hosts();
        let desired_ids: HashSet<String> =
            hosts.iter().filter(|h| h.can_dial(tsnet_running, suffix.as_deref())).map(|h| h.id.clone()).collect();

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
        let suffix = self.effective_magic_dns_suffix();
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
        if let Some(hub) = self.stream_hub.get() {
            let label = self.all_hosts().into_iter().find(|h| h.id == id).map(|h| h.label);
            hub.wake_host(id, label.as_deref());
        }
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
                rt.server_host_id = None;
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
    /// (such as cloud machines added via SSH or Tailscale in Rex) as live Icebow Rex targets.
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
            None => {
                let probed = client
                    .call("server.status", json!({}), Duration::from_secs(3))
                    .await
                    .ok()
                    .and_then(|v| v["host_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned));
                if let Some(ref id) = probed
                    && let Some(rt) = self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get_mut(parent_id)
                    && rt.server_host_id.is_none()
                {
                    rt.server_host_id = Some(id.clone());
                }
                probed
            }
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
        // Guard against an in-flight `hosts.list` RPC completing after the parent server was
        // removed or paused, which would otherwise re-insert orphaned discovered children.
        let Some(parent_cfg) = configured.iter().find(|c| c.id == parent_id && c.enabled) else {
            return;
        };
        let suffix = self.effective_magic_dns_suffix();
        let parent_is_local = parse_rex_endpoint(&parent_cfg.host, parent_cfg.port, suffix.as_deref())
            .ok()
            .is_some_and(|ep| ep.is_local_machine_endpoint());
        let saved_overrides = self.discovered_overrides.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let configured_server_ids: HashSet<String> = {
            let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            configured.iter().filter_map(|c| runtimes.get(&c.id).and_then(|r| r.server_host_id.clone())).collect()
        };
        let icebow_home = self.shared.home();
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
                    .filter(|raw| {
                        parse_rex_endpoint(raw, DEFAULT_REX_PORT, suffix.as_deref())
                            .is_ok_and(|ep| ep.is_allowed_for_discovered_child(parent_is_local, icebow_home))
                    })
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
                let already_configured = remote_host_id
                    .as_deref()
                    .is_some_and(|rid| configured_server_ids.contains(rid))
                    || configured.iter().any(|c| {
                        c.label.eq_ignore_ascii_case(label)
                            || endpoints.iter().any(|ep| {
                                ep.eq_ignore_ascii_case(&c.host)
                                    || parse_rex_endpoint(ep, DEFAULT_REX_PORT, suffix.as_deref()).ok().is_some_and(
                                        |parsed| {
                                            parse_rex_endpoint(&c.host, c.port, suffix.as_deref()).ok() == Some(parsed)
                                        },
                                    )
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

                let okey = discovered_override_key(parent_id, rex_entry_id.as_deref(), label);
                let persisted = saved_overrides.get(&okey).copied();
                let (id, enabled, notify_blocked, endpoints_changed) = match existing {
                    Some(prev) => {
                        let ep_changed = prev.endpoints != endpoints;
                        (prev.id.clone(), prev.enabled, prev.notify_blocked, ep_changed)
                    }
                    None => {
                        let en = persisted.is_none_or(|o| o.enabled);
                        let nb = persisted.is_none_or(|o| o.notify_blocked);
                        (make_rex_id_among(label, &used_ids), en, nb, false)
                    }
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
                let suffix = this.effective_magic_dns_suffix();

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
                let mut auth_err: Option<String> = None;
                let mut last_err: Option<String> = None;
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
                                let client = bridge.client_for_host(&pid);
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
                            let msg = format!("{err:#}");
                            if auth_err.is_none() && !icebow_proto::extract_https_urls(&msg).is_empty() {
                                auth_err = Some(msg.clone());
                            }
                            last_err = Some(msg);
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
                                    bridge
                                        .sync_discovered_hosts(&sync_id, &sync_label, self_host_id, &sync_client)
                                        .await;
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
                            auth_err.or(last_err).or_else(|| Some("Could not connect to Rex server.".to_owned())),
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
        if !self.all_hosts().iter().any(|h| h.id == id) {
            return;
        }
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.entry(id.to_owned()).or_default();
        rt.state = state;
        rt.client = client;
        rt.data_target = data_target;
        let mut auto_fill_welcome: Option<(Option<String>, Option<String>)> = None;
        if let Some(w) = welcome {
            rt.client_id = w.client_id;
            rt.client_label = Some(w.client_label);
            if w.server_host_id.is_some() {
                rt.server_host_id = w.server_host_id;
            }
            if w.reconnect_token.is_some() {
                rt.reconnect_token = w.reconnect_token;
            }
            if w.server_name.is_some() || w.server_icon.is_some() {
                auto_fill_welcome = Some((w.server_name, w.server_icon));
            }
        } else if state != RexHostState::Connected {
            rt.session_count = 0;
            rt.blocked_blocks.clear();
            rt.client_label = None;
            rt.server_host_id = None;
        }
        rt.error = error;
        drop(runtimes);
        if state == RexHostState::Connected
            && let Some((server_name, server_icon)) = auto_fill_welcome
        {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cfg) = configs.iter_mut().find(|c| c.id == id) {
                let mut dirty = false;
                if let Some(name) = server_name.filter(|s| !s.trim().is_empty()) {
                    let default_lbl = default_label_for_endpoint(&cfg.host);
                    if cfg.label.eq_ignore_ascii_case(&default_lbl) || cfg.label.eq_ignore_ascii_case(&cfg.host) {
                        cfg.label = name;
                        dirty = true;
                    }
                }
                if cfg.icon.is_none() {
                    if let Some(icon) = server_icon.filter(|s| !s.trim().is_empty()) {
                        cfg.icon = Some(icon);
                        dirty = true;
                    } else {
                        let suggested = icebow_proto::suggest_rex_host_icon(
                            &cfg.host,
                            &cfg.label,
                            rex_endpoint_is_local(&cfg.host),
                        );
                        cfg.icon = Some(suggested.to_owned());
                        dirty = true;
                    }
                }
                if dirty {
                    let _ = save_configs(self.shared.home(), &configs);
                }
            }
        }
        if state != RexHostState::Connected {
            self.clear_watches_for_host(id);
        }
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();
    }
}

fn portable_rex_spec(
    cfg: &RexHostConfig,
    magic_dns_suffix: Option<&str>,
) -> Option<(String, String, u16, Vec<String>)> {
    if !rex_endpoint_is_local(&cfg.host) {
        let key = canonical_rex_sync_key(&cfg.host, cfg.port, magic_dns_suffix)?;
        let extras: Vec<String> = cfg.endpoints.iter().filter(|ep| !rex_endpoint_is_local(ep)).cloned().collect();
        return Some((key, cfg.host.clone(), cfg.port, extras));
    }
    let mut routable = cfg.endpoints.iter().filter(|ep| !rex_endpoint_is_local(ep));
    let first = routable.next()?;
    let (primary_host, parsed_port) = normalize_rex_endpoint_input(first).ok()?;
    let primary_port = parsed_port.unwrap_or(cfg.port);
    let key = canonical_rex_sync_key(&primary_host, primary_port, magic_dns_suffix)?;
    let extras: Vec<String> = routable.cloned().collect();
    Some((key, primary_host, primary_port, extras))
}

fn sync_keys_match(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    let (Some((ha, pa)), Some((hb, pb))) = (a.rsplit_once(':'), b.rsplit_once(':')) else {
        return false;
    };
    if pa != pb || ha.contains("://") || hb.contains("://") {
        return false;
    }
    if !ha.contains('.') && hb.ends_with(".ts.net") {
        return hb.split('.').next().is_some_and(|short| short.eq_ignore_ascii_case(ha));
    }
    if !hb.contains('.') && ha.ends_with(".ts.net") {
        return ha.split('.').next().is_some_and(|short| short.eq_ignore_ascii_case(hb));
    }
    false
}

fn config_matches_sync_key(cfg: &RexHostConfig, key: &str, magic_dns_suffix: Option<&str>) -> bool {
    if let Some((cfg_key, ..)) = portable_rex_spec(cfg, magic_dns_suffix)
        && sync_keys_match(&cfg_key, key)
    {
        return true;
    }
    cfg.endpoints
        .iter()
        .any(|ep| canonical_rex_sync_key(ep, cfg.port, magic_dns_suffix).is_some_and(|k| sync_keys_match(&k, key)))
}

fn format_fallback_endpoint(ep: String, explicit_port: Option<u16>) -> String {
    if let Some(p) = explicit_port
        && !ep.contains("://")
        && !ep.starts_with('/')
    {
        return format!("{ep}:{p}");
    }
    ep
}

fn machine_client_label() -> String {
    sanitize_client_label(icebow_link::machine_name().as_deref().unwrap_or_default())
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
