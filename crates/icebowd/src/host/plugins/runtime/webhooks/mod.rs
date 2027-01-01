//! Host-side webhook coordinator: manages cached per-plugin inbox keys, relay WebSocket
//! supervisors, per-plugin concurrent delivery workers, and durable SQLite queue expiry.

pub(crate) mod client;
pub(crate) mod crypto;
pub(crate) mod store;
#[cfg(test)]
mod tests;
pub(crate) mod verify;
pub(crate) mod ws;

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{PluginWebhookState, PluginWebhookStatus, PluginWebhookSummary};
use tokio::sync::{Notify, watch};

use self::{
    client::{ActivePluginConfig, SupervisorDeps, delete_inbox, run_supervisor},
    crypto::{InboxKeys, WEBHOOK_INBOX_SECRET_KEY},
    store::{QueuedWebhook, WebhookStore},
};
use crate::{
    host::{
        plugins::triggers::{DeclaredWebhook, WebhookVerify, now_unix_ms},
        shared::{Change, Shared},
    },
    machine::vault::{SecretRead, SecretVault},
};

/// Default Icebow webhook relay, replaced by `ICEBOW_HOOKS` or disabled with `ICEBOW_HOOKS=off`.
pub(crate) const SERVICE: &str = "https://hooks.icebow.dev";
/// Per-call deadline for `plugin.webhook` delivery to a plugin subprocess.
pub(crate) const WEBHOOK_CALL_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_DELIVERY_POLL: Duration = Duration::from_secs(60);
const DB_WRITE_RETRY_BASE: Duration = Duration::from_millis(250);
const DB_WRITE_RETRY_MAX: Duration = Duration::from_secs(30);
const UNREADABLE_KEY_RETRY: Duration = Duration::from_secs(30);
const QUEUE_EXPIRE_SWEEP: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeliverOutcome {
    /// Plugin handled (or permanently skipped) the delivery; delete it from the queue.
    Done,
    /// A call reached the plugin and failed; increment attempt count and retry (up to 3 tries).
    Retry,
    /// Circuit breaker is open; defer without counting a retry attempt.
    DeferFor(Duration),
    /// Plugin is disabled or waiting for Node; leave SQLite rows untouched until woken.
    Paused,
}

#[derive(Debug, Clone)]
pub(crate) enum KeyState {
    Present(InboxKeys),
    Absent,
    Unreadable(String),
}

pub(crate) type BoxDeliverFuture = Pin<Box<dyn Future<Output = DeliverOutcome> + Send + 'static>>;
type DeliverFn = Arc<dyn Fn(QueuedWebhook) -> BoxDeliverFuture + Send + Sync>;

fn env_service_url() -> Option<String> {
    let raw = std::env::var("ICEBOW_HOOKS").unwrap_or_else(|_| SERVICE.to_owned());
    parse_service_url(&raw)
}

pub(crate) fn parse_service_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("off") {
        return None;
    }
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return None;
    }
    Some(trimmed.to_owned())
}

