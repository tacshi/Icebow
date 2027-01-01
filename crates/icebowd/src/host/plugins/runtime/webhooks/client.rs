//! Outgoing WebSocket connection supervisor and one-shot inbox deletion for one plugin's inbox.
//!
//! Keeps one connection open per enabled webhook plugin on its owning host, keeps it alive with
//! RFC 6455 protocol Ping frames (so Cloudflare Durable Objects stay hibernated), reconnects with
//! exponential jittered pauses up to 5 minutes, validates challenge origin against the configured
//! service address before signing, buffers verified deliveries in memory while the local queue is
//! full so the relay's 16-slot window never stalls, and opens/verifies/stores before sending `ack`.

use std::{
    collections::VecDeque,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use icebow_proto::{PluginWebhookState, PluginWebhookStatus};
use reqwest::Url;
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use super::{
    crypto::{InboxKeys, OpenedDelivery},
    store::{EnqueueOutcome, WebhookStore},
    verify::{VerifyOutcome, verify_delivery},
    ws::{HookWebSocket, connect_ws},
};
use crate::{host::plugins::triggers::DeclaredWebhook, machine::vault::SecretVault};

const BASE_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(300);
const REPLACED_BACKOFF: Duration = Duration::from_secs(10);
const PING_INTERVAL: Duration = Duration::from_secs(45);
const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
const DELETE_TIMEOUT: Duration = Duration::from_secs(5);
const PENDING_STORE_RETRY: Duration = Duration::from_millis(500);
/// How long a signature secret that could not be read is left alone, doubling up to the maximum:
/// on Linux, each read of a locked keyring may ask the person to unlock it.
const SECRET_RETRY_BASE: Duration = Duration::from_secs(1);
const SECRET_RETRY_MAX: Duration = Duration::from_secs(60);
/// Relay's in-flight window bounds unacked deliveries to 16; keep a small safety margin.
const MAX_PENDING_STORE: usize = 32;

pub(crate) struct ActivePluginConfig {
    pub(crate) keys: InboxKeys,
    pub(crate) declared: Vec<DeclaredWebhook>,
}

pub(crate) type StatusCallback = Arc<dyn Fn(&str, u64, PluginWebhookStatus) + Send + Sync>;
pub(crate) type ExitCallback = Arc<dyn Fn(&str, u64) + Send + Sync>;
pub(crate) type QueuedCallback = Arc<dyn Fn(&str) + Send + Sync>;

pub(crate) struct SupervisorDeps {
    pub(crate) conn_id: u64,
    pub(crate) plugin_id: String,
    pub(crate) service_url: String,
    pub(crate) service_token: Option<String>,
    pub(crate) config: Arc<RwLock<ActivePluginConfig>>,
    pub(crate) secrets: Arc<SecretVault>,
    pub(crate) store: Arc<WebhookStore>,
    pub(crate) on_queued: QueuedCallback,
    pub(crate) space_rx: watch::Receiver<u64>,
    pub(crate) proxy_rx: watch::Receiver<u64>,
    pub(crate) tokens_rx: watch::Receiver<u64>,
    pub(crate) cancel_rx: watch::Receiver<bool>,
    pub(crate) set_status: StatusCallback,
    pub(crate) on_exit: ExitCallback,
}

struct PendingDelivery {
    seq: u64,
    opened: OpenedDelivery,
    /// Populated once signature verification succeeds so queue-full retries skip re-verifying.
    verified_webhook_id: Option<String>,
    /// When its signature secret may be read again, after it could not be.
    read_secret_at: Option<Instant>,
    secret_wait: Duration,
    logged_wait: bool,
}

impl PendingDelivery {
    fn new(seq: u64, opened: OpenedDelivery) -> Self {
        Self {
            seq,
            opened,
            verified_webhook_id: None,
            read_secret_at: None,
            secret_wait: SECRET_RETRY_BASE,
            logged_wait: false,
        }
    }
}

enum CommitOutcome {
    Ack,
    RetryLater,
}

pub(crate) fn canonical_origin(base_http_url: &str) -> Result<String> {
    let parsed = Url::parse(base_http_url.trim()).context("invalid webhook relay URL")?;
    if !matches!(parsed.scheme(), "https" | "http") {
        bail!("webhook relay URL must start with https:// or http://");
    }
    let origin = parsed.origin().ascii_serialization();
    if origin == "null" || origin.is_empty() {
        bail!("webhook relay URL has no origin");
    }
    Ok(origin.to_ascii_lowercase())
}

pub(crate) fn ws_endpoint_for(base_http_url: &str, inbox_id: &str) -> Result<String> {
    let trimmed = base_http_url.trim().trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        bail!("webhook relay URL must start with https:// or http://");
    };
    Ok(format!("{ws_base}/v1/inbox/{inbox_id}"))
}

