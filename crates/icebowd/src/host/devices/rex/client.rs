//! `rex.control.v1` WebSocket client over built-in Tailscale (`tsnet`) + TLS (or raw stream in tests).
//!
//! Speaks Rex API revision 31 (negotiated down to any revision >= 1 supported by the server),
//! advertises Icebow's client actions via `client.keymap` so Rex terminals/agents can call back
//! into Icebow with `rex -C icebow do <action>`, and multiplexes outbound RPC calls with concurrent
//! inbound `client_perform_requested` handling.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use rustls_pki_types::ServerName;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, oneshot},
};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::{
    client_async_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::header::{HeaderValue, SEC_WEBSOCKET_PROTOCOL},
        protocol::WebSocketConfig,
    },
};

pub(super) const REX_CONTROL_PROTOCOL: &str = "rex.control.v1";
pub(super) const REX_API_REVISION: u64 = 31;
pub(super) const REX_API_MIN_REVISION: u64 = 1;
const DEFAULT_MAX_MESSAGE_BYTES: usize = 65_536;
const MAX_NEGOTIATED_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REPLY_ERROR_BYTES: usize = 4096;
const PING_INTERVAL: Duration = Duration::from_secs(90);
const TERMINAL_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TERMINAL_WRITE_QUEUE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct TerminalWriteQueue {
    pending: Vec<u8>,
    in_flight: bool,
}

/// Drains up to `max_bytes` of complete UTF-8 text from `pending`, leaving any trailing 1..=3 byte
/// incomplete UTF-8 prefix buffered until the remaining bytes arrive so multi-byte characters
/// split across PTY/paste writes never corrupt into `U+FFFD`.
fn drain_valid_utf8_chunk(pending: &mut Vec<u8>, max_bytes: usize) -> Option<String> {
    if pending.is_empty() || max_bytes == 0 {
        return None;
    }
    let limit = max_bytes.min(pending.len());
    match std::str::from_utf8(&pending[..limit]) {
        Ok(valid) => {
            let out = valid.to_owned();
            pending.drain(..limit);
            Some(out)
        }
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            if valid_up_to > 0 {
                let out = std::str::from_utf8(&pending[..valid_up_to]).unwrap_or_default().to_owned();
                pending.drain(..valid_up_to);
                return Some(out);
            }
            match err.error_len() {
                Some(bad_len) => {
                    pending.drain(..bad_len.min(pending.len()));
                    Some("\u{FFFD}".to_owned())
                }
                None => {
                    // `limit` cut inside an incomplete trailing multi-byte sequence of 1..=3 bytes.
                    // If `pending` already has >= 4 bytes, the leading sequence cannot be completed
                    // validly in UTF-8, so replace its first byte; otherwise wait for the rest.
                    if pending.len() >= 4 {
                        pending.drain(..1);
                        Some("\u{FFFD}".to_owned())
                    } else {
                        None
                    }
                }
            }
        }
    }
}

fn split_utf8_slice(text: &str, max_bytes: usize) -> (&str, &str) {
    if text.len() <= max_bytes {
        return (text, "");
    }
    let mut split = max_bytes.min(text.len());
    while split > 0 && !text.is_char_boundary(split) {
        split -= 1;
    }
    if split == 0 {
        split = text.chars().next().map_or(text.len(), char::len_utf8);
    }
    text.split_at(split)
}

/// Metadata returned by Rex's `welcome` frame plus the active resolved client label.
#[derive(Debug, Clone)]
pub(super) struct RexWelcome {
    pub client_id: Option<String>,
    pub client_label: String,
    pub reconnect_token: Option<String>,
    pub server_host_id: Option<String>,
    pub server_name: Option<String>,
    pub server_icon: Option<String>,
    pub max_message_bytes: usize,
}

/// Live terminal status or lifecycle event delivered via Rex `session_event -> block_event`.
#[derive(Debug, Clone)]
pub(super) enum RexBlockEventKind {
    ProgramStatus {
        state: String,
        kind: Option<String>,
        detail: Option<String>,
    },
    ChildExited {
        exit_code: Option<i64>,
    },
    /// Terminal metadata or output activity (`title_changed`, `pwd_changed`, `process_changed`, etc.).
    Activity,
}

#[derive(Debug, Clone)]
pub(super) struct RexBlockEvent {
    pub session_id: String,
    pub block_id: String,
    pub kind: RexBlockEventKind,
}

/// Incoming `client_perform_requested` event from a Rex server asking Icebow to execute one of
/// its declared client actions.
#[derive(Debug, Clone)]
pub(super) struct RexPerformRequest {
    pub call_id: String,
    pub action: String,
    pub args: Value,
    pub session_id: Option<String>,
    pub block_id: Option<String>,
    pub requester_label: Option<String>,
    pub requester_name: Option<String>,
    pub requester_principal_kind: String,
}

/// Outcome returned by an Icebow action handler and forwarded back to Rex via `client.reply`.
#[derive(Debug, Clone)]
pub(super) enum RexPerformReply {
    Ok(Value),
    Err { code: String, message: String },
}

pub(super) type PerformHandler = Arc<
    dyn Fn(RexPerformRequest) -> std::pin::Pin<Box<dyn std::future::Future<Output = RexPerformReply> + Send>>
        + Send
        + Sync,
>;

pub(super) type SessionCountCallback = Arc<dyn Fn(usize) + Send + Sync>;
pub(super) type BlockEventCallback = Arc<dyn Fn(RexBlockEvent) + Send + Sync>;
pub(super) type ListChangedCallback = Arc<dyn Fn() + Send + Sync>;
pub(super) type HostsChangedCallback = Arc<dyn Fn() + Send + Sync>;