fn env_service_token() -> Option<String> {
    std::env::var("ICEBOW_HOOKS_TOKEN").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

struct ActiveConn {
    conn_id: u64,
    inbox_id: String,
    config: Arc<RwLock<ActivePluginConfig>>,
    tokens_tx: watch::Sender<u64>,
    cancel_tx: watch::Sender<bool>,
}

impl ActiveConn {
    fn stop(&self) {
        let _ = self.cancel_tx.send(true);
    }
}

struct WorkerEntry {
    notify: Arc<Notify>,
    generation: u64,
}

pub(crate) struct Webhooks {
    shared: Arc<Shared>,
    secrets: Arc<SecretVault>,
    store: Arc<WebhookStore>,
    service_override: Mutex<Option<Option<String>>>,
    token_override: Mutex<Option<Option<String>>>,
    key_cache: Mutex<HashMap<String, KeyState>>,
    next_conn_id: AtomicU64,
    connections: Mutex<HashMap<String, ActiveConn>>,
    statuses: Mutex<HashMap<String, PluginWebhookStatus>>,
    deliver_fn: Mutex<Option<DeliverFn>>,
    workers: Mutex<HashMap<String, WorkerEntry>>,
    space_tx: watch::Sender<u64>,
    proxy_tx: watch::Sender<u64>,
    janitor_notify: Arc<Notify>,
    stopped: AtomicBool,
    started: AtomicBool,
}

impl Webhooks {
    pub(crate) fn new(shared: Arc<Shared>, secrets: Arc<SecretVault>) -> Arc<Self> {
        let store = Arc::new(WebhookStore::new(shared.clone()));
        let (space_tx, _) = watch::channel(0u64);
        let (proxy_tx, _) = watch::channel(0u64);
        Arc::new(Self {
            shared,
            secrets,
            store,
            service_override: Mutex::new(None),
            token_override: Mutex::new(None),
            key_cache: Mutex::new(HashMap::new()),
            next_conn_id: AtomicU64::new(1),
            connections: Mutex::new(HashMap::new()),
            statuses: Mutex::new(HashMap::new()),
            deliver_fn: Mutex::new(None),
            workers: Mutex::new(HashMap::new()),
            space_tx,
            proxy_tx,
            janitor_notify: Arc::new(Notify::new()),
            stopped: AtomicBool::new(false),
            started: AtomicBool::new(false),
        })
    }

    pub(crate) fn service_url(&self) -> Option<String> {
        if let Some(ov) = self.service_override.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return ov;
        }
        env_service_url()
    }

    pub(crate) fn service_token(&self) -> Option<String> {
        if let Some(ov) = self.token_override.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return ov;
        }
        env_service_token()
    }

    #[cfg(test)]
    pub(crate) fn set_test_service(&self, url: Option<String>, token: Option<String>) {
        *self.service_override.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(url.and_then(|u| parse_service_url(&u)));
        *self.token_override.lock().unwrap_or_else(|p| p.into_inner()) = Some(token);
    }

    #[cfg(test)]
    pub(crate) fn store(&self) -> &Arc<WebhookStore> {
        &self.store
    }

    /// Reads inbox keys from the in-memory cache, falling back to the vault only on cache miss.
    /// Distinguishes `Present`, `Absent`, and `Unreadable` (e.g., locked/denied OS Keychain).
    pub(crate) fn key_state(&self, plugin_id: &str) -> KeyState {
        if let Some(cached) = self.key_cache.lock().unwrap_or_else(|p| p.into_inner()).get(plugin_id).cloned() {
            return cached;
        }
        self.refresh_key_state(plugin_id)
    }

    /// Re-reads inbox keys directly from the vault and updates the in-memory cache.
    pub(crate) fn refresh_key_state(&self, plugin_id: &str) -> KeyState {
        let state = match self.secrets.read_state(plugin_id, WEBHOOK_INBOX_SECRET_KEY) {
            SecretRead::Present(raw) => match InboxKeys::parse_json(&raw) {
                Ok(keys) => {
                    self.secrets.set_scrub_values(plugin_id, WEBHOOK_INBOX_SECRET_KEY, keys.scrub_values());
                    KeyState::Present(keys)
                }
                Err(why) => KeyState::Unreadable(format!("Stored webhook keys are invalid: {why}")),
            },
            SecretRead::Absent => KeyState::Absent,
            SecretRead::Unreadable(why) => KeyState::Unreadable(why),
        };
        let is_unreadable = matches!(state, KeyState::Unreadable(_));
        self.key_cache.lock().unwrap_or_else(|p| p.into_inner()).insert(plugin_id.to_owned(), state.clone());
        if is_unreadable {
            self.janitor_notify.notify_one();
        }
        state
    }

    pub(crate) fn load_keys(&self, plugin_id: &str) -> Option<InboxKeys> {
        match self.key_state(plugin_id) {
            KeyState::Present(keys) => Some(keys),
            KeyState::Absent | KeyState::Unreadable(_) => None,
        }
    }

    pub(crate) fn save_keys(&self, plugin_id: &str, keys: &InboxKeys) -> Result<()> {
        let raw = keys.to_json()?;
        self.secrets.set(plugin_id, WEBHOOK_INBOX_SECRET_KEY, Some(&raw))?;
        self.secrets.set_scrub_values(plugin_id, WEBHOOK_INBOX_SECRET_KEY, keys.scrub_values());
        self.key_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(plugin_id.to_owned(), KeyState::Present(keys.clone()));
        Ok(())
    }

    pub(crate) fn clear_keys(&self, plugin_id: &str) {
        let _ = self.secrets.set(plugin_id, WEBHOOK_INBOX_SECRET_KEY, None);
        self.key_cache.lock().unwrap_or_else(|p| p.into_inner()).insert(plugin_id.to_owned(), KeyState::Absent);
    }

    /// Loads or initializes/reconciles keys for a plugin with declared webhooks.
    /// Never generates new keys over existing keys that could not be read from the vault/Keychain.
    /// When `wait_for_synced` is true and keys are absent, waits for the paired-host key relay.
    pub(crate) fn ensure_keys(
        &self,
        plugin_id: &str,
        declared: &[DeclaredWebhook],
        wait_for_synced: bool,
    ) -> Result<(KeyState, bool)> {
        if declared.is_empty() {
            return Ok((KeyState::Absent, false));
        }
        let ids: Vec<&str> = declared.iter().map(|w| w.id.as_str()).collect();
        match self.refresh_key_state(plugin_id) {
            KeyState::Present(mut existing) => {
                let changed = existing.add_webhook_ids(&ids)?;
                if changed {
                    self.save_keys(plugin_id, &existing)?;
                }
                Ok((KeyState::Present(existing), changed))
            }
            KeyState::Unreadable(why) => {
                crate::host_log!(
                    "webhook keys for plugin `{plugin_id}` could not be read ({why}); keeping existing vault entry"
                );
                Ok((KeyState::Unreadable(why), false))
            }
            KeyState::Absent => {
                if wait_for_synced {
                    return Ok((KeyState::Absent, false));
                }
                let fresh = InboxKeys::generate(&ids)?;
                self.save_keys(plugin_id, &fresh)?;
                Ok((KeyState::Present(fresh), true))
            }
        }
    }

    /// Builds UI webhook summaries, status, and presence flag in one cached lookup (zero Keychain
    /// reads once keys are loaded in memory).
    pub(crate) fn summary_bundle(
        &self,
        plugin_id: &str,
        declared: &[DeclaredWebhook],
        enabled: bool,
        runs_here: bool,
        waiting_for_synced: bool,
    ) -> (Vec<PluginWebhookSummary>, Option<PluginWebhookStatus>, bool) {
        if declared.is_empty() {
            return (Vec::new(), None, false);
        }
        let base = self.service_url();
        let state = self.key_state(plugin_id);
        let keys = match &state {
            KeyState::Present(k) => Some(k),
            KeyState::Absent | KeyState::Unreadable(_) => None,
        };
        let inbox_id = keys.and_then(|k| k.inbox_id().ok());
        let summaries = declared
            .iter()
            .map(|wh| {
                let url = match (&base, &inbox_id, keys.and_then(|k| k.tokens.get(&wh.id))) {
                    (Some(b), Some(inbox), Some(tok)) => format!("{b}/{inbox}/{tok}"),
                    _ => String::new(),
                };
                let (secret_key, secret_missing) = match &wh.verify {
                    WebhookVerify::HmacSha256 { secret, .. } => {
                        (secret.clone(), !self.secrets.is_configured(plugin_id, secret))
                    }
                    WebhookVerify::Plugin => (String::new(), false),
                };
                PluginWebhookSummary {
                    id: wh.id.clone(),
                    label: wh.display_label().to_owned(),
                    url,
                    verify: wh.verify.kind(),
                    secret_key,
                    secret_missing,
                }
            })
            .collect();

        let status = if base.is_none() {
            Some(PluginWebhookStatus { state: PluginWebhookState::Disabled, reason: String::new() })
        } else if !enabled || !runs_here {
            Some(PluginWebhookStatus { state: PluginWebhookState::Idle, reason: String::new() })
        } else {
            match &state {
                KeyState::Unreadable(_) => {
                    Some(PluginWebhookStatus { state: PluginWebhookState::KeysUnreadable, reason: String::new() })
                }
                KeyState::Absent if waiting_for_synced => {
                    Some(PluginWebhookStatus { state: PluginWebhookState::WaitingForKeys, reason: String::new() })
                }
                KeyState::Absent => {
                    Some(PluginWebhookStatus { state: PluginWebhookState::Connecting, reason: String::new() })
                }
                KeyState::Present(_) => {
                    let guard = self.statuses.lock().unwrap_or_else(|p| p.into_inner());
                    Some(guard.get(plugin_id).cloned().unwrap_or(PluginWebhookStatus {
                        state: PluginWebhookState::Connecting,
                        reason: String::new(),
                    }))
                }
            }
        };

        (summaries, status, keys.is_some())
    }

    /// Updates a plugin's live webhook status only if `conn_id` is still the active connection for
    /// that plugin, preventing stopped or replaced tasks from overwriting newer status.
    fn set_status_for_conn(self: &Arc<Self>, plugin_id: &str, conn_id: u64, status: PluginWebhookStatus) {
        let is_current = self
            .connections
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(plugin_id)
            .is_some_and(|c| c.conn_id == conn_id);
        if !is_current {
            return;
        }
        let changed = {
            let mut guard = self.statuses.lock().unwrap_or_else(|p| p.into_inner());
            if guard.get(plugin_id) == Some(&status) {
                false
            } else {
                guard.insert(plugin_id.to_owned(), status);
                true
            }
        };
        if changed {
            self.shared.tell(Change::Settings);
        }
    }

    fn clear_exited_conn(&self, plugin_id: &str, conn_id: u64) {
        let mut guard = self.connections.lock().unwrap_or_else(|p| p.into_inner());
        if guard.get(plugin_id).is_some_and(|c| c.conn_id == conn_id) {
            guard.remove(plugin_id);
        }
    }

    /// Reconciles the live relay WebSocket for `plugin_id` against current enablement, ownership,
    /// declared webhooks, and keys.
    pub(crate) fn sync_connection(
        self: &Arc<Self>,
        plugin_id: &str,
        declared: &[DeclaredWebhook],
        enabled: bool,
        owns_here: bool,
    ) {
        if self.stopped.load(Ordering::SeqCst) || !self.started.load(Ordering::SeqCst) {
            return;
        }
        let want_live = enabled && owns_here && !declared.is_empty();
        let service = want_live.then(|| self.service_url()).flatten();
        let keys = service.as_ref().and_then(|_| self.load_keys(plugin_id));
        let inbox_id = keys.as_ref().and_then(|k| k.inbox_id().ok());

        let (Some(service_url), Some(keys), Some(inbox_id)) = (service, keys, inbox_id) else {
            self.stop_connection(plugin_id);
            return;
        };

        let mut guard = self.connections.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.get(plugin_id)
            && existing.inbox_id == inbox_id
        {
            let tokens_changed = {
                let mut cfg = existing.config.write().unwrap_or_else(|p| p.into_inner());
                let changed = cfg.keys.tokens != keys.tokens || cfg.declared != declared;
                cfg.keys = keys;
                cfg.declared = declared.to_vec();
                changed
            };
            if tokens_changed {
                existing.tokens_tx.send_modify(|n| *n = n.wrapping_add(1));
            }
            return;
        }

        if let Some(old) = guard.remove(plugin_id) {
            old.stop();
        }

        let conn_id = self.next_conn_id.fetch_add(1, Ordering::SeqCst);
        let config = Arc::new(RwLock::new(ActivePluginConfig { keys, declared: declared.to_vec() }));
        let (tokens_tx, tokens_rx) = watch::channel(0u64);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        guard.insert(
            plugin_id.to_owned(),
            ActiveConn { conn_id, inbox_id, config: config.clone(), tokens_tx, cancel_tx },
        );
        drop(guard);

        let weak_status = Arc::downgrade(self);
        let weak_exit = Arc::downgrade(self);
        let weak_queued = Arc::downgrade(self);
        let deps = SupervisorDeps {
            conn_id,
            plugin_id: plugin_id.to_owned(),
            service_url,
            service_token: self.service_token(),
            config,
            secrets: self.secrets.clone(),
            store: self.store.clone(),
            on_queued: Arc::new(move |pid| {
                if let Some(me) = weak_queued.upgrade() {
                    me.notify_queued(pid);
                }
            }),
            space_rx: self.space_tx.subscribe(),
            proxy_rx: self.proxy_tx.subscribe(),
            tokens_rx,
            cancel_rx,
            set_status: Arc::new(move |pid, cid, status| {
                if let Some(me) = weak_status.upgrade() {
                    me.set_status_for_conn(pid, cid, status);
                }
            }),
            on_exit: Arc::new(move |pid, cid| {
                if let Some(me) = weak_exit.upgrade() {
                    me.clear_exited_conn(pid, cid);
                }
            }),
        };

        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(run_supervisor(deps));
        }
    }

    pub(crate) fn stop_connection(&self, plugin_id: &str) {
        if let Some(old) = self.connections.lock().unwrap_or_else(|p| p.into_inner()).remove(plugin_id) {
            old.stop();
        }
        self.statuses.lock().unwrap_or_else(|p| p.into_inner()).remove(plugin_id);
    }

    /// Deletes an inbox nothing here listens to any more, so its address is refused from then on.
    pub(crate) async fn delete_remote_inbox(&self, keys: &InboxKeys) {
        let Some(base_url) = self.service_url() else {
            return;
        };
        let token = self.service_token();
        if let Err(why) = delete_inbox(&base_url, token.as_deref(), keys).await {
            crate::host_log!("could not delete webhook inbox on relay: {why:#}");
        }
    }

    /// Replaces inbox keys & tokens for `plugin_id`: saves the new keys FIRST so a vault write
    /// failure leaves the existing keys and live connection intact, then stops the old connection
    /// and deletes the old inbox on the relay.
    pub(crate) async fn rotate_keys(
        self: &Arc<Self>,
        plugin_id: &str,
        declared: &[DeclaredWebhook],
    ) -> Result<InboxKeys> {
        if declared.is_empty() {
            bail!("Plugin `{plugin_id}` does not declare any webhooks.");
        }
        let old_keys = self.load_keys(plugin_id);
        let ids: Vec<&str> = declared.iter().map(|w| w.id.as_str()).collect();
        let fresh = InboxKeys::generate(&ids)?;
        // Persist BEFORE stopping the old connection so a write failure keeps the old inbox live.
        self.save_keys(plugin_id, &fresh)?;
        self.stop_connection(plugin_id);
        if let Some(old) = old_keys {
            self.delete_remote_inbox(&old).await;
        }
        Ok(fresh)
    }

    pub(crate) fn forget_plugin(&self, plugin_id: &str) {
        self.stop_connection(plugin_id);
        self.store.forget_plugin(plugin_id);
        self.signal_queue_space();
        self.clear_keys(plugin_id);
    }

    pub(crate) fn on_proxy_changed(&self) {
        self.proxy_tx.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn signal_queue_space(&self) {
        self.space_tx.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Tells the plugin's delivery worker that a new row was enqueued without clearing retry or
    /// circuit-breaker pauses on older rows.
    pub(crate) fn notify_queued(self: &Arc<Self>, plugin_id: &str) {
        self.ensure_plugin_worker(plugin_id);
    }

    /// Clears retry/deferral pauses for `plugin_id` and wakes its worker (used when the plugin
    /// becomes ready to take calls again: enable, reload, or Node.js download finished).
    pub(crate) fn resume_plugin_delivery(self: &Arc<Self>, plugin_id: &str) {
        self.store.wake_plugin(plugin_id);
        self.ensure_plugin_worker(plugin_id);
    }

    fn ensure_plugin_worker(self: &Arc<Self>, plugin_id: &str) {
        if self.stopped.load(Ordering::SeqCst) || !self.started.load(Ordering::SeqCst) {
            return;
        }
        let deliver_fn = self.deliver_fn.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(deliver_fn) = deliver_fn else { return };

        let mut guard = self.workers.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = guard.get_mut(plugin_id) {
            existing.generation = existing.generation.wrapping_add(1);
            existing.notify.notify_one();
            return;
        }
        let notify = Arc::new(Notify::new());
        guard.insert(plugin_id.to_owned(), WorkerEntry { notify: notify.clone(), generation: 0 });
        drop(guard);

        let me = self.clone();
        let pid = plugin_id.to_owned();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                me.run_plugin_worker(pid, notify, deliver_fn).await;
            });
        }
    }

    async fn run_plugin_worker(self: Arc<Self>, plugin_id: String, notify: Arc<Notify>, deliver_one: DeliverFn) {
        let mut completed_seqs: HashSet<u64> = HashSet::new();
        let mut db_backoff = DB_WRITE_RETRY_BASE;
        let mut seen_gen = 0u64;

        if let Ok(pruned) = self.store.prune_expired(now_unix_ms())
            && pruned > 0
        {
            self.signal_queue_space();
        }

        loop {
            if self.stopped.load(Ordering::SeqCst) {
                break;
            }
            if let Some(cur) = self.workers.lock().unwrap_or_else(|p| p.into_inner()).get(&plugin_id) {
                seen_gen = cur.generation;
            }
            let now_ms = now_unix_ms();
            let oldest = match self.store.oldest_for_plugin(&plugin_id) {
                Ok(item) => item,
                Err(why) => {
                    crate::host_log!("webhook {plugin_id}: failed reading local queue ({why}); pausing");
                    self.sleep_or_wake(&notify, db_backoff).await;
                    db_backoff = (db_backoff * 2).min(DB_WRITE_RETRY_MAX);
                    continue;
                }
            };

            let Some((item, next_try_ms)) = oldest else {
                if self.try_finish_worker(&plugin_id, &notify, seen_gen) {
                    return;
                }
                continue;
            };

            let seq = item.seq;
            if completed_seqs.contains(&seq) {
                // Already answered by the plugin; retry ONLY the SQLite delete.
                match self.store.mark_done(seq) {
                    Ok(()) => {
                        completed_seqs.remove(&seq);
                        db_backoff = DB_WRITE_RETRY_BASE;
                        self.signal_queue_space();
                    }
                    Err(why) => {
                        crate::host_log!("webhook {plugin_id}: failed deleting completed delivery #{seq}: {why}");
                        self.sleep_or_wake(&notify, db_backoff).await;
                        db_backoff = (db_backoff * 2).min(DB_WRITE_RETRY_MAX);
                    }
                }
                continue;
            }

            // Preserve strict FIFO ordering within a plugin: wait while the oldest row is paused.
            if next_try_ms > now_ms {
                let wait_ms = next_try_ms.saturating_sub(now_ms).clamp(20, MAX_DELIVERY_POLL.as_millis() as u64);
                self.sleep_or_wake(&notify, Duration::from_millis(wait_ms)).await;
                continue;
            }

            match (deliver_one)(item).await {
                DeliverOutcome::Done => match self.store.mark_done(seq) {
                    Ok(()) => {
                        db_backoff = DB_WRITE_RETRY_BASE;
                        self.signal_queue_space();
                    }
                    Err(why) => {
                        completed_seqs.insert(seq);
                        crate::host_log!(
                            "webhook {plugin_id}: delivered #{seq} but failed updating queue ({why}); pausing"
                        );
                        self.sleep_or_wake(&notify, db_backoff).await;
                        db_backoff = (db_backoff * 2).min(DB_WRITE_RETRY_MAX);
                    }
                },
                DeliverOutcome::Retry => match self.store.mark_failed(seq, now_unix_ms()) {
                    Ok(dropped) => {
                        db_backoff = DB_WRITE_RETRY_BASE;
                        if dropped {
                            self.signal_queue_space();
                        }
                    }
                    Err(why) => {
                        crate::host_log!("webhook {plugin_id}: failed recording retry for #{seq} ({why}); pausing");
                        self.sleep_or_wake(&notify, db_backoff).await;
                        db_backoff = (db_backoff * 2).min(DB_WRITE_RETRY_MAX);
                    }
                },
                DeliverOutcome::DeferFor(delay) => {
                    let until = now_unix_ms().saturating_add(delay.as_millis() as u64);
                    match self.store.defer_until(seq, until) {
                        Ok(()) => {
                            db_backoff = DB_WRITE_RETRY_BASE;
                        }
                        Err(why) => {
                            crate::host_log!("webhook {plugin_id}: failed deferring #{seq} ({why}); pausing");
                            self.sleep_or_wake(&notify, db_backoff).await;
                            db_backoff = (db_backoff * 2).min(DB_WRITE_RETRY_MAX);
                        }
                    }
                }
                DeliverOutcome::Paused => {
                    // Leave disabled/waiting-for-Node rows completely untouched in SQLite until woken.
                    if self.try_finish_worker(&plugin_id, &notify, seen_gen) {
                        return;
                    }
                }
            }
        }

        let mut guard = self.workers.lock().unwrap_or_else(|p| p.into_inner());
        if guard.get(&plugin_id).is_some_and(|e| Arc::ptr_eq(&e.notify, &notify)) {
            guard.remove(&plugin_id);
        }
    }

    fn try_finish_worker(&self, plugin_id: &str, notify: &Arc<Notify>, seen_gen: u64) -> bool {
        let mut guard = self.workers.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.get(plugin_id) {
            if !Arc::ptr_eq(&entry.notify, notify) {
                return true;
            }
            if entry.generation != seen_gen && !self.stopped.load(Ordering::SeqCst) {
                return false;
            }
            guard.remove(plugin_id);
        }
        true
    }

    async fn sleep_or_wake(&self, notify: &Notify, dur: Duration) {
        tokio::select! {
            () = notify.notified() => {}
            () = tokio::time::sleep(dur) => {}
        }
    }

    fn unreadable_plugins(&self) -> Vec<String> {
        self.key_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|&(_, st)| matches!(st, KeyState::Unreadable(_)))
            .map(|(pid, _)| pid.clone())
            .collect()
    }

    pub(crate) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let conns: Vec<ActiveConn> =
            self.connections.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(_, c)| c).collect();
        for c in conns {
            c.stop();
        }
        let workers: Vec<Arc<Notify>> =
            self.workers.lock().unwrap_or_else(|p| p.into_inner()).drain().map(|(_, e)| e.notify).collect();
        for n in workers {
            n.notify_one();
        }
        self.janitor_notify.notify_one();
    }

    /// Starts per-plugin delivery workers for any already-queued deliveries, marks relay
    /// supervisors eligible to run, and starts the periodic expiry & unreadable-key retry janitor.
    pub(crate) fn start_loop<F, R>(self: &Arc<Self>, deliver_one: F, on_keys_recovered: R)
    where
        F: Fn(QueuedWebhook) -> BoxDeliverFuture + Send + Sync + 'static,
        R: Fn(&str) + Send + Sync + 'static,
    {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.deliver_fn.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(deliver_one));

        if let Ok(pruned) = self.store.prune_expired(now_unix_ms())
            && pruned > 0
        {
            self.signal_queue_space();
        }
        if let Ok(plugins) = self.store.queued_plugins() {
            for pid in plugins {
                self.ensure_plugin_worker(&pid);
            }
        }

        let me = self.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                loop {
                    if me.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let unreadable = me.unreadable_plugins();
                    let wait = if unreadable.is_empty() { QUEUE_EXPIRE_SWEEP } else { UNREADABLE_KEY_RETRY };
                    tokio::select! {
                        // Only says that how long to wait has changed: reading the keys again here
                        // would wake this loop again for as long as they cannot be read.
                        () = me.janitor_notify.notified() => continue,
                        () = tokio::time::sleep(wait) => {}
                    }
                    if me.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(pruned) = me.store.prune_expired(now_unix_ms())
                        && pruned > 0
                    {
                        me.signal_queue_space();
                    }
                    for pid in me.unreadable_plugins() {
                        if matches!(me.refresh_key_state(&pid), KeyState::Present(_)) {
                            on_keys_recovered(&pid);
                        }
                    }
                }
            });
        }
    }
}
