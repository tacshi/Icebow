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
mod query;
mod stream;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

use alton_link::{TsnetStream, TsnetSupervisor};
use alton_proto::{
    DEFAULT_REX_PORT, EmbeddedTailscaleState, Event, Item, RexHostConfig, RexHostDetail, RexHostState, RexHostStatus,
    RexListSnapshot, RexPaneSnapshot, RexSessionInfo, Saying, SessionId, SessionState, SessionSummary, TailscalePeer,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

use self::{
    client::{
        BlockEventCallback, ListChangedCallback, PerformHandler, RexBlockEvent, RexBlockEventKind, RexClient,
        RexPerformReply, RexPerformRequest,
    },
    config::{
        active_magic_dns_suffix, format_inbound_rex_message, load_configs, make_rex_id, matches_host,
        normalize_rex_host, resolve_rex_host, save_configs, tail_lines,
    },
    query::{fetch_rex_sessions, fetch_terminal_meta, resolve_rex_block},
    stream::{REX_TERMINAL_SUBPROTOCOL, RexTerminalStream, decode_ticket},
};

/// Active live `rex.data.terminal.v1` stream for a watched Rex terminal block.
pub(crate) struct RexLiveStream {
    pub host_id: String,
    pub session_id: String,
    pub block_id: String,
    pub dial_host: String,
    pub port: u16,
    stream: RexTerminalStream<tokio_rustls::client::TlsStream<TsnetStream>>,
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
use super::{Pairing, Pushes};
use crate::host::shared::{Change, Shared};

const REX_CLIENT_LABEL: &str = "alton";
const REX_RPC_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REX_WAIT_SECONDS: u64 = 25;
const MAX_REX_READ_LINES: usize = 1000;
const DEFAULT_REX_READ_LINES: usize = 120;
const REX_WAKE_WINDOW: Duration = Duration::from_secs(60);
const REX_WAKE_LIMIT_PER_MIN: usize = 12;
const REX_SUBMIT_PAUSE: Duration = Duration::from_millis(40);
const REX_WATCH_TTL: Duration = Duration::from_secs(15 * 60);
const REX_WATCH_TAIL_LINES: usize = 80;
const REX_BLOCKED_PUSH_COOLDOWN: Duration = Duration::from_secs(10);
const REX_LIST_REFRESH_DEBOUNCE: Duration = Duration::from_millis(150);
const MAX_REX_SESSION_LABEL_CHARS: usize = 128;

#[derive(Debug, Clone)]
struct BlockWatch {
    alton_session: SessionId,
    host_label: String,
    session_label: String,
    block_label: String,
    created_at: Instant,
    saw_working: bool,
}

#[derive(Default)]
struct HostRuntime {
    state: RexHostState,
    client: Option<RexClient>,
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

/// Manages persisted Rex server targets, their built-in `tsnet` control connections, outbound
/// Alton → Rex calls, and inbound Rex → Alton action requests.
pub(in crate::host) struct RexBridge {
    shared: Arc<Shared>,
    pairing: Arc<Pairing>,
    tsnet: Arc<TsnetSupervisor>,
    session_sender: std::sync::OnceLock<SessionSender>,
    pushes: std::sync::OnceLock<Weak<Pushes>>,
    configs: Mutex<Vec<RexHostConfig>>,
    runtimes: Mutex<HashMap<String, HostRuntime>>,
    tasks: Mutex<HashMap<String, tokio::task::JoinHandle<()>>>,
    watches: Mutex<HashMap<(String, String, String), BlockWatch>>,
    blocked_pushed: Mutex<HashMap<(String, String, String), (Instant, String)>>,
    pane_events: broadcast::Sender<(String, String, String)>,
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
        Arc::new(Self {
            shared,
            pairing,
            tsnet,
            session_sender: std::sync::OnceLock::new(),
            pushes: std::sync::OnceLock::new(),
            configs: Mutex::new(configs),
            runtimes: Mutex::new(runtimes),
            tasks: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashMap::new()),
            blocked_pushed: Mutex::new(HashMap::new()),
            pane_events,
            config_notify: Arc::new(Notify::new()),
            list_refresh: Arc::new(Notify::new()),
            allow_anonymous_requesters: false,
        })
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

    /// Returns canonical `<host>:<port>` targets for every enabled Rex host so `Pairing` can push
    /// them into `alton-tsnet`'s SSRF dial allowlist alongside paired Alton peers.
    pub(in crate::host) fn allowed_tsnet_targets(&self) -> Vec<String> {
        let suffix = active_magic_dns_suffix(&self.tsnet.status());
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for cfg in configs.iter().filter(|c| c.enabled) {
            if let Ok(resolved) = resolve_rex_host(&cfg.host, suffix.as_deref()) {
                let target = format!("{resolved}:{}", cfg.port);
                if !out.iter().any(|existing| existing == &target) {
                    out.push(target);
                }
            }
        }
        out
    }

    /// Snapshot of all configured Rex hosts and their live bridge states (included in `HostSettings`).
    pub(in crate::host) fn statuses(&self) -> Vec<RexHostStatus> {
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        configs
            .into_iter()
            .map(|cfg| {
                let rt = runtimes.get(&cfg.id);
                RexHostStatus {
                    id: cfg.id,
                    label: cfg.label,
                    host: cfg.host,
                    port: cfg.port,
                    enabled: cfg.enabled,
                    notify_blocked: cfg.notify_blocked,
                    state: rt.map_or(RexHostState::Disconnected, |r| r.state),
                    client_label: rt.and_then(|r| {
                        (r.state == RexHostState::Connected)
                            .then(|| r.client_label.clone().unwrap_or_else(|| REX_CLIENT_LABEL.to_owned()))
                    }),
                    client_id: rt.and_then(|r| r.client_id.clone()),
                    session_count: rt.map_or(0, |r| r.session_count),
                    blocked_count: rt.map_or(0, |r| r.blocked_blocks.len()),
                    error: rt.and_then(|r| r.error.clone()),
                }
            })
            .collect()
    }

    /// Adds or updates a Rex host configuration, persists `<ALTON_HOME>/rex.json`, updates the
    /// `tsnet` dial allowlist, and triggers immediate connection when built-in Tailscale is running.
    pub(in crate::host) fn add_host(
        self: &Arc<Self>,
        label: Option<String>,
        raw_host: String,
        port: Option<u16>,
    ) -> Result<RexHostStatus> {
        let port = port.unwrap_or(DEFAULT_REX_PORT);
        if port == 0 {
            bail!("Rex port must be between 1 and 65535.");
        }
        let host = normalize_rex_host(&raw_host)?;
        let default_label = host.split('.').next().unwrap_or(&host).to_owned();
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
                let id = make_rex_id(&host, &configs);
                configs.push(RexHostConfig { id: id.clone(), label, host, port, enabled: true, notify_blocked: true });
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
        let removed = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let before = configs.len();
            configs.retain(|c| c.id != id && !c.label.eq_ignore_ascii_case(id) && !c.host.eq_ignore_ascii_case(id));
            let changed = configs.len() != before;
            if changed {
                save_configs(self.shared.home(), &configs)?;
            }
            changed
        };
        if !removed {
            bail!("Rex host `{id}` not found.");
        }
        self.stop_host_task(id);
        self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        self.pairing.sync_allowed_tsnet_targets();
        self.config_notify.notify_one();
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();
        Ok(())
    }

    pub(in crate::host) fn set_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<RexHostStatus> {
        let resolved_id = {
            let mut configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            let Some(cfg) = configs
                .iter_mut()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
            else {
                bail!("Rex host `{id}` not found.");
            };
            cfg.enabled = enabled;
            let resolved_id = cfg.id.clone();
            save_configs(self.shared.home(), &configs)?;
            resolved_id
        };

        if !enabled {
            self.stop_host_task(&resolved_id);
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
            let Some(cfg) = configs
                .iter_mut()
                .find(|c| c.id == id || c.label.eq_ignore_ascii_case(id) || c.host.eq_ignore_ascii_case(id))
            else {
                bail!("Rex host `{id}` not found.");
            };
            cfg.notify_blocked = notify_blocked;
            let resolved_id = cfg.id.clone();
            save_configs(self.shared.home(), &configs)?;
            resolved_id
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

    /// Lists configured Rex hosts and, for every connected host, its live sessions and terminal
    /// blocks (including title, pwd, and OSC 7501 program status) as a typed [`RexListSnapshot`].
    pub(in crate::host) async fn list_snapshot(self: &Arc<Self>, host_filter: Option<&str>) -> Result<RexListSnapshot> {
        let filter = host_filter.map(str::trim).filter(|s| !s.is_empty());
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let matched: Vec<RexHostConfig> =
            configs.into_iter().filter(|cfg| filter.is_none_or(|f| matches_host(cfg, f))).collect();

        if let Some(f) = filter
            && matched.is_empty()
        {
            bail!("No configured Rex host matches `{f}`. Add it in Settings -> Network -> Rex.");
        }

        let mut hosts_out = Vec::with_capacity(matched.len());
        for cfg in matched {
            let (status, client_opt) = {
                let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
                let rt = runtimes.get(&cfg.id);
                let status = RexHostStatus {
                    id: cfg.id.clone(),
                    label: cfg.label.clone(),
                    host: cfg.host.clone(),
                    port: cfg.port,
                    enabled: cfg.enabled,
                    notify_blocked: cfg.notify_blocked,
                    state: rt.map_or(RexHostState::Disconnected, |r| r.state),
                    client_label: rt.and_then(|r| {
                        (r.state == RexHostState::Connected)
                            .then(|| r.client_label.clone().unwrap_or_else(|| REX_CLIENT_LABEL.to_owned()))
                    }),
                    client_id: rt.and_then(|r| r.client_id.clone()),
                    session_count: rt.map_or(0, |r| r.session_count),
                    blocked_count: rt.map_or(0, |r| r.blocked_blocks.len()),
                    error: rt.and_then(|r| r.error.clone()),
                };
                let client = rt.and_then(|r| r.client.clone());
                (status, client)
            };

            let mut sessions = Vec::new();
            let mut query_error = None;
            if let Some(client) = client_opt {
                match fetch_rex_sessions(&client).await {
                    Ok(list) => {
                        self.sync_blocked_from_sessions(&cfg.id, &list);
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
            });
        }

        let sample_label =
            hosts_out.iter().find_map(|h| h.client_label.as_deref()).unwrap_or(REX_CLIENT_LABEL).to_owned();
        Ok(RexListSnapshot {
            hosts: hosts_out,
            rex_reply_hint: format!(
                "From any Rex pane, call `rex -C {sample_label} actions` or `rex -C {sample_label} do alton.message_session session=<id> message=... --json`."
            ),
        })
    }

    /// Lists configured Rex hosts and, for every connected host, its live sessions and terminal
    /// blocks (including title, pwd, and OSC 7501 program status).
    pub(in crate::host) async fn list(self: &Arc<Self>, host_filter: Option<&str>) -> Result<Value> {
        let snap = self.list_snapshot(host_filter).await?;
        Ok(serde_json::to_value(snap)?)
    }

    /// Sends text/instructions to a Rex terminal block, optionally pressing Enter (`\r`) to submit,
    /// appending a reply hint for coding agents, and arming an OSC 7501 auto-wake watch so the
    /// calling Alton session is woken automatically when the Rex pane transitions to done/blocked/error.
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
    ) -> Result<Value> {
        if message.is_empty() {
            bail!("message_rex needs a non-empty `message`.");
        }
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();
        let target = resolve_rex_block(&client, session, block).await?;

        let wire_text = if include_reply_hint && let Some(sid) = from_session {
            format!(
                "{message}\n(To reply back to Alton session {0}, run: rex -C {active_label} do alton.message_session session={0} message=\"...\")",
                sid.0
            )
        } else {
            message.to_owned()
        };

        let write_resp = client
            .call(
                "com.superlogical.terminal.write",
                json!({
                    "session_id": target.session_id,
                    "block_id": target.block_id,
                    "args": { "data": wire_text },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("write message to Rex terminal")?;
        let mut bytes_written = write_resp["bytes_written"].as_u64().unwrap_or(wire_text.len() as u64);

        let mut submitted = false;
        if submit && !wire_text.ends_with('\r') && !wire_text.ends_with('\n') {
            tokio::time::sleep(REX_SUBMIT_PAUSE).await;
            let enter_resp = client
                .call(
                    "com.superlogical.terminal.write",
                    json!({
                        "session_id": target.session_id,
                        "block_id": target.block_id,
                        "args": { "data": "\r" },
                    }),
                    REX_RPC_TIMEOUT,
                )
                .await
                .context("send Enter to Rex terminal")?;
            bytes_written += enter_resp["bytes_written"].as_u64().unwrap_or(1);
            submitted = true;
        }

        let mut watching_status = false;
        if notify_on_done
            && submit
            && let Some(alton_sid) = from_session
        {
            self.arm_block_watch(
                cfg.id.clone(),
                cfg.label.clone(),
                target.session_id.clone(),
                target.session_label.clone(),
                target.block_id.clone(),
                target.block_label.clone(),
                alton_sid.clone(),
            );
            watching_status = true;
        }

        let _ = self.pane_events.send((cfg.id.clone(), target.session_id.clone(), target.block_id.clone()));

        Ok(json!({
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
        }))
    }

    /// Creates a new Rex session with one terminal block (`com.superlogical.terminal.shell`),
    /// optionally labeled, started in `cwd`, and running an initial `command`. When invoked from
    /// an Alton session, sets `ALTON_SESSION`/`ALTON_REX_CLIENT` (plus `ALTON_REPLY_HINT` when
    /// `include_reply_hint` is true) and optionally arms an OSC 7501 auto-wake watch.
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
    ) -> Result<Value> {
        let (cfg, client) = self.connected_client(host)?;
        let active_label = client.welcome().client_label.clone();
        let reply_hint = if include_reply_hint && let Some(sid) = from_session {
            Some(format!("rex -C {active_label} do alton.message_session session={} message=\"...\"", sid.0))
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

        let mut watching_status = false;
        if notify_on_done && let Some(alton_sid) = from_session {
            self.arm_block_watch(
                cfg.id.clone(),
                cfg.label.clone(),
                session_id.clone(),
                session_label.clone(),
                block_id.clone(),
                block_label.clone(),
                alton_sid.clone(),
            );
            watching_status = true;
        }

        let _ = self.pane_events.send((cfg.id.clone(), session_id.clone(), block_id.clone()));
        self.schedule_list_refresh();

        Ok(json!({
            "host_id": cfg.id,
            "host": cfg.label,
            "session_id": session_id,
            "session_label": session_label,
            "block_id": block_id,
            "block_label": block_label,
            "watching_status": watching_status,
            "client_label": active_label,
            "reply_hint": reply_hint,
        }))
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
        let (_cfg, client) = self.connected_client(host)?;
        let text = String::from_utf8_lossy(data);
        client.fire(
            "com.superlogical.terminal.write",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "args": { "data": text },
            }),
        )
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
        let (_cfg, client) = self.connected_client(host)?;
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
        )
    }

    /// Opens a real-time `rex.data.terminal.v1` binary stream (`/api/data`) for one Rex terminal block.
    pub(in crate::host) async fn open_terminal_stream(
        self: &Arc<Self>,
        host: &str,
        session: &str,
        block: Option<&str>,
    ) -> Result<RexLiveStream> {
        let (cfg, client) = self.connected_client(host)?;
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

        let suffix = active_magic_dns_suffix(&self.tsnet.status());
        let dial_host = resolve_rex_host(&cfg.host, suffix.as_deref())?;
        let raw = self.tsnet.dial_raw(&dial_host, cfg.port).await.context("dial Rex data endpoint")?;
        let stream = stream::connect_tls(raw, &dial_host, cfg.port, ticket).await?;

        Ok(RexLiveStream { host_id: cfg.id, session_id, block_id, dial_host, port: cfg.port, stream })
    }

    /// Resumes a previously dropped `rex.data.terminal.v1` data stream from `bytes_received`.
    pub(in crate::host) async fn resume_terminal_stream(
        self: &Arc<Self>,
        host_id: String,
        session_id: String,
        block_id: String,
        dial_host: String,
        port: u16,
        reconnect_token: [u8; 16],
        bytes_received: u64,
    ) -> Result<RexLiveStream> {
        let raw = self.tsnet.dial_raw(&dial_host, port).await.context("dial Rex data endpoint for resume")?;
        let stream = stream::resume_tls(raw, &dial_host, port, reconnect_token, bytes_received).await?;
        Ok(RexLiveStream { host_id, session_id, block_id, dial_host, port, stream })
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

    fn connected_client(&self, host_query: &str) -> Result<(RexHostConfig, RexClient)> {
        let query = host_query.trim();
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let cfg = if query.is_empty() {
            let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
            let connected: Vec<RexHostConfig> =
                configs.iter().filter(|c| runtimes.get(&c.id).is_some_and(|r| r.client.is_some())).cloned().collect();
            match connected.len() {
                1 => connected.into_iter().next().unwrap(),
                0 => bail!("No Rex server is currently connected. Configure one in Settings -> Network -> Rex."),
                _ => bail!("Multiple Rex servers are connected; specify `host` (from list_rex)."),
            }
        } else {
            configs.into_iter().find(|c| matches_host(c, query)).ok_or_else(|| {
                anyhow::anyhow!("Unknown Rex host `{query}`. Call list_rex to see connected Rex hosts.")
            })?
        };

        let runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.get(&cfg.id);
        let Some(client) = rt.and_then(|r| r.client.clone()) else {
            let why = rt.and_then(|r| r.error.as_deref()).unwrap_or("waiting for built-in Tailscale connection");
            bail!("Rex host `{}` ({}) is not connected: {why}", cfg.label, cfg.host);
        };
        Ok((cfg, client))
    }

    fn reconcile(self: &Arc<Self>, tsnet_running: bool) {
        let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let desired_ids: std::collections::HashSet<String> =
            configs.iter().filter(|c| tsnet_running && c.enabled).map(|c| c.id.clone()).collect();

        // Stop tasks that are no longer desired.
        let to_stop: Vec<String> = {
            let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            tasks.keys().filter(|id| !desired_ids.contains(*id)).cloned().collect()
        };
        for id in to_stop {
            self.stop_host_task(&id);
        }

        // Start supervisor tasks for newly desired hosts.
        for cfg in configs {
            if !desired_ids.contains(&cfg.id) {
                continue;
            }
            let already_running = {
                let tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
                tasks.get(&cfg.id).is_some_and(|h| !h.is_finished())
            };
            if !already_running {
                self.spawn_host_task(cfg);
            }
        }
    }

    fn restart_host_task(self: &Arc<Self>, id: &str) {
        self.stop_host_task(id);
        let ts_running = {
            let st = self.tsnet.status();
            st.enabled && st.state == EmbeddedTailscaleState::Running
        };
        if !ts_running {
            return;
        }
        let cfg = self.configs.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|c| c.id == id).cloned();
        if let Some(cfg) = cfg.filter(|c| c.enabled) {
            self.spawn_host_task(cfg);
        }
    }

    fn stop_host_task(&self, id: &str) {
        if let Some(handle) = self.tasks.lock().unwrap_or_else(|e| e.into_inner()).remove(id) {
            handle.abort();
        }
        let mut changed = false;
        if let Some(rt) = self.runtimes.lock().unwrap_or_else(|e| e.into_inner()).get_mut(id) {
            if let Some(client) = rt.client.take() {
                client.close();
            }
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

    fn spawn_host_task(self: &Arc<Self>, cfg: RexHostConfig) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = self.clone();
        let host_id = cfg.id.clone();
        let task = handle.spawn(async move {
            let mut backoff = Duration::from_secs(2);
            loop {
                // Ensure the current host target is pushed to alton-tsnet's dial allowlist before dialing.
                let suffix = active_magic_dns_suffix(&this.tsnet.status());
                let dial_host = match resolve_rex_host(&cfg.host, suffix.as_deref()) {
                    Ok(h) => h,
                    Err(err) => {
                        this.set_host_state(&cfg.id, RexHostState::Error, None, None, Some(err.to_string()));
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        continue;
                    }
                };

                this.set_host_state(&cfg.id, RexHostState::Connecting, None, None, None);

                let stream = match this.tsnet.dial_raw(&dial_host, cfg.port).await {
                    Ok(s) => s,
                    Err(err) => {
                        this.set_host_state(
                            &cfg.id,
                            RexHostState::Error,
                            None,
                            None,
                            Some(format!("dial {dial_host}:{} failed: {err:#}", cfg.port)),
                        );
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(30));
                        continue;
                    }
                };

                let prev_token = this
                    .runtimes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&cfg.id)
                    .and_then(|r| r.reconnect_token.clone());

                let on_perform = this.make_perform_handler(cfg.id.clone(), cfg.label.clone());
                let on_block_event = this.make_block_event_handler(cfg.id.clone());
                let on_list_changed: ListChangedCallback = {
                    let bridge = this.clone();
                    Arc::new(move || bridge.schedule_list_refresh())
                };
                let fallback_label = machine_client_label();
                let on_sessions = {
                    let bridge = this.clone();
                    let id = cfg.id.clone();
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

                match RexClient::connect_tls(
                    stream,
                    &dial_host,
                    cfg.port,
                    REX_CLIENT_LABEL,
                    &fallback_label,
                    prev_token.as_deref(),
                    on_perform,
                    Some(on_sessions),
                    Some(on_block_event),
                    Some(on_list_changed),
                )
                .await
                {
                    Ok((client, io_task)) => {
                        backoff = Duration::from_secs(2);
                        let welcome = client.welcome().clone();
                        let initial_client = client.clone();
                        this.set_host_state(&cfg.id, RexHostState::Connected, Some(client), Some(welcome), None);
                        {
                            let bridge = this.clone();
                            let sync_id = cfg.id.clone();
                            tokio::spawn(async move {
                                if let Ok(sessions) = fetch_rex_sessions(&initial_client).await {
                                    bridge.sync_blocked_from_sessions(&sync_id, &sessions);
                                }
                            });
                        }
                        let _ = io_task.await;
                        this.set_host_state(
                            &cfg.id,
                            RexHostState::Disconnected,
                            None,
                            None,
                            Some("Connection closed; reconnecting\u{2026}".to_owned()),
                        );
                    }
                    Err(err) => {
                        this.set_host_state(&cfg.id, RexHostState::Error, None, None, Some(format!("{err:#}")));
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
        welcome: Option<client::RexWelcome>,
        error: Option<String>,
    ) {
        let mut runtimes = self.runtimes.lock().unwrap_or_else(|e| e.into_inner());
        let rt = runtimes.entry(id.to_owned()).or_default();
        rt.state = state;
        rt.client = client;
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
        self.shared.tell(Change::Settings);
        self.schedule_list_refresh();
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

    async fn handle_perform(&self, host_id: &str, host_label: &str, req: RexPerformRequest) -> RexPerformReply {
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
            "alton.start_session" => self.action_start_session(host_id, host_label, &req),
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

        RexPerformReply::Ok(json!({
            "computer": alton_link::machine_name(),
            "sessions": items,
            "projects": proj_items,
        }))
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
        &self,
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
        let mut changes = (wait_secs > 0).then(|| self.shared.listen());

        let origin = format!("rex:{host_id}");
        let formatted = format_inbound_rex_message(host_label, req, message);
        let said = Saying { session: Some(session.clone()), text: formatted, ..Saying::default() };

        let sent = match send_session(&said, &origin) {
            Ok(sent) => sent,
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };

        if let Some(ref mut rx) = changes {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
            let mut reply_text: Option<String> = None;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, rx.recv()).await {
                    Ok(Ok(Change::Item { session: sid, timed })) if sid == session => {
                        if let Item::Message { text, .. } = timed.item {
                            reply_text = Some(text);
                        }
                    }
                    Ok(Ok(Change::Shell(Event::Session { session: summary, .. })))
                        if summary.id == session && summary.state != SessionState::Running =>
                    {
                        if reply_text.is_none() {
                            reply_text = self.shared.store().conversation(&session).ok().and_then(|items| {
                                items.into_iter().rev().find_map(|t| match t.item {
                                    Item::Message { text, .. } => Some(text),
                                    _ => None,
                                })
                            });
                        }
                        return RexPerformReply::Ok(json!({
                            "delivered": true,
                            "session": session.0,
                            "state": format!("{:?}", summary.state).to_ascii_lowercase(),
                            "reply": reply_text,
                        }));
                    }
                    Ok(Ok(_)) => {}
                    Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                        if let Ok(Some(summary)) = self.shared.store().summary(&session)
                            && summary.state != SessionState::Running
                        {
                            return RexPerformReply::Ok(json!({
                                "delivered": true,
                                "session": session.0,
                                "state": format!("{:?}", summary.state).to_ascii_lowercase(),
                                "reply": reply_text,
                            }));
                        }
                    }
                    Ok(Err(_)) | Err(_) => break,
                }
            }
        }

        let active_label = self.active_client_label(host_id);
        RexPerformReply::Ok(json!({
            "delivered": true,
            "session": sent.session.0,
            "turn": sent.turn,
            "held": sent.held,
            "state": "running",
            "hint": format!("Call `rex -C {active_label} do alton.read_session session={} --json` to read the reply.", sent.session.0),
        }))
    }

    fn action_start_session(&self, host_id: &str, host_label: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(prompt) = req.args["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`prompt` is required.".to_owned(),
            };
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

        let agent = req.args["agent"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let formatted = format_inbound_rex_message(host_label, req, prompt);
        let said = Saying { session: None, text: formatted, folders, agent, ..Saying::default() };
        let origin = format!("rex:{host_id}");

        let active_label = self.active_client_label(host_id);
        match send_session(&said, &origin) {
            Ok(sent) => RexPerformReply::Ok(json!({
                "session": sent.session.0,
                "state": "running",
                "hint": format!("Call `rex -C {active_label} do alton.read_session session={} --json` to read the reply.", sent.session.0),
            })),
            Err(err) => RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        }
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
        &self,
        host_id: String,
        host_label: String,
        session_id: String,
        session_label: String,
        block_id: String,
        block_label: String,
        alton_session: SessionId,
    ) {
        let now = Instant::now();
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        watches.retain(|_, w| now.duration_since(w.created_at) < REX_WATCH_TTL);
        watches.insert(
            (host_id, session_id, block_id),
            BlockWatch { alton_session, host_label, session_label, block_label, created_at: now, saw_working: false },
        );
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
            watches.get(&key).cloned()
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

        let Some((watch, status_desc)) = triggered else {
            return;
        };
        if self.check_wake_budget(host_id).is_err() {
            return;
        }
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
            let tail = if let Some(client) = client {
                client
                    .call(
                        "com.superlogical.terminal.format",
                        json!({
                            "session_id": ev.session_id,
                            "block_id": ev.block_id,
                            "args": { "format": "text", "trim": true, "unwrap": true },
                        }),
                        Duration::from_secs(5),
                    )
                    .await
                    .ok()
                    .and_then(|v| v["content"].as_str().map(|s| tail_lines(s, REX_WATCH_TAIL_LINES)))
                    .unwrap_or_default()
            } else {
                String::new()
            };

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
            let said = Saying { session: Some(watch.alton_session), text: body, ..Saying::default() };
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
        watch: Option<&BlockWatch>,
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

        let host_cfg = {
            let configs = self.configs.lock().unwrap_or_else(|e| e.into_inner());
            configs.iter().find(|c| c.id == host_id).cloned()
        };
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

        let linked_session = watch.map(|w| w.alton_session.clone());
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

fn last_meaningful_line(content: &str) -> Option<String> {
    content
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && line.chars().any(|c| c.is_alphanumeric()))
        .map(ToOwned::to_owned)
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