pub(crate) fn jittered_backoff(base: Duration) -> Duration {
    let clamped = base.min(MAX_BACKOFF);
    let mut byte = [0u8; 2];
    let _ = getrandom::fill(&mut byte);
    // Random factor in [0.75, 1.25].
    let frac = f64::from(u16::from_le_bytes(byte)) / f64::from(u16::MAX);
    let mult = 0.75 + 0.50 * frac;
    let ms = (clamped.as_millis() as f64 * mult).round() as u64;
    Duration::from_millis(ms.max(200)).min(MAX_BACKOFF)
}

/// Permanently deletes an inbox on the relay by completing a fresh `action: "delete"` handshake,
/// verifying that the relay's challenge origin matches `base_url` before signing.
pub(crate) async fn delete_inbox(base_url: &str, bearer_token: Option<&str>, keys: &InboxKeys) -> Result<()> {
    let inbox_id = keys.inbox_id()?;
    let expected_origin = canonical_origin(base_url)?;
    let ws_url = ws_endpoint_for(base_url, &inbox_id)?;
    tokio::time::timeout(DELETE_TIMEOUT, async {
        let mut ws = connect_ws(&ws_url, bearer_token).await?;
        let nonce = read_challenge(&mut ws, &inbox_id, &expected_origin).await?;
        let sig = keys.sign_auth(&expected_origin, "delete", &nonce)?;
        let auth = json!({
            "type": "auth",
            "action": "delete",
            "sign_pub": keys.sign_pub_b64u()?,
            "seal_pub": keys.seal_pub_b64u()?,
            "sig": sig,
        });
        ws.send(Message::Text(auth.to_string().into())).await?;
        while let Some(frame) = ws.next().await {
            let msg = frame?;
            if let Message::Text(text) = msg
                && let Ok(val) = serde_json::from_str::<Value>(&text)
            {
                if val["type"] == "deleted" {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
                if val["type"] == "error" {
                    let code = val["code"].as_str().unwrap_or("error");
                    bail!("relay refused delete ({code})");
                }
            }
        }
        Ok(())
    })
    .await
    .map_err(|_| anyhow!("timed out deleting webhook inbox"))?
}

struct ExitGuard {
    plugin_id: String,
    conn_id: u64,
    on_exit: ExitCallback,
}

impl Drop for ExitGuard {
    fn drop(&mut self) {
        (self.on_exit)(&self.plugin_id, self.conn_id);
    }
}

async fn wait_cancelled(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    let _ = cancel_rx.wait_for(|&c| c).await;
}

pub(crate) async fn run_supervisor(mut deps: SupervisorDeps) {
    let _exit_guard =
        ExitGuard { plugin_id: deps.plugin_id.clone(), conn_id: deps.conn_id, on_exit: deps.on_exit.clone() };
    let mut backoff = BASE_BACKOFF;
    while !*deps.cancel_rx.borrow() {
        (deps.set_status)(
            &deps.plugin_id,
            deps.conn_id,
            PluginWebhookStatus { state: PluginWebhookState::Connecting, reason: String::new() },
        );

        match run_one_session(&mut deps).await {
            Ok(SessionExit::Cancelled) => return,
            Ok(SessionExit::ProxyChanged) => {
                backoff = BASE_BACKOFF;
                continue;
            }
            Ok(SessionExit::Replaced) => {
                (deps.set_status)(
                    &deps.plugin_id,
                    deps.conn_id,
                    PluginWebhookStatus {
                        state: PluginWebhookState::Disconnected,
                        reason: "Replaced by another connection".to_owned(),
                    },
                );
                let wait = jittered_backoff(REPLACED_BACKOFF.max(backoff));
                backoff = (backoff * 2).min(MAX_BACKOFF);
                if wait_retry(&mut deps, wait).await {
                    return;
                }
            }
            Ok(SessionExit::Deleted) => {
                (deps.set_status)(
                    &deps.plugin_id,
                    deps.conn_id,
                    PluginWebhookStatus {
                        state: PluginWebhookState::Disconnected,
                        reason: "Inbox was deleted on the relay".to_owned(),
                    },
                );
                return;
            }
            Err(SessionError { reason, was_ready }) => {
                if *deps.cancel_rx.borrow() {
                    return;
                }
                if was_ready {
                    backoff = BASE_BACKOFF;
                }
                (deps.set_status)(
                    &deps.plugin_id,
                    deps.conn_id,
                    PluginWebhookStatus { state: PluginWebhookState::Disconnected, reason },
                );
                let wait = jittered_backoff(backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
                if wait_retry(&mut deps, wait).await {
                    return;
                }
            }
        }
    }
}

enum SessionExit {
    Cancelled,
    ProxyChanged,
    Replaced,
    Deleted,
}

struct SessionError {
    reason: String,
    was_ready: bool,
}

/// Waits for retry backoff while staying responsive to cancellation (state-retaining) and proxy changes.
/// Returns `true` when cancelled.
async fn wait_retry(deps: &mut SupervisorDeps, delay: Duration) -> bool {
    if *deps.cancel_rx.borrow() {
        return true;
    }
    tokio::select! {
        () = wait_cancelled(&mut deps.cancel_rx) => true,
        res = deps.proxy_rx.changed() => res.is_err() || *deps.cancel_rx.borrow(),
        () = tokio::time::sleep(delay) => *deps.cancel_rx.borrow(),
    }
}

async fn run_one_session(deps: &mut SupervisorDeps) -> std::result::Result<SessionExit, SessionError> {
    if *deps.cancel_rx.borrow() {
        return Ok(SessionExit::Cancelled);
    }
    // Snapshot the proxy and token generations before dialing so any change that arrives while
    // connecting or authenticating is never missed.
    let _ = deps.proxy_rx.borrow_and_update();
    let _ = deps.tokens_rx.borrow_and_update();

    let (keys, token_hashes) = {
        let config = deps.config.read().unwrap_or_else(|p| p.into_inner());
        (config.keys.clone(), config.keys.token_hashes(&config.declared))
    };
    let inbox_id = keys.inbox_id().map_err(|e| SessionError { reason: format!("{e}"), was_ready: false })?;
    let expected_origin =
        canonical_origin(&deps.service_url).map_err(|e| SessionError { reason: format!("{e}"), was_ready: false })?;
    let ws_url = ws_endpoint_for(&deps.service_url, &inbox_id)
        .map_err(|e| SessionError { reason: format!("{e}"), was_ready: false })?;

    let mut ws = tokio::select! {
        biased;
        () = wait_cancelled(&mut deps.cancel_rx) => return Ok(SessionExit::Cancelled),
        res = deps.proxy_rx.changed() => {
            return Ok(if res.is_ok() { SessionExit::ProxyChanged } else { SessionExit::Cancelled });
        }
        dial = connect_ws(&ws_url, deps.service_token.as_deref()) => {
            dial.map_err(|e| SessionError { reason: short_error(&e), was_ready: false })?
        }
    };

    // Authenticate with fresh Ed25519 challenge-response bound to the configured origin.
    let auth_fut = tokio::time::timeout(AUTH_TIMEOUT, async {
        let nonce = read_challenge(&mut ws, &inbox_id, &expected_origin).await?;
        let sig = keys.sign_auth(&expected_origin, "connect", &nonce)?;
        let token_hashes = token_hashes?;
        let auth = json!({
            "type": "auth",
            "action": "connect",
            "sign_pub": keys.sign_pub_b64u()?,
            "seal_pub": keys.seal_pub_b64u()?,
            "sig": sig,
            "tokens": token_hashes,
        });
        ws.send(Message::Text(auth.to_string().into())).await?;
        while let Some(frame) = ws.next().await {
            let msg = frame?;
            if let Message::Text(text) = msg {
                let val: Value = serde_json::from_str(&text).context("bad JSON from webhook relay")?;
                match val["type"].as_str() {
                    Some("ready") => return Ok(()),
                    Some("error") => {
                        let code = val["code"].as_str().unwrap_or("auth_failed");
                        bail!("relay refused connection ({code})");
                    }
                    _ => {}
                }
            }
        }
        bail!("connection closed during authentication")
    });

    tokio::select! {
        biased;
        () = wait_cancelled(&mut deps.cancel_rx) => {
            let _ = ws.close(None).await;
            return Ok(SessionExit::Cancelled);
        }
        res = deps.proxy_rx.changed() => {
            let _ = ws.close(None).await;
            return Ok(if res.is_ok() { SessionExit::ProxyChanged } else { SessionExit::Cancelled });
        }
        res = auth_fut => {
            res.map_err(|_| SessionError { reason: "Authentication timed out".to_owned(), was_ready: false })?
                .map_err(|e| SessionError { reason: short_error(&e), was_ready: false })?;
        }
    }

    (deps.set_status)(
        &deps.plugin_id,
        deps.conn_id,
        PluginWebhookStatus { state: PluginWebhookState::Connected, reason: String::new() },
    );

    let mut ping_interval = tokio::time::interval(PING_INTERVAL);
    ping_interval.tick().await;
    let mut awaiting_pong = false;
    let mut pending: VecDeque<PendingDelivery> = VecDeque::new();
    let _ = deps.space_rx.borrow_and_update();

    loop {
        if *deps.cancel_rx.borrow() {
            let _ = ws.close(None).await;
            return Ok(SessionExit::Cancelled);
        }
        let has_pending = !pending.is_empty();
        tokio::select! {
            biased;
            () = wait_cancelled(&mut deps.cancel_rx) => {
                let _ = ws.close(None).await;
                return Ok(SessionExit::Cancelled);
            }
            res = deps.proxy_rx.changed() => {
                let _ = ws.close(None).await;
                return Ok(if res.is_ok() { SessionExit::ProxyChanged } else { SessionExit::Cancelled });
            }
            res = deps.tokens_rx.changed() => {
                if res.is_err() {
                    let _ = ws.close(None).await;
                    return Ok(SessionExit::Cancelled);
                }
                let hashes = {
                    let config = deps.config.read().unwrap_or_else(|p| p.into_inner());
                    config.keys.token_hashes(&config.declared)
                };
                let hashes = hashes.map_err(|e| SessionError { reason: short_error(&e), was_ready: true })?;
                let frame = json!({ "type": "tokens", "tokens": hashes });
                ws.send(Message::Text(frame.to_string().into()))
                    .await
                    .map_err(|e| SessionError { reason: format!("Connection lost: {e}"), was_ready: true })?;
            }
            res = deps.space_rx.changed(), if has_pending => {
                if res.is_ok() {
                    flush_pending(deps, &mut ws, &mut pending).await?;
                }
            }
            () = tokio::time::sleep(PENDING_STORE_RETRY), if has_pending => {
                flush_pending(deps, &mut ws, &mut pending).await?;
            }
            _ = ping_interval.tick() => {
                if awaiting_pong {
                    let _ = ws.close(None).await;
                    return Err(SessionError { reason: "Connection timed out".to_owned(), was_ready: true });
                }
                awaiting_pong = true;
                ws.send(Message::Ping(Vec::new().into()))
                    .await
                    .map_err(|e| SessionError { reason: format!("Keepalive failed: {e}"), was_ready: true })?;
            }
            incoming = ws.next() => {
                match incoming {
                    None => {
                        return Err(SessionError { reason: "Connection closed by relay".to_owned(), was_ready: true });
                    }
                    Some(Err(err)) => {
                        return Err(SessionError { reason: format!("Connection error: {err}"), was_ready: true });
                    }
                    Some(Ok(Message::Pong(_))) => {
                        awaiting_pong = false;
                    }
                    Some(Ok(Message::Ping(data))) => {
                        let _ = ws.send(Message::Pong(data)).await;
                    }
                    Some(Ok(Message::Close(frame))) => {
                        if let Some(cf) = frame {
                            if u16::from(cf.code) == 4001 {
                                return Ok(SessionExit::Replaced);
                            }
                            if cf.reason == "deleted" {
                                return Ok(SessionExit::Deleted);
                            }
                        }
                        return Err(SessionError { reason: "Connection closed by relay".to_owned(), was_ready: true });
                    }
                    Some(Ok(Message::Text(text))) => {
                        awaiting_pong = false;
                        if let Some(exit) = handle_relay_message(deps, &mut ws, &text, &mut pending).await? {
                            return Ok(exit);
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }
}

async fn read_challenge(ws: &mut HookWebSocket, expected_inbox: &str, expected_origin: &str) -> Result<String> {
    while let Some(frame) = ws.next().await {
        let msg = frame?;
        if let Message::Text(text) = msg {
            let val: Value = serde_json::from_str(&text).context("invalid challenge JSON from relay")?;
            if val["type"] == "challenge" {
                let nonce = val["nonce"].as_str().context("challenge missing nonce")?.to_owned();
                let inbox = val["inbox"].as_str().unwrap_or_default();
                let origin = val["origin"].as_str().context("challenge missing origin")?;
                if inbox != expected_inbox {
                    bail!("relay challenge inbox mismatch");
                }
                let normalized = origin.trim().trim_end_matches('/').to_ascii_lowercase();
                if normalized != expected_origin {
                    bail!("relay challenge origin mismatch");
                }
                return Ok(nonce);
            }
            if val["type"] == "error" {
                let code = val["code"].as_str().unwrap_or("error");
                bail!("relay error ({code})");
            }
        }
    }
    bail!("relay closed connection before sending challenge")
}

async fn handle_relay_message(
    deps: &SupervisorDeps,
    ws: &mut HookWebSocket,
    text: &str,
    pending: &mut VecDeque<PendingDelivery>,
) -> std::result::Result<Option<SessionExit>, SessionError> {
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return Ok(None);
    };
    match val["type"].as_str() {
        Some("replaced") => return Ok(Some(SessionExit::Replaced)),
        Some("deleted") => return Ok(Some(SessionExit::Deleted)),
        Some("delivery") => {
            let seq = val["seq"].as_u64().unwrap_or(0);
            let Some(delivery_id) = val["delivery"].as_str() else {
                return Ok(None);
            };
            let Some(sealed_b64) = val["sealed"].as_str() else {
                return Ok(None);
            };
            let Ok(sealed_bytes) = STANDARD.decode(sealed_b64) else {
                crate::host_log!("webhook {}: invalid base64 payload", deps.plugin_id);
                send_ack(ws, seq, delivery_id).await?;
                return Ok(None);
            };
            let keys = deps.config.read().unwrap_or_else(|p| p.into_inner()).keys.clone();
            let opened = match keys.open_sealed(delivery_id, &sealed_bytes) {
                Ok(ok) => ok,
                Err(why) => {
                    crate::host_log!("webhook {}: could not open sealed delivery: {why}", deps.plugin_id);
                    send_ack(ws, seq, delivery_id).await?;
                    return Ok(None);
                }
            };
            let mut item = PendingDelivery::new(seq, opened);
            if pending.is_empty() {
                match try_commit_delivery(deps, &mut item) {
                    CommitOutcome::Ack => {
                        send_ack(ws, seq, &item.opened.delivery).await?;
                    }
                    CommitOutcome::RetryLater => {
                        pending.push_back(item);
                    }
                }
            } else {
                let already = pending.iter().any(|p| p.seq == item.seq && p.opened.delivery == item.opened.delivery);
                if !already && pending.len() < MAX_PENDING_STORE {
                    pending.push_back(item);
                }
                flush_pending(deps, ws, pending).await?;
            }
        }
        _ => {}
    }
    Ok(None)
}

async fn send_ack(ws: &mut HookWebSocket, seq: u64, delivery_id: &str) -> std::result::Result<(), SessionError> {
    let ack = json!({ "type": "ack", "seq": seq, "delivery": delivery_id });
    ws.send(Message::Text(ack.to_string().into()))
        .await
        .map_err(|e| SessionError { reason: format!("Ack failed: {e}"), was_ready: true })
}

async fn flush_pending(
    deps: &SupervisorDeps,
    ws: &mut HookWebSocket,
    pending: &mut VecDeque<PendingDelivery>,
) -> std::result::Result<(), SessionError> {
    while let Some(front) = pending.front_mut() {
        match try_commit_delivery(deps, front) {
            CommitOutcome::Ack => {
                let item = pending.pop_front().expect("checked front");
                send_ack(ws, item.seq, &item.opened.delivery).await?;
            }
            CommitOutcome::RetryLater => break,
        }
    }
    Ok(())
}

/// Verifies (if not yet verified) and durably stores an opened delivery BEFORE acknowledging it
/// to the relay. Returns [`CommitOutcome::RetryLater`] when the verification secret cannot be read
/// right now (e.g. locked OS Keychain) or when the local SQLite queue is full or temporarily
/// unwritable, keeping the delivery in the connection's in-memory buffer until it can proceed.
fn try_commit_delivery(deps: &SupervisorDeps, item: &mut PendingDelivery) -> CommitOutcome {
    if item.verified_webhook_id.is_none() {
        if item.read_secret_at.is_some_and(|at| Instant::now() < at) {
            return CommitOutcome::RetryLater;
        }
        let (keys, declared) = {
            let cfg = deps.config.read().unwrap_or_else(|p| p.into_inner());
            (cfg.keys.clone(), cfg.declared.clone())
        };
        match verify_delivery(&deps.plugin_id, &declared, &keys, &deps.secrets, &item.opened) {
            VerifyOutcome::UnknownToken => {
                crate::host_log!("webhook {}: dropped delivery with unknown token", deps.plugin_id);
                return CommitOutcome::Ack;
            }
            VerifyOutcome::MissingSecret { webhook_id, secret_key } => {
                crate::host_log!(
                    "webhook {}/{webhook_id}: dropped delivery because secret `{secret_key}` is not set",
                    deps.plugin_id
                );
                return CommitOutcome::Ack;
            }
            VerifyOutcome::SecretUnreadable { webhook_id, secret_key, reason } => {
                if !item.logged_wait {
                    crate::host_log!(
                        "webhook {}/{webhook_id}: could not read secret `{secret_key}` ({reason}); holding delivery until readable",
                        deps.plugin_id
                    );
                    item.logged_wait = true;
                }
                item.read_secret_at = Some(Instant::now() + item.secret_wait);
                item.secret_wait = (item.secret_wait * 2).min(SECRET_RETRY_MAX);
                return CommitOutcome::RetryLater;
            }
            VerifyOutcome::BadSignature { webhook_id } => {
                crate::host_log!("webhook {}/{webhook_id}: dropped delivery with invalid signature", deps.plugin_id);
                return CommitOutcome::Ack;
            }
            VerifyOutcome::Accepted(webhook) => {
                item.verified_webhook_id = Some(webhook.id.clone());
                item.logged_wait = false;
            }
        }
    }

    let webhook_id = item.verified_webhook_id.as_deref().expect("verified above");
    match deps.store.enqueue_verified(
        &deps.plugin_id,
        webhook_id,
        &item.opened.delivery,
        &item.opened.headers,
        &item.opened.body,
        item.opened.received_ms,
    ) {
        Ok(EnqueueOutcome::Queued) => {
            (deps.on_queued)(&deps.plugin_id);
            CommitOutcome::Ack
        }
        Ok(EnqueueOutcome::Duplicate) => CommitOutcome::Ack,
        Ok(EnqueueOutcome::QueueFull) => {
            if !item.logged_wait {
                crate::host_log!(
                    "webhook {}/{webhook_id}: local queue full; holding delivery in connection buffer until room opens",
                    deps.plugin_id
                );
                item.logged_wait = true;
            }
            CommitOutcome::RetryLater
        }
        Err(why) => {
            if !item.logged_wait {
                crate::host_log!("webhook {}: failed to store delivery ({why}); retrying", deps.plugin_id);
                item.logged_wait = true;
            }
            CommitOutcome::RetryLater
        }
    }
}

fn short_error(err: &anyhow::Error) -> String {
    let raw = err.to_string();
    // Never include paths containing webhook inbox IDs or tokens in status reasons.
    if let Some((before, _)) = raw.split_once("/v1/inbox/") {
        return before.trim().to_owned();
    }
    raw.chars().take(160).collect()
}