/// Live handle to one connected Rex control WebSocket.
#[derive(Clone)]
pub(super) struct RexClient {
    tx: mpsc::UnboundedSender<Message>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value>>>>>,
    write_queues: Arc<Mutex<HashMap<(String, String), TerminalWriteQueue>>>,
    attached_sessions: Arc<Mutex<std::collections::HashSet<String>>>,
    next_id: Arc<AtomicU64>,
    welcome: RexWelcome,
    max_message_bytes: usize,
}

impl RexClient {
    /// Connects to a Rex server over a raw built-in `tsnet` TCP stream wrapped in standard TLS
    /// (verified against WebPKI roots, matching Tailscale's Let's Encrypt certs for `*.ts.net`).
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub(super) async fn connect_tls<S>(
        stream: S,
        host: &str,
        port: u16,
        preferred_label: &str,
        fallback_label: &str,
        reconnect_token: Option<&str>,
        on_perform: PerformHandler,
        on_sessions: Option<SessionCountCallback>,
        on_block_event: Option<BlockEventCallback>,
        on_list_changed: Option<ListChangedCallback>,
        on_hosts_changed: Option<HostsChangedCallback>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_tls_with_options(
            stream,
            host,
            port,
            preferred_label,
            fallback_label,
            reconnect_token,
            true,
            on_perform,
            on_sessions,
            on_block_event,
            on_list_changed,
            on_hosts_changed,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn connect_tls_with_options<S>(
        stream: S,
        host: &str,
        port: u16,
        preferred_label: &str,
        fallback_label: &str,
        reconnect_token: Option<&str>,
        register_actions: bool,
        on_perform: PerformHandler,
        on_sessions: Option<SessionCountCallback>,
        on_block_event: Option<BlockEventCallback>,
        on_list_changed: Option<ListChangedCallback>,
        on_hosts_changed: Option<HostsChangedCallback>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let tls_stream = wrap_tls(stream, host).await?;
        let uri =
            if port == 443 { format!("wss://{host}/api/control") } else { format!("wss://{host}:{port}/api/control") };
        Self::connect_stream(
            tls_stream,
            &uri,
            preferred_label,
            fallback_label,
            reconnect_token,
            register_actions,
            on_perform,
            on_sessions,
            on_block_event,
            on_list_changed,
            on_hosts_changed,
        )
        .await
    }

    /// Connects to a Rex server over a plain stream (Unix socket, SSH-forwarded Unix socket, LAN HTTP, or tests).
    #[allow(clippy::too_many_arguments)]
    #[allow(dead_code)]
    pub(super) async fn connect_plain<S>(
        stream: S,
        host: &str,
        port: u16,
        preferred_label: &str,
        fallback_label: &str,
        reconnect_token: Option<&str>,
        on_perform: PerformHandler,
        on_sessions: Option<SessionCountCallback>,
        on_block_event: Option<BlockEventCallback>,
        on_list_changed: Option<ListChangedCallback>,
        on_hosts_changed: Option<HostsChangedCallback>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_plain_with_options(
            stream,
            host,
            port,
            preferred_label,
            fallback_label,
            reconnect_token,
            true,
            on_perform,
            on_sessions,
            on_block_event,
            on_list_changed,
            on_hosts_changed,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn connect_plain_with_options<S>(
        stream: S,
        host: &str,
        port: u16,
        preferred_label: &str,
        fallback_label: &str,
        reconnect_token: Option<&str>,
        register_actions: bool,
        on_perform: PerformHandler,
        on_sessions: Option<SessionCountCallback>,
        on_block_event: Option<BlockEventCallback>,
        on_list_changed: Option<ListChangedCallback>,
        on_hosts_changed: Option<HostsChangedCallback>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let uri =
            if port == 80 { format!("ws://{host}/api/control") } else { format!("ws://{host}:{port}/api/control") };
        Self::connect_stream(
            stream,
            &uri,
            preferred_label,
            fallback_label,
            reconnect_token,
            register_actions,
            on_perform,
            on_sessions,
            on_block_event,
            on_list_changed,
            on_hosts_changed,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_stream<S>(
        stream: S,
        uri: &str,
        preferred_label: &str,
        fallback_label: &str,
        reconnect_token: Option<&str>,
        register_actions: bool,
        on_perform: PerformHandler,
        on_sessions: Option<SessionCountCallback>,
        on_block_event: Option<BlockEventCallback>,
        on_list_changed: Option<ListChangedCallback>,
        on_hosts_changed: Option<HostsChangedCallback>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut req = uri.into_client_request().context("build Rex WebSocket request")?;
        req.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(REX_CONTROL_PROTOCOL));

        let mut ws_cfg = WebSocketConfig::default();
        ws_cfg.max_message_size = Some(MAX_NEGOTIATED_MESSAGE_BYTES);
        ws_cfg.max_frame_size = Some(MAX_NEGOTIATED_MESSAGE_BYTES);

        let (mut ws, resp) = client_async_with_config(req, stream, Some(ws_cfg))
            .await
            .with_context(|| format!("Rex WebSocket handshake to {uri} failed"))?;

        let negotiated = resp.headers().get(SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if negotiated != REX_CONTROL_PROTOCOL {
            bail!("Rex server did not negotiate {REX_CONTROL_PROTOCOL} (got `{negotiated}`)");
        }

        // Send `hello` within 5 seconds (must stay under 512 bytes and never log reconnect_token).
        let platform = match std::env::consts::OS {
            "macos" => "macos",
            "windows" => "windows",
            "linux" => "linux",
            "freebsd" => "freebsd",
            _ => "other",
        };
        let mut hello = json!({
            "type": "hello",
            "api_revision": REX_API_REVISION,
            "api_min_revision": REX_API_MIN_REVISION,
            "client": {
                "kind": "agent",
                "platform": platform,
                "name": "Icebow",
                "version": env!("CARGO_PKG_VERSION"),
                "label": preferred_label,
            }
        });
        if let Some(tok) = reconnect_token.filter(|t| !t.is_empty()) {
            hello["reconnect_token"] = json!(tok);
        }
        let hello_text = serde_json::to_string(&hello)?;
        if hello_text.len() >= 512 {
            // Drop optional reconnect_token if label made hello exceed Rex's 512-byte limit.
            hello.as_object_mut().and_then(|m| m.remove("reconnect_token"));
        }
        let hello_text = serde_json::to_string(&hello)?;
        ws.send(Message::Text(hello_text.into())).await.context("send Rex hello")?;

        // Read `welcome` frame.
        let welcome = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(frame) = ws.next().await {
                match frame.context("read Rex welcome frame")? {
                    Message::Text(text) => {
                        let v: Value = serde_json::from_str(&text).context("parse Rex welcome JSON")?;
                        if v["type"].as_str() != Some("welcome") {
                            bail!("expected Rex welcome frame, got {:?}", v["type"]);
                        }
                        if v["protocol"].as_str() != Some(REX_CONTROL_PROTOCOL) {
                            bail!("unexpected Rex protocol {:?}", v["protocol"]);
                        }
                        let raw_max_bytes =
                            v["limits"]["max_message_bytes"].as_u64().unwrap_or(DEFAULT_MAX_MESSAGE_BYTES as u64);
                        let max_bytes = usize::try_from(raw_max_bytes)
                            .unwrap_or(MAX_NEGOTIATED_MESSAGE_BYTES)
                            .clamp(DEFAULT_MAX_MESSAGE_BYTES, MAX_NEGOTIATED_MESSAGE_BYTES);
                        let server_name = v["server"]["name"]
                            .as_str()
                            .or_else(|| v["server"]["hostname"].as_str())
                            .or_else(|| v["server"]["label"].as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned);
                        let server_icon =
                            v["server"]["icon"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                        return Ok(RexWelcome {
                            client_id: v["client"]["id"].as_str().map(str::to_owned),
                            client_label: preferred_label.to_owned(),
                            reconnect_token: v["client"]["reconnect_token"].as_str().map(str::to_owned),
                            server_host_id: v["server"]["host_id"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned),
                            server_name,
                            server_icon,
                            max_message_bytes: max_bytes,
                        });
                    }
                    Message::Ping(payload) => {
                        let _ = ws.send(Message::Pong(payload)).await;
                    }
                    Message::Close(frame) => {
                        let reason = frame.map(|f| format!("{} {}", f.code, f.reason)).unwrap_or_default();
                        bail!("Rex server closed connection before welcome ({reason})");
                    }
                    _ => {}
                }
            }
            bail!("Rex server closed connection before sending welcome")
        })
        .await
        .context("timed out waiting for Rex welcome")??;

        let (mut sink, mut stream_rx) = ws.split();
        let (tx, mut out_rx) = mpsc::unbounded_channel::<Message>();
        let pending: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value>>>>> = Arc::new(Mutex::new(HashMap::new()));
        let max_message_bytes = welcome.max_message_bytes;

        let mut client = Self {
            tx: tx.clone(),
            pending: pending.clone(),
            write_queues: Arc::new(Mutex::new(HashMap::new())),
            attached_sessions: Arc::new(Mutex::new(std::collections::HashSet::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            welcome,
            max_message_bytes,
        };

        let loop_client = client.clone();
        let loop_pending = pending.clone();
        let loop_tx = tx.clone();
        let tracked_sessions = Arc::new(Mutex::new(std::collections::HashSet::<String>::new()));
        let loop_sessions = tracked_sessions.clone();
        let loop_on_sessions = on_sessions.clone();
        let loop_on_list_changed = on_list_changed.clone();
        let loop_on_hosts_changed = on_hosts_changed.clone();

        let task = tokio::spawn(async move {
            let mut ping_tick = tokio::time::interval(PING_INTERVAL);
            ping_tick.tick().await;

            loop {
                tokio::select! {
                    biased;
                    outgoing = out_rx.recv() => {
                        let Some(msg) = outgoing else { break };
                        let is_close = matches!(msg, Message::Close(_));
                        if sink.send(msg).await.is_err() || is_close {
                            break;
                        }
                    }
                    _ = ping_tick.tick() => {
                        if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                            break;
                        }
                    }
                    incoming = stream_rx.next() => {
                        let Some(frame) = incoming else { break };
                        match frame {
                            Ok(Message::Text(text)) => {
                                if text.len() > loop_client.max_message_bytes {
                                    continue;
                                }
                                let Ok(msg) = serde_json::from_str::<Value>(&text) else {
                                    continue;
                                };
                                match msg["type"].as_str().unwrap_or_default() {
                                    "response" => {
                                        if let Some(id) = msg["id"].as_str()
                                            && let Some(waiter) = loop_pending
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .remove(id)
                                        {
                                            if let Some(err) = msg.get("error").filter(|v| !v.is_null()) {
                                                let code = err["code"].as_str().unwrap_or("error");
                                                let message = err["message"].as_str().unwrap_or("Rex request failed");
                                                let _ = waiter.send(Err(anyhow!("Rex {code}: {message}")));
                                            } else {
                                                let _ = waiter.send(Ok(msg.get("payload").cloned().unwrap_or(Value::Null)));
                                            }
                                        }
                                    }
                                    "event" => {
                                        let ev = &msg["payload"];
                                        match ev["type"].as_str().unwrap_or_default() {
                                            "client_perform_requested" => {
                                                if let Some(req) = parse_perform_request(&ev["payload"]) {
                                                    let handler = on_perform.clone();
                                                    let reply_client = loop_client.clone();
                                                    tokio::spawn(async move {
                                                        let call_id = req.call_id.clone();
                                                        let reply = handler(req).await;
                                                        let payload = match reply {
                                                            RexPerformReply::Ok(result) => json!({
                                                                "call_id": call_id,
                                                                "result": result,
                                                            }),
                                                            RexPerformReply::Err { code, message } => json!({
                                                                "call_id": call_id,
                                                                "error": {
                                                                    "code": code,
                                                                    "message": truncate_utf8(&message, MAX_REPLY_ERROR_BYTES),
                                                                },
                                                            }),
                                                        };
                                                        let _ = reply_client
                                                            .call("client.reply", payload, Duration::from_secs(10))
                                                            .await;
                                                    });
                                                }
                                            }
                                            "client_prompt_requested" => {
                                                if let Some(call_id) = ev["payload"]["call_id"].as_str() {
                                                    let reply_client = loop_client.clone();
                                                    let call_id = call_id.to_owned();
                                                    tokio::spawn(async move {
                                                        let _ = reply_client
                                                            .call(
                                                                "client.reply",
                                                                json!({
                                                                    "call_id": call_id,
                                                                    "error": {
                                                                        "code": "not_supported",
                                                                        "message": "Icebow bridge client does not display interactive Rex prompts."
                                                                    }
                                                                }),
                                                                Duration::from_secs(5),
                                                            )
                                                            .await;
                                                    });
                                                }
                                            }
                                            "session_created" => {
                                                if let Some(sid) = ev["payload"]["session"]["session_id"].as_str() {
                                                    let len = {
                                                        let mut set =
                                                            loop_sessions.lock().unwrap_or_else(|e| e.into_inner());
                                                        set.insert(sid.to_owned());
                                                        set.len()
                                                    };
                                                    if let Some(cb) = &loop_on_sessions {
                                                        cb(len);
                                                    }
                                                }
                                                if let Some(cb) = &loop_on_list_changed {
                                                    cb();
                                                }
                                            }
                                            "session_destroyed" => {
                                                if let Some(sid) = ev["payload"]["session_id"].as_str() {
                                                    let len = {
                                                        let mut set =
                                                            loop_sessions.lock().unwrap_or_else(|e| e.into_inner());
                                                        set.remove(sid);
                                                        set.len()
                                                    };
                                                    if let Some(cb) = &loop_on_sessions {
                                                        cb(len);
                                                    }
                                                }
                                                if let Some(cb) = &loop_on_list_changed {
                                                    cb();
                                                }
                                            }
                                            "session_label_changed" | "session_view_changed" => {
                                                if let Some(cb) = &loop_on_list_changed {
                                                    cb();
                                                }
                                            }
                                            "hosts_changed" => {
                                                if let Some(cb) = &loop_on_hosts_changed {
                                                    cb();
                                                }
                                            }
                                            "session_event" => {
                                                if let Some(cb) = &on_block_event
                                                    && let Some(block_ev) = parse_block_event(&ev["payload"])
                                                {
                                                    cb(block_ev);
                                                }
                                                if let Some(cb) = &loop_on_list_changed
                                                    && session_event_affects_list(&ev["payload"])
                                                {
                                                    cb();
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            Ok(Message::Ping(payload)) => {
                                let _ = loop_tx.send(Message::Pong(payload));
                            }
                            Ok(Message::Close(_)) | Err(_) => break,
                            _ => {}
                        }
                    }
                }
            }

            // Fail all in-flight RPC waiters on disconnect.
            let drained: Vec<_> = loop_pending.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
            for (_, waiter) in drained {
                let _ = waiter.send(Err(anyhow!("Rex control connection closed")));
            }
        });

        // Register Icebow's client actions via `client.keymap` on directly configured Rex servers so
        // Rex users/agents can discover and invoke them with `rex -C icebow actions` and `rex -C icebow do <action>`.
        if register_actions
            && let Err(err) = client
                .call(
                    "client.keymap",
                    json!({
                        "actions": icebow_client_actions(),
                        "server_actions": "none",
                    }),
                    Duration::from_secs(10),
                )
                .await
        {
            client.close();
            task.abort();
            return Err(err.context("register Icebow actions on Rex server"));
        }

        // If another connected client already holds `preferred_label` (e.g. a second Icebow
        // computer connected to the same Rex server), disambiguate via `client.set_label` so
        // `rex -C <label>` always targets a single unambiguous machine.
        if !fallback_label.is_empty()
            && fallback_label != preferred_label
            && let Ok(list) = client.call("client.list", json!({}), Duration::from_secs(5)).await
            && has_conflicting_label(&list, client.welcome.client_id.as_deref(), preferred_label)
            && client.call("client.set_label", json!({ "label": fallback_label }), Duration::from_secs(5)).await.is_ok()
        {
            client.welcome.client_label = fallback_label.to_owned();
        }

        // Attach to all server & session events (including OSC 7501 `program_status_changed`
        // `block_event`s) so we can call methods on any Rex session, track session count live,
        // and auto-wake Icebow sessions when watched Rex panes finish or block.
        let attached = client
            .call("session.attach_all", json!({ "event_scope": "all" }), Duration::from_secs(10))
            .await
            .context("attach_all on Rex server");
        match attached {
            Ok(val) => {
                let count = {
                    let mut set = tracked_sessions.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(list) = val["sessions"].as_array() {
                        for item in list {
                            if let Some(sid) = item["session_id"].as_str() {
                                set.insert(sid.to_owned());
                            }
                        }
                    }
                    set.len()
                };
                if let Some(cb) = &on_sessions {
                    cb(count);
                }
            }
            Err(err) => {
                client.close();
                task.abort();
                return Err(err);
            }
        }

        Ok((client, task))
    }

    pub(super) fn welcome(&self) -> &RexWelcome {
        &self.welcome
    }

    /// Ensures `session.attach` has been issued at least once for `session_id` on this connection,
    /// avoiding repeated serial round-trips when opening many panes in the same large session.
    pub(super) async fn ensure_session_attached(&self, session_id: &str) {
        {
            let guard = self.attached_sessions.lock().unwrap_or_else(|e| e.into_inner());
            if guard.contains(session_id) {
                return;
            }
        }
        if self.call("session.attach", json!({ "session_id": session_id }), Duration::from_secs(5)).await.is_ok() {
            self.attached_sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(session_id.to_owned());
        }
    }

    fn enqueue_call(&self, method: &str, payload: Value) -> Result<(String, oneshot::Receiver<Result<Value>>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed).to_string();
        let frame = if payload.is_null() {
            json!({ "type": "request", "id": id, "method": method })
        } else {
            json!({ "type": "request", "id": id, "method": method, "payload": payload })
        };
        let encoded = serde_json::to_string(&frame)?;
        if encoded.len() > self.max_message_bytes {
            bail!("Rex request `{method}` exceeds max_message_bytes ({} > {})", encoded.len(), self.max_message_bytes);
        }

        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), tx);
        if self.tx.send(Message::Text(encoded.into())).is_err() {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            bail!("Rex control connection is closed");
        }
        Ok((id, rx))
    }

    fn write_chunk_cap(&self) -> usize {
        // Reserve ample headroom for worst-case JSON escaping (`\u00XX`, 6x) plus the RPC envelope.
        (self.max_message_bytes / 8).clamp(512, 16_384)
    }

    fn enqueue_terminal_write(
        &self,
        session_id: &str,
        block_id: &str,
        data: &str,
    ) -> Result<(String, oneshot::Receiver<Result<Value>>)> {
        self.enqueue_call(
            "com.superlogical.terminal.write",
            json!({
                "session_id": session_id,
                "block_id": block_id,
                "args": { "data": data },
            }),
        )
    }

    fn clear_write_queue(&self, key: &(String, String)) {
        self.write_queues.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
    }

    /// Invokes a Rex control API method and awaits its response.
    pub(super) async fn call(&self, method: &str, payload: Value, timeout: Duration) -> Result<Value> {
        let (id, rx) = self.enqueue_call(method, payload)?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => bail!("Rex control connection closed while waiting for `{method}`"),
            Err(_) => {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                bail!("Rex request `{method}` timed out after {}s", timeout.as_secs())
            }
        }
    }

    /// Enqueues interactive terminal bytes for `(session_id, block_id)` in strict per-block FIFO
    /// order, keeping at most one `com.superlogical.terminal.write` RPC in flight per block while
    /// coalescing bytes that arrive before the in-flight RPC completes.
    ///
    /// Waiting for each write RPC's acknowledgement before dispatching the next prevents a Rex
    /// server that handles WebSocket RPC frames concurrently from reordering rapid keystrokes
    /// (e.g. `:wq` arriving as `:qw`) while preserving zero added latency for the first keystroke.
    /// Writes a potentially large UTF-8 string (>64 KiB) to `(session_id, block_id)` in sequential
    /// `write_chunk_cap()` frames so long `reply_back` and `message_rex` payloads never fail
    /// `max_message_bytes`.
    pub(super) async fn write_terminal_chunked(
        &self,
        session_id: &str,
        block_id: &str,
        payload: &str,
        timeout: Duration,
    ) -> Result<u64> {
        let cap = self.write_chunk_cap();
        let mut remaining = payload;
        let mut bytes_written = 0u64;
        while !remaining.is_empty() {
            let (chunk, rest) = split_utf8_slice(remaining, cap);
            remaining = rest;
            let resp = self
                .call(
                    "com.superlogical.terminal.write",
                    json!({
                        "session_id": session_id,
                        "block_id": block_id,
                        "args": { "data": chunk },
                    }),
                    timeout,
                )
                .await?;
            bytes_written = bytes_written.saturating_add(resp["bytes_written"].as_u64().unwrap_or(chunk.len() as u64));
        }
        Ok(bytes_written)
    }

    pub(super) fn write_terminal(&self, session_id: &str, block_id: &str, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.tx.is_closed() {
            bail!("Rex control connection is closed");
        }
        let key = (session_id.to_owned(), block_id.to_owned());
        let first = {
            let mut queues = self.write_queues.lock().unwrap_or_else(|e| e.into_inner());
            let queue = queues.entry(key.clone()).or_default();
            if queue.pending.len().saturating_add(data.len()) > MAX_TERMINAL_WRITE_QUEUE_BYTES {
                bail!("Rex terminal write queue is full ({MAX_TERMINAL_WRITE_QUEUE_BYTES} bytes)");
            }
            queue.pending.extend_from_slice(data);
            if queue.in_flight {
                return Ok(());
            }
            let Some(chunk) = drain_valid_utf8_chunk(&mut queue.pending, self.write_chunk_cap()) else {
                return Ok(());
            };
            queue.in_flight = true;
            chunk
        };

        let (first_id, first_rx) = match self.enqueue_terminal_write(&key.0, &key.1, &first) {
            Ok(pair) => pair,
            Err(err) => {
                self.clear_write_queue(&key);
                return Err(err);
            }
        };

        let client = self.clone();
        tokio::spawn(async move {
            let mut current_id = first_id;
            let mut current_rx = first_rx;
            loop {
                let outcome = tokio::time::timeout(TERMINAL_WRITE_TIMEOUT, current_rx).await;
                match outcome {
                    Ok(Ok(_)) => {}
                    Ok(Err(_)) => {
                        // Connection closed while awaiting response; drop remaining unsent bytes.
                        client.clear_write_queue(&key);
                        return;
                    }
                    Err(_) => {
                        client.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&current_id);
                    }
                }
                let next = {
                    let mut queues = client.write_queues.lock().unwrap_or_else(|e| e.into_inner());
                    match queues.get_mut(&key) {
                        Some(queue) => match drain_valid_utf8_chunk(&mut queue.pending, client.write_chunk_cap()) {
                            Some(chunk) => chunk,
                            None => {
                                if queue.pending.is_empty() {
                                    queues.remove(&key);
                                } else {
                                    queue.in_flight = false;
                                }
                                return;
                            }
                        },
                        None => return,
                    }
                };
                match client.enqueue_terminal_write(&key.0, &key.1, &next) {
                    Ok((id, rx)) => {
                        current_id = id;
                        current_rx = rx;
                    }
                    Err(_) => {
                        client.clear_write_queue(&key);
                        return;
                    }
                }
            }
        });

        Ok(())
    }

    /// Enqueues a Rex control API request immediately in strict FIFO order without waiting for
    /// the server's response (ideal for low-latency interactive keystrokes and resizes).
    pub(super) fn fire(&self, method: &str, payload: Value) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed).to_string();
        let frame = if payload.is_null() {
            json!({ "type": "request", "id": id, "method": method })
        } else {
            json!({ "type": "request", "id": id, "method": method, "payload": payload })
        };
        let encoded = serde_json::to_string(&frame)?;
        if encoded.len() > self.max_message_bytes {
            bail!("Rex request `{method}` exceeds max_message_bytes ({} > {})", encoded.len(), self.max_message_bytes);
        }
        self.tx.send(Message::Text(encoded.into())).map_err(|_| anyhow!("Rex control connection is closed"))
    }

    pub(super) fn close(&self) {
        let _ = self.tx.send(Message::Close(None));
    }
}

pub(super) async fn wrap_tls<S>(stream: S, host: &str) -> Result<tokio_rustls::client::TlsStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .context("configure rustls protocol versions")?
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let server_name = ServerName::try_from(host.to_owned())
        .map_err(|_| anyhow!("invalid TLS server name `{host}` (use the Rex MagicDNS hostname, not a raw IP)"))?;
    let connector = TlsConnector::from(Arc::new(cfg));
    connector.connect(server_name, stream).await.with_context(|| format!("TLS handshake with Rex host `{host}` failed"))
}

fn parse_perform_request(v: &Value) -> Option<RexPerformRequest> {
    let call_id = v["call_id"].as_str()?.to_owned();
    let action = v["action"].as_str()?.to_owned();
    let args = v.get("args").cloned().unwrap_or_else(|| json!({}));
    let session_id = v["session_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let block_id = v["block_id"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let req = &v["requester"];
    let requester_label = req["info"]["label"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let requester_name = req["info"]["name"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let requester_principal_kind = req["principal"]["kind"].as_str().unwrap_or("anonymous").to_owned();
    Some(RexPerformRequest {
        call_id,
        action,
        args,
        session_id,
        block_id,
        requester_label,
        requester_name,
        requester_principal_kind,
    })
}

fn has_conflicting_label(list: &Value, my_client_id: Option<&str>, label: &str) -> bool {
    list["clients"].as_array().is_some_and(|clients| {
        clients.iter().any(|c| {
            let cid = c["client_id"].as_str();
            let same_client = my_client_id.is_some() && cid == my_client_id;
            !same_client && c["info"]["label"].as_str().is_some_and(|l| l.eq_ignore_ascii_case(label))
        })
    })
}

pub(super) fn parse_block_event(session_ev: &Value) -> Option<RexBlockEvent> {
    let session_id = session_ev["session_id"].as_str()?.to_owned();
    let inner = &session_ev["event"];
    if inner["type"].as_str() != Some("block_event") {
        return None;
    }
    let payload = &inner["payload"];
    if payload["creator_name"].as_str() != Some("com.superlogical.terminal") {
        return None;
    }
    let block_id = payload["block_id"].as_str()?.to_owned();
    let name = payload["name"].as_str()?;
    let ev_data = &payload["payload"];
    let kind = match name {
        "program_status_changed" => {
            let record = ev_data.get("record").unwrap_or(ev_data);
            let state = record["state"].as_str()?.to_ascii_lowercase();
            let kind = record["kind"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            let detail = record["detail"]
                .as_str()
                .or_else(|| record["msg"].as_str())
                .or_else(|| record["message"].as_str())
                .or_else(|| record["title"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            RexBlockEventKind::ProgramStatus { state, kind, detail }
        }
        "program_status_removed" => {
            RexBlockEventKind::ProgramStatus { state: "idle".to_owned(), kind: None, detail: None }
        }
        "child_exited" => {
            let exit_code = ev_data["exit_code"].as_i64();
            RexBlockEventKind::ChildExited { exit_code }
        }
        "title_changed" | "pwd_changed" | "process_changed" | "progress_report" | "bell" => RexBlockEventKind::Activity,
        _ => return None,
    };
    Some(RexBlockEvent { session_id, block_id, kind })
}

fn session_event_affects_list(session_ev: &Value) -> bool {
    let inner = &session_ev["event"];
    match inner["type"].as_str() {
        Some("block_event") => matches!(
            inner["payload"]["name"].as_str(),
            Some(
                "program_status_changed"
                    | "program_status_removed"
                    | "child_exited"
                    | "title_changed"
                    | "pwd_changed"
                    | "process_changed"
            )
        ),
        Some(_) => true,
        None => false,
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let keep = max_bytes.saturating_sub(3);
    let mut end = keep;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

/// Client actions Icebow advertises to Rex servers via `client.keymap`.
/// Any Rex terminal, script, or coding agent can inspect them with `rex -C icebow actions`
/// and invoke them with `rex -C icebow do <action> key=value --json`.
pub(crate) fn icebow_client_actions() -> Value {
    json!([
        {
            "name": "icebow.list_sessions",
            "kind": "client",
            "title": "List Icebow Sessions",
            "description": "List Icebow sessions and projects on the connected Icebow computer.",
            "category": "Icebow",
            "keywords": "icebow sessions list agents",
            "args": {
                "type": "object",
                "properties": {
                    "running_only": {
                        "type": "boolean",
                        "description": "When true, only return currently running sessions."
                    }
                }
            }
        },
        {
            "name": "icebow.message_session",
            "kind": "client",
            "title": "Message Icebow Session",
            "description": "Send a message to an existing Icebow session (steers if running, or starts a new turn). Optionally waits up to 25 seconds inline (pass `rex --timeout 30s` when waiting > 10s) or delivers the final reply back to this Rex pane automatically with `reply_back=true`.",
            "category": "Icebow",
            "keywords": "icebow message send chat reply",
            "args": {
                "type": "object",
                "properties": {
                    "session": {
                        "type": "string",
                        "description": "Target Icebow session ID (e.g. w1275) from icebow.list_sessions."
                    },
                    "message": {
                        "type": "string",
                        "description": "Message text to deliver to the Icebow session."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "Optional seconds to wait inline for the reply (0..=25; default 0 returns immediately after queueing)."
                    },
                    "reply_back": {
                        "type": "boolean",
                        "description": "When true, automatically deliver Icebow's final reply back into this Rex pane when the turn completes (default false)."
                    },
                    "reply_session": {
                        "type": "string",
                        "description": "Optional Rex session ID or label for `reply_back` (defaults to the calling Rex session)."
                    },
                    "reply_block": {
                        "type": "string",
                        "description": "Optional Rex block ID or label for `reply_back` (defaults to the calling Rex block)."
                    }
                },
                "required": ["session", "message"]
            }
        },
        {
            "name": "icebow.start_session",
            "kind": "client",
            "title": "Start Icebow Session",
            "description": "Start a new Icebow session with a prompt in an optional registered project folder. Supports optional inline `wait_seconds` (0..=25) or automatic `reply_back=true` to the calling Rex pane.",
            "category": "Icebow",
            "keywords": "icebow start new session prompt",
            "args": {
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "Task instructions for the new Icebow session."
                    },
                    "folder": {
                        "type": "string",
                        "description": "Optional registered project folder path or project name on the Icebow computer."
                    },
                    "agent": {
                        "type": "string",
                        "description": "Optional agent provider name/ID."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "Optional seconds to wait inline for the reply (0..=25; default 0 returns immediately)."
                    },
                    "reply_back": {
                        "type": "boolean",
                        "description": "When true, automatically deliver Icebow's final reply back into this Rex pane when the turn completes (default false)."
                    },
                    "reply_session": {
                        "type": "string",
                        "description": "Optional Rex session ID or label for `reply_back` (defaults to the calling Rex session)."
                    },
                    "reply_block": {
                        "type": "string",
                        "description": "Optional Rex block ID or label for `reply_back` (defaults to the calling Rex block)."
                    }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "icebow.wait_session",
            "kind": "client",
            "title": "Wait For Icebow Session",
            "description": "Wait up to 25 seconds for a running Icebow session to finish its current turn (pass `rex --timeout 30s` when waiting > 10s), or arm `reply_back=true` to deliver the reply back to this Rex pane asynchronously.",
            "category": "Icebow",
            "keywords": "icebow wait poll reply session",
            "args": {
                "type": "object",
                "properties": {
                    "session": {
                        "type": "string",
                        "description": "Icebow session ID (e.g. w1275)."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "Seconds to wait inline for completion (0..=25; default 8 to fit inside rex CLI's 10s default timeout)."
                    },
                    "reply_back": {
                        "type": "boolean",
                        "description": "When true and the session is still running after `wait_seconds`, automatically deliver Icebow's final reply back into this Rex pane."
                    },
                    "reply_session": {
                        "type": "string",
                        "description": "Optional Rex session ID or label for `reply_back` (defaults to the calling Rex session)."
                    },
                    "reply_block": {
                        "type": "string",
                        "description": "Optional Rex block ID or label for `reply_back` (defaults to the calling Rex block)."
                    }
                },
                "required": ["session"]
            }
        },
        {
            "name": "icebow.read_session",
            "kind": "client",
            "title": "Read Icebow Session",
            "description": "Read the current state and latest reply of an Icebow session.",
            "category": "Icebow",
            "keywords": "icebow read status reply session",
            "args": {
                "type": "object",
                "properties": {
                    "session": {
                        "type": "string",
                        "description": "Icebow session ID (e.g. w1275)."
                    }
                },
                "required": ["session"]
            }
        },
        {
            "name": "icebow.list_computers",
            "kind": "client",
            "title": "List Icebow Computers & Providers",
            "description": "List this Icebow computer, its enabled AI providers/handles (for icebow.consult), and paired Icebow computers (for icebow.run_on_computer).",
            "category": "Icebow",
            "keywords": "icebow computers devices providers agents models",
            "args": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "icebow.consult",
            "kind": "client",
            "title": "Consult Another AI Provider",
            "description": "Ask any enabled AI provider/model on the Icebow host (e.g. codex, claude, agy) for a second opinion in a Right Stage sidecar (read-only by default). Supports inline `wait_seconds` (0..=25) or automatic `reply_back=true`.",
            "category": "Icebow",
            "keywords": "icebow consult sidecar review opinion codex claude gemini",
            "args": {
                "type": "object",
                "properties": {
                    "agent": {
                        "type": "string",
                        "description": "Provider handle, ID, or name from icebow.list_computers (e.g. codex, claude, agy)."
                    },
                    "request": {
                        "type": "string",
                        "description": "Question or review request for the sidecar provider."
                    },
                    "session": {
                        "type": "string",
                        "description": "Optional existing Icebow session ID to attach this sidecar to (omit to create a fresh draft thread)."
                    },
                    "model": {
                        "type": "string",
                        "description": "Optional model ID or display name."
                    },
                    "effort": {
                        "type": "string",
                        "description": "Optional reasoning/effort level (e.g. low, medium, high)."
                    },
                    "access": {
                        "type": "string",
                        "enum": ["read_only", "workspace"],
                        "description": "Permission boundary (default read_only)."
                    },
                    "reset": {
                        "type": "boolean",
                        "description": "Start a fresh sidecar thread instead of reusing an existing one (default false)."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "Optional seconds to wait inline for the sidecar reply (0..=25; default 0)."
                    },
                    "reply_back": {
                        "type": "boolean",
                        "description": "When true, automatically deliver the sidecar's final answer back into this Rex pane when it completes (default false)."
                    },
                    "reply_session": {
                        "type": "string",
                        "description": "Optional Rex session ID or label for `reply_back`."
                    },
                    "reply_block": {
                        "type": "string",
                        "description": "Optional Rex block ID or label for `reply_back`."
                    }
                },
                "required": ["agent", "request"]
            }
        },
        {
            "name": "icebow.notify",
            "kind": "client",
            "title": "Push Phone Notification",
            "description": "Send an end-to-end encrypted push notification to the user's phone via Icebow.",
            "category": "Icebow",
            "keywords": "icebow notify push alert phone",
            "args": {
                "type": "object",
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "Short notification title (up to 120 characters)."
                    },
                    "body": {
                        "type": "string",
                        "description": "Optional notification body (up to 400 characters)."
                    },
                    "session": {
                        "type": "string",
                        "description": "Optional Icebow session ID to open when the user taps the notification."
                    }
                },
                "required": ["title"]
            }
        },
        {
            "name": "icebow.hand_file",
            "kind": "client",
            "title": "Hand File To Icebow Session",
            "description": "Write a text or base64-encoded file into an Icebow session's handed folder so it appears immediately on desktop and phone. Supports chunked `append=true` writes up to 4 MB.",
            "category": "Icebow",
            "keywords": "icebow file artifact hand upload screenshot report",
            "args": {
                "type": "object",
                "properties": {
                    "session": {
                        "type": "string",
                        "description": "Target Icebow session ID (e.g. w1275)."
                    },
                    "filename": {
                        "type": "string",
                        "description": "Safe basename for the file (no slashes or `..`, e.g. report.md or shot.png)."
                    },
                    "content": {
                        "type": "string",
                        "description": "UTF-8 text content to write (mutually exclusive with `content_base64`)."
                    },
                    "content_base64": {
                        "type": "string",
                        "description": "Base64-encoded binary content to write (mutually exclusive with `content`)."
                    },
                    "append": {
                        "type": "boolean",
                        "description": "Append to an existing file for chunked transfers over Rex's 64 KB frame limit (default false overwrites)."
                    }
                },
                "required": ["session", "filename"]
            }
        },
        {
            "name": "icebow.run_on_computer",
            "kind": "client",
            "title": "Run Command On Icebow Computer",
            "description": "Run a shell command on this or a paired Icebow computer (subject to Icebow's normal auto-allow / approval rules). Pass an active `session` ID if the target computer requires interactive user approval.",
            "category": "Icebow",
            "keywords": "icebow run command remote job mac windows",
            "args": {
                "type": "object",
                "properties": {
                    "computer": {
                        "type": "string",
                        "description": "Computer name from icebow.list_computers (or \"here\")."
                    },
                    "command": {
                        "type": "string",
                        "description": "Shell command to run."
                    },
                    "summary": {
                        "type": "string",
                        "description": "Short 2-6 word label shown in Icebow's activity timeline."
                    },
                    "folder": {
                        "type": "string",
                        "description": "Optional working directory on the target computer."
                    },
                    "shell": {
                        "type": "string",
                        "enum": ["default", "powershell", "cmd", "sh"],
                        "description": "Shell to use on the target computer (default: sh on Unix, PowerShell on Windows)."
                    },
                    "session": {
                        "type": "string",
                        "description": "Optional active Icebow session ID (required if the target computer asks for approval)."
                    },
                    "timeout_seconds": {
                        "type": "integer",
                        "description": "Hard command timeout in seconds (default 1800, max 14400)."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "Optional seconds to wait inline for output/exit code (0..=25; default 8)."
                    }
                },
                "required": ["computer", "command"]
            }
        },
        {
            "name": "icebow.remote_job",
            "kind": "client",
            "title": "Wait Or Stop Remote Job",
            "description": "Wait for output/exit code or stop a remote job started with `icebow.run_on_computer`.",
            "category": "Icebow",
            "keywords": "icebow job wait stop remote",
            "args": {
                "type": "object",
                "properties": {
                    "job": {
                        "type": "string",
                        "description": "Job ID returned by icebow.run_on_computer (e.g. j1)."
                    },
                    "action": {
                        "type": "string",
                        "enum": ["wait", "stop"],
                        "description": "'wait' (default) or 'stop'."
                    },
                    "wait_seconds": {
                        "type": "integer",
                        "description": "Seconds to wait inline when action is 'wait' (0..=25; default 8)."
                    }
                },
                "required": ["job"]
            }
        }
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_changed_event_triggers_rex_list_refresh() {
        let ev = json!({
            "session_id": "session:1",
            "event": {
                "type": "block_event",
                "payload": {
                    "creator_name": "com.superlogical.terminal",
                    "block_id": "block:1",
                    "name": "process_changed",
                    "payload": { "generation": 4, "foreground": { "name": "brew" } }
                }
            }
        });
        assert!(session_event_affects_list(&ev));
        assert!(matches!(parse_block_event(&ev).map(|e| e.kind), Some(RexBlockEventKind::Activity)));
    }

    #[test]
    fn drain_valid_utf8_chunk_buffers_split_multibyte_sequences_without_lossy_corruption() {
        let mut pending = Vec::new();
        // Split "你好🚀!" byte-by-byte across incoming PTY/paste writes.
        let full = "你好🚀!".as_bytes();
        let mut out = String::new();
        for &byte in full {
            pending.push(byte);
            if let Some(chunk) = drain_valid_utf8_chunk(&mut pending, 16) {
                out.push_str(&chunk);
            }
        }
        assert!(pending.is_empty());
        assert_eq!(out, "你好🚀!");

        // Verify `split_utf8_slice` never splits inside a multi-byte UTF-8 sequence.
        let (head, tail) = split_utf8_slice("ab你好", 4);
        assert_eq!(head, "ab");
        assert_eq!(tail, "你好");
    }
}
