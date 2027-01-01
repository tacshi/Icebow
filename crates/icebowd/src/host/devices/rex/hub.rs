//! Multiplexes upstream `rex.data.terminal.v1` streams across multiple Icebow clients watching the
//! same Rex terminal block, and automatically restores a remaining desktop/tablet watcher's
//! viewport size when a smaller watcher (e.g. mobile Icebow) disconnects.
//!
//! Rex allows only one `/api/data` connection per `(client, block)` (rejecting a second with
//! `0x02: duplicate data connection for block`). Because every Icebow client shares the host
//! daemon's single Rex bridge connection, opening the same Rex pane on two devices (e.g. iPhone +
//! iPad, or Mac + iPhone) previously forced the second device onto `format: "vt"` fallback. This
//! hub keeps at most one upstream stream per block, buffers the latest `GHOSTSNP` snapshot + live
//! bytes for instant fan-out to late joiners, and tracks each watcher's viewport so departing
//! smaller clients automatically fit the pane back to whoever remains.

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use serde_json::Value;
use tokio::sync::{Notify, mpsc};

use super::transport::RexDataTarget;

pub(crate) type BlockKey = (String, String, String);

const CHUNK_CAP: usize = 64 * 1024;
const MAX_REPLAY_BYTES: usize = 2 * 1024 * 1024;
const MAX_APC_BYTES: usize = 16 * 1024;
const WATCHER_CHANNEL_CAP: usize = 512;
const MAX_ORPHANED_ENTRIES: usize = 64;
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(5);

pub(super) type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Stream events fanned out by [`RexStreamHub`] to each live watcher of a Rex terminal block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HubEvent {
    Output { host_id: String, session_id: String, block_id: String, data: Vec<u8>, fresh: bool, nonce: Option<u64> },
    Error { host_id: String, session_id: String, block_id: String, error: String },
    Healthy(bool),
}

pub(super) trait RexChunkStream: Send {
    fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>>>;
    fn bytes_received(&self) -> u64;
    fn reconnect_token(&self) -> [u8; 16];
}

pub(super) struct OpenedStream {
    pub host_id: String,
    pub session_id: String,
    pub block_id: String,
    pub target: RexDataTarget,
    pub nonce: u64,
    pub stream: Box<dyn RexChunkStream>,
}

pub(super) trait RexStreamBackend: Send + Sync + 'static {
    fn open_stream(&self, key: BlockKey) -> BoxFuture<'static, Result<OpenedStream>>;
    fn resume_stream(
        &self,
        key: BlockKey,
        target: RexDataTarget,
        reconnect_token: [u8; 16],
        bytes_received: u64,
    ) -> BoxFuture<'static, Result<OpenedStream>>;
    fn read_vt_fallback(&self, key: BlockKey) -> BoxFuture<'static, Result<(BlockKey, Vec<u8>)>>;
    fn resize(&self, key: &BlockKey, cols: u16, rows: u16) -> Result<()>;
    /// Returns `true` when the Rex host has been intentionally disconnected/paused or removed
    /// so the stream hub parks cleanly instead of retrying and emitting connection errors.
    fn is_host_paused(&self, _host: &str) -> bool {
        false
    }
}

/// Drop guard that unsubscribes a watcher synchronously when its connection or watch ends.
pub(crate) struct RexStreamGuard {
    key: BlockKey,
    watcher_id: u64,
    hub: Arc<RexStreamHub>,
}

impl RexStreamGuard {
    pub(crate) fn hub_key(&self) -> BlockKey {
        self.key.clone()
    }

    pub(crate) fn watcher_id(&self) -> u64 {
        self.watcher_id
    }

    pub(crate) fn matches(&self, key: &BlockKey) -> bool {
        self.hub.guard_matches(&self.key, key)
    }

    pub(crate) fn watcher_id_for(&self, key: &BlockKey) -> Option<u64> {
        self.matches(key).then_some(self.watcher_id)
    }

    pub(crate) fn update_viewport_for(&self, key: &BlockKey, cols: u16, rows: u16) -> bool {
        if !self.matches(key) {
            return false;
        }
        self.hub.update_viewport(&self.key, self.watcher_id, (cols, rows));
        true
    }
}

impl Drop for RexStreamGuard {
    fn drop(&mut self) {
        self.hub.unsubscribe(&self.key, self.watcher_id);
    }
}

/// Active subscription handle for one Icebow client watching a Rex terminal block. Dropping this
/// handle unsubscribes the watcher, tears down the upstream stream if no live watchers remain,
/// and triggers auto-fit for any remaining watcher when appropriate.
pub(crate) struct RexStreamSubscription {
    guard: RexStreamGuard,
    rx: Option<mpsc::Receiver<HubEvent>>,
}

impl RexStreamSubscription {
    #[cfg(test)]
    pub(crate) fn watcher_id(&self) -> u64 {
        self.guard.watcher_id
    }

    #[cfg(test)]
    pub(crate) async fn recv(&mut self) -> Option<HubEvent> {
        self.rx.as_mut()?.recv().await
    }

    #[cfg(test)]
    pub(crate) fn update_viewport(&self, cols: u16, rows: u16) {
        self.guard.hub.update_viewport(&self.guard.key, self.guard.watcher_id, (cols, rows));
    }

    pub(crate) fn into_parts(self) -> (RexStreamGuard, Option<mpsc::Receiver<HubEvent>>) {
        (self.guard, self.rx)
    }
}

struct WatcherEntry {
    viewport: Option<(u16, u16)>,
    live_tx: Option<mpsc::Sender<HubEvent>>,
}

struct UpstreamState {
    generation: u64,
    task: tokio::task::JoinHandle<()>,
    refresh_notify: Arc<Notify>,
    healthy: bool,
    resolved_key: BlockKey,
    nonce: Option<u64>,
    replay: Vec<u8>,
    replay_overflowed: bool,
    last_vt_fallback: Option<Vec<u8>>,
    last_error: Option<String>,
    apc_scanner: ApcResizeScanner,
}

#[derive(Default)]
struct BlockEntry {
    watchers: HashMap<u64, WatcherEntry>,
    upstream: Option<UpstreamState>,
    resolved_key: Option<BlockKey>,
    current_size: Option<(u16, u16)>,
    last_resized_by: Option<u64>,
    orphaned_resize: Option<(u16, u16)>,
}

/// Fan-out hub managing live Rex terminal streams and multi-device viewport auto-fit.
pub(crate) struct RexStreamHub {
    backend: Arc<dyn RexStreamBackend>,
    max_replay_bytes: usize,
    blocks: Mutex<HashMap<BlockKey, BlockEntry>>,
    next_watcher_id: AtomicU64,
    next_generation: AtomicU64,
}

impl RexStreamHub {
    pub(super) fn new(backend: Arc<dyn RexStreamBackend>) -> Arc<Self> {
        Self::with_replay_cap(backend, MAX_REPLAY_BYTES)
    }

    fn with_replay_cap(backend: Arc<dyn RexStreamBackend>, max_replay_bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            backend,
            max_replay_bytes,
            blocks: Mutex::new(HashMap::new()),
            next_watcher_id: AtomicU64::new(1),
            next_generation: AtomicU64::new(1),
        })
    }

    /// Subscribes a client watcher to `key`.
    ///
    /// - When `live` is true (`!vt_only`), shares a single upstream `rex.data.terminal.v1` stream
    ///   across all live watchers of `key` and replays the buffered `GHOSTSNP` snapshot + live
    ///   bytes immediately to late joiners.
    /// - When `force_refresh` is true and an upstream stream is already running, requests a fresh
    ///   upstream snapshot for all watchers.
    pub(crate) fn subscribe(
        self: &Arc<Self>,
        key: BlockKey,
        live: bool,
        viewport: Option<(u16, u16)>,
        force_refresh: bool,
    ) -> RexStreamSubscription {
        let viewport = viewport.filter(|&(c, r)| c > 0 && r > 0);
        let watcher_id = self.next_watcher_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = if live {
            let (tx, rx) = mpsc::channel(WATCHER_CHANNEL_CAP);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        let (actual_key, resize_target) = {
            let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
            let actual_key = find_existing_block_key(&blocks, &key).unwrap_or_else(|| key.clone());
            let entry = blocks.entry(actual_key.clone()).or_default();

            if let Some(ref watcher_tx) = tx {
                self.attach_live_watcher(&actual_key, entry, watcher_tx, force_refresh);
            }

            entry.watchers.insert(watcher_id, WatcherEntry { viewport, live_tx: tx });
            let pending_resize = viewport.and_then(|vp| maybe_apply_orphaned_resize(entry, watcher_id, vp));
            let resize_key = entry.resolved_key.clone().unwrap_or_else(|| actual_key.clone());
            (actual_key, pending_resize.map(|vp| (resize_key, vp)))
        };

        if let Some((resize_key, (cols, rows))) = resize_target {
            let _ = self.backend.resize(&resize_key, cols, rows);
        }

        RexStreamSubscription { guard: RexStreamGuard { key: actual_key, watcher_id, hub: self.clone() }, rx }
    }

    /// Re-attaches a fresh live receiver for an existing watcher whose previous channel was closed
    /// after transient backpressure (`WATCHER_CHANNEL_CAP` overflow), preserving its `watcher_id`
    /// and viewport ownership while delivering a fresh or replayed `GHOSTSNP` snapshot.
    pub(crate) fn resubscribe(self: &Arc<Self>, key: &BlockKey, watcher_id: u64) -> Option<mpsc::Receiver<HubEvent>> {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let entry = blocks.get_mut(key)?;
        if !entry.watchers.contains_key(&watcher_id) {
            return None;
        }
        let (tx, rx) = mpsc::channel(WATCHER_CHANNEL_CAP);
        self.attach_live_watcher(key, entry, &tx, false);
        entry.watchers.get_mut(&watcher_id)?.live_tx = Some(tx);
        Some(rx)
    }

    fn attach_live_watcher(
        self: &Arc<Self>,
        key: &BlockKey,
        entry: &mut BlockEntry,
        watcher_tx: &mpsc::Sender<HubEvent>,
        force_refresh: bool,
    ) {
        if let Some(ref upstream) = entry.upstream {
            if force_refresh || upstream.replay_overflowed {
                upstream.refresh_notify.notify_one();
            } else if let Some(nonce) = upstream.nonce
                && !upstream.replay.is_empty()
            {
                let _ = enqueue_output(watcher_tx, &upstream.resolved_key, &upstream.replay, true, Some(nonce));
                let _ = watcher_tx.try_send(HubEvent::Healthy(upstream.healthy));
            } else if let Some(ref vt) = upstream.last_vt_fallback {
                let _ = enqueue_output(watcher_tx, &upstream.resolved_key, vt, true, None);
            } else if let Some(ref err) = upstream.last_error {
                let _ = watcher_tx.try_send(HubEvent::Error {
                    host_id: upstream.resolved_key.0.clone(),
                    session_id: upstream.resolved_key.1.clone(),
                    block_id: upstream.resolved_key.2.clone(),
                    error: err.clone(),
                });
            }
        } else {
            let generation = self.next_generation.fetch_add(1, Ordering::Relaxed);
            let refresh_notify = Arc::new(Notify::new());
            let open_key = entry.resolved_key.clone().unwrap_or_else(|| key.clone());
            let task = self.spawn_upstream(key.clone(), open_key.clone(), generation, refresh_notify.clone());
            entry.upstream = Some(UpstreamState {
                generation,
                task,
                refresh_notify,
                healthy: false,
                resolved_key: open_key,
                nonce: None,
                replay: Vec::new(),
                replay_overflowed: false,
                last_vt_fallback: None,
                last_error: None,
                apc_scanner: ApcResizeScanner::default(),
            });
        }
    }

    pub(crate) fn guard_matches(&self, sub_key: &BlockKey, target_key: &BlockKey) -> bool {
        if sub_key == target_key {
            return true;
        }
        if sub_key.0 == target_key.0 && sub_key.1 == target_key.1 && sub_key.2.is_empty() {
            return true;
        }
        let blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        blocks.get(sub_key).and_then(|e| e.resolved_key.as_ref()).is_some_and(|rk| rk == target_key)
    }

    /// Updates a watcher's measured viewport dimensions without disturbing its stream.
    pub(crate) fn update_viewport(&self, key: &BlockKey, watcher_id: u64, viewport: (u16, u16)) {
        if viewport.0 == 0 || viewport.1 == 0 {
            return;
        }
        let resize_target = {
            let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = blocks.get_mut(key) else {
                return;
            };
            if let Some(watcher) = entry.watchers.get_mut(&watcher_id) {
                watcher.viewport = Some(viewport);
            } else {
                return;
            }
            let resize_key = entry.resolved_key.clone().unwrap_or_else(|| key.clone());
            maybe_apply_orphaned_resize(entry, watcher_id, viewport).map(|vp| (resize_key, vp))
        };
        if let Some((resize_key, (cols, rows))) = resize_target {
            let _ = self.backend.resize(&resize_key, cols, rows);
        }
    }

    /// Returns `true` when this hub already owns `key` at the exact `size` `(cols, rows)` so
    /// switching back to an unchanged tab does not send a redundant `com.superlogical.terminal.resize`
    /// RPC (avoiding spurious `SIGWINCH` image redraws).
    pub(crate) fn is_already_sized(&self, key: &BlockKey, watcher_id: Option<u64>, size: (u16, u16)) -> bool {
        if size.0 == 0 || size.1 == 0 {
            return true;
        }
        let blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let entry = watcher_id
            .and_then(|id| blocks.values().find(|e| e.watchers.contains_key(&id)))
            .or_else(|| find_existing_block_key(&blocks, key).and_then(|k| blocks.get(&k)));
        entry.is_some_and(|e| e.current_size == Some(size) && (e.last_resized_by.is_some() || e.upstream.is_some()))
    }

    /// Records a resize issued via `Call::RexResize` so the hub knows which watcher currently owns
    /// the block's PTY dimensions.
    pub(crate) fn record_resize(&self, key: &BlockKey, watcher_id: Option<u64>, size: (u16, u16)) {
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = watcher_id
            && let Some(entry) = blocks.values_mut().find(|e| e.watchers.contains_key(&id))
        {
            entry.current_size = Some(size);
            entry.last_resized_by = Some(id);
            entry.orphaned_resize = None;
            if entry.resolved_key.is_none() && !key.2.is_empty() {
                entry.resolved_key = Some(key.clone());
            }
            if let Some(watcher) = entry.watchers.get_mut(&id) {
                watcher.viewport = Some(size);
            }
            return;
        }

        let actual_key = find_existing_block_key(&blocks, key).unwrap_or_else(|| key.clone());
        let entry = blocks.entry(actual_key).or_default();
        entry.current_size = Some(size);
        entry.last_resized_by = watcher_id;
        entry.orphaned_resize = None;
        if let Some(id) = watcher_id
            && let Some(watcher) = entry.watchers.get_mut(&id)
        {
            watcher.viewport = Some(size);
        }
    }

    fn unsubscribe(&self, key: &BlockKey, watcher_id: u64) {
        let resize_target = {
            let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = blocks.get_mut(key) else {
                return;
            };
            let Some(removed) = entry.watchers.remove(&watcher_id) else {
                return;
            };

            let has_live = entry.watchers.values().any(|w| w.live_tx.is_some());
            if !has_live && let Some(upstream) = entry.upstream.take() {
                upstream.task.abort();
            }

            let resize_key = entry.resolved_key.clone().unwrap_or_else(|| key.clone());
            let was_last_resizer = entry.last_resized_by == Some(watcher_id);
            let owned_current_size =
                was_last_resizer || (removed.viewport.is_some() && removed.viewport == entry.current_size);

            let mut resize_to = None;
            if !entry.watchers.is_empty() {
                if owned_current_size {
                    let best = entry
                        .watchers
                        .iter()
                        .filter_map(|(&id, w)| w.viewport.map(|vp| (id, vp)))
                        .max_by_key(|&(_, (cols, rows))| (cols, rows));
                    if let Some((target_id, target_vp)) = best {
                        if entry.current_size != Some(target_vp) {
                            entry.current_size = Some(target_vp);
                            entry.last_resized_by = Some(target_id);
                            entry.orphaned_resize = None;
                            resize_to = Some((resize_key, target_vp));
                        } else if was_last_resizer {
                            entry.last_resized_by = Some(target_id);
                        }
                    } else if was_last_resizer {
                        entry.last_resized_by = None;
                    }
                }
            } else {
                if owned_current_size {
                    entry.orphaned_resize = entry.current_size.or(removed.viewport);
                    entry.last_resized_by = None;
                }
                if entry.orphaned_resize.is_none() {
                    blocks.remove(key);
                } else {
                    prune_orphaned_entries(&mut blocks, key);
                }
            }
            resize_to
        };

        if let Some((resize_key, (cols, rows))) = resize_target {
            let _ = self.backend.resize(&resize_key, cols, rows);
        }
    }

    /// Wakes any upstream stream loops belonging to `host_id` (or `host_label`) and clears their
    /// cached error so an intentional disconnect parks cleanly without emitting errors and a
    /// subsequent reconnect resumes immediately.
    pub(crate) fn wake_host(&self, host_id: &str, host_label: Option<&str>) {
        let matches = |candidate: &str| {
            candidate.eq_ignore_ascii_case(host_id)
                || host_label.is_some_and(|lbl| !lbl.is_empty() && candidate.eq_ignore_ascii_case(lbl))
        };
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        for (key, entry) in blocks.iter_mut() {
            let hit = matches(&key.0) || entry.resolved_key.as_ref().is_some_and(|rk| matches(&rk.0));
            if hit && let Some(upstream) = entry.upstream.as_mut() {
                upstream.last_error = None;
                upstream.refresh_notify.notify_one();
            }
        }
    }

    fn spawn_upstream(
        self: &Arc<Self>,
        entry_key: BlockKey,
        open_key: BlockKey,
        generation: u64,
        refresh_notify: Arc<Notify>,
    ) -> tokio::task::JoinHandle<()> {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut backoff = INITIAL_BACKOFF;
            let mut resume_state: Option<(BlockKey, RexDataTarget, [u8; 16], u64)> = None;

            loop {
                if hub.backend.is_host_paused(&open_key.0) {
                    if !hub.on_stream_paused(&entry_key, generation) {
                        return;
                    }
                    resume_state = None;
                    backoff = INITIAL_BACKOFF;
                    refresh_notify.notified().await;
                    continue;
                }

                let opened = if let Some((r_key, target, token, offset)) = resume_state.take() {
                    match hub.backend.resume_stream(r_key, target, token, offset).await {
                        Ok(stream) => Ok((stream, false)),
                        Err(_) => hub.backend.open_stream(open_key.clone()).await.map(|stream| (stream, true)),
                    }
                } else {
                    hub.backend.open_stream(open_key.clone()).await.map(|stream| (stream, true))
                };

                let mut immediate_refresh = false;

                match opened {
                    Ok((mut live, mut first_frame)) => {
                        backoff = INITIAL_BACKOFF;
                        let resolved_key = (live.host_id.clone(), live.session_id.clone(), live.block_id.clone());
                        let nonce = live.nonce;
                        let target = live.target.clone();

                        if !hub.on_stream_opened(&entry_key, generation, resolved_key.clone(), nonce, first_frame) {
                            return;
                        }

                        loop {
                            tokio::select! {
                                biased;
                                _ = refresh_notify.notified() => {
                                    resume_state = None;
                                    immediate_refresh = true;
                                    break;
                                }
                                next = live.stream.next_chunk() => {
                                    match next {
                                        Ok(Some(chunk)) => {
                                            if !hub.on_stream_chunk(&entry_key, generation, &resolved_key, nonce, &chunk, first_frame) {
                                                return;
                                            }
                                            if !chunk.is_empty() {
                                                first_frame = false;
                                            }
                                        }
                                        Ok(None) => break,
                                        Err(_) => {
                                            if live.stream.bytes_received() > 0 {
                                                resume_state = Some((
                                                    resolved_key,
                                                    target,
                                                    live.stream.reconnect_token(),
                                                    live.stream.bytes_received(),
                                                ));
                                            }
                                            break;
                                        }
                                    }
                                }
                            }
                        }

                        if !hub.on_stream_closed(&entry_key, generation) {
                            return;
                        }
                    }
                    Err(stream_err) => {
                        if hub.backend.is_host_paused(&open_key.0) {
                            if !hub.on_stream_paused(&entry_key, generation) {
                                return;
                            }
                            resume_state = None;
                            backoff = INITIAL_BACKOFF;
                            refresh_notify.notified().await;
                            continue;
                        }
                        if !hub.on_stream_closed(&entry_key, generation) {
                            return;
                        }
                        match hub.backend.read_vt_fallback(open_key.clone()).await {
                            Ok((resolved_key, vt)) => {
                                if !hub.on_vt_fallback(&entry_key, generation, resolved_key, vt) {
                                    return;
                                }
                            }
                            Err(_) => {
                                if hub.backend.is_host_paused(&open_key.0) {
                                    if !hub.on_stream_paused(&entry_key, generation) {
                                        return;
                                    }
                                    resume_state = None;
                                    backoff = INITIAL_BACKOFF;
                                    refresh_notify.notified().await;
                                    continue;
                                }
                                let msg = format!("{stream_err:#}");
                                if !hub.on_stream_error(&entry_key, generation, msg) {
                                    return;
                                }
                            }
                        }
                    }
                }

                if immediate_refresh {
                    continue;
                }

                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = refresh_notify.notified() => {
                        resume_state = None;
                        backoff = INITIAL_BACKOFF;
                        continue;
                    }
                }
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        })
    }

    fn on_stream_opened(
        &self,
        key: &BlockKey,
        generation: u64,
        resolved_key: BlockKey,
        nonce: u64,
        is_fresh: bool,
    ) -> bool {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = blocks.get_mut(key) else {
            return false;
        };
        entry.resolved_key = Some(resolved_key.clone());
        let Some(upstream) = entry.upstream.as_mut().filter(|u| u.generation == generation) else {
            return false;
        };
        upstream.healthy = true;
        upstream.resolved_key = resolved_key;
        upstream.nonce = Some(nonce);
        upstream.last_vt_fallback = None;
        upstream.last_error = None;
        if is_fresh {
            upstream.replay.clear();
            upstream.replay_overflowed = false;
            upstream.apc_scanner = ApcResizeScanner::new(nonce);
        }
        broadcast_event(entry, HubEvent::Healthy(true));
        keep_upstream_if_live_watchers(entry)
    }

    fn on_stream_chunk(
        &self,
        key: &BlockKey,
        generation: u64,
        resolved_key: &BlockKey,
        nonce: u64,
        chunk: &[u8],
        first_frame: bool,
    ) -> bool {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = blocks.get_mut(key) else {
            return false;
        };
        let Some(upstream) = entry.upstream.as_mut().filter(|u| u.generation == generation) else {
            return false;
        };

        let inband_resize = upstream.apc_scanner.scan(chunk);
        if !upstream.replay_overflowed {
            if upstream.replay.len().saturating_add(chunk.len()) <= self.max_replay_bytes {
                upstream.replay.extend_from_slice(chunk);
            } else {
                upstream.replay_overflowed = true;
                upstream.replay.clear();
            }
        }

        if let Some(size) = inband_resize {
            entry.current_size = Some(size);
            if entry.orphaned_resize.is_some_and(|o| o != size) {
                entry.orphaned_resize = None;
            }
        }

        broadcast_output(entry, resolved_key, chunk, first_frame, Some(nonce));
        keep_upstream_if_live_watchers(entry)
    }

    fn on_stream_closed(&self, key: &BlockKey, generation: u64) -> bool {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = blocks.get_mut(key) else {
            return false;
        };
        let Some(upstream) = entry.upstream.as_mut().filter(|u| u.generation == generation) else {
            return false;
        };
        if upstream.healthy {
            upstream.healthy = false;
            broadcast_event(entry, HubEvent::Healthy(false));
        }
        keep_upstream_if_live_watchers(entry)
    }

    fn on_stream_paused(&self, key: &BlockKey, generation: u64) -> bool {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = blocks.get_mut(key) else {
            return false;
        };
        let Some(upstream) = entry.upstream.as_mut().filter(|u| u.generation == generation) else {
            return false;
        };
        upstream.last_error = None;
        if upstream.healthy {
            upstream.healthy = false;
            broadcast_event(entry, HubEvent::Healthy(false));
        }
        keep_upstream_if_live_watchers(entry)
    }

    fn on_vt_fallback(&self, key: &BlockKey, generation: u64, resolved_key: BlockKey, vt: Vec<u8>) -> bool {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = blocks.get_mut(key) else {
            return false;
        };
        entry.resolved_key = Some(resolved_key.clone());
        let Some(upstream) = entry.upstream.as_mut().filter(|u| u.generation == generation) else {
            return false;
        };
        upstream.resolved_key = resolved_key.clone();
        upstream.last_error = None;
        if upstream.last_vt_fallback.as_ref() != Some(&vt) {
            upstream.last_vt_fallback = Some(vt.clone());
            broadcast_output(entry, &resolved_key, &vt, true, None);
        }
        keep_upstream_if_live_watchers(entry)
    }

    fn on_stream_error(&self, key: &BlockKey, generation: u64, error: String) -> bool {
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = blocks.get_mut(key) else {
            return false;
        };
        let Some(upstream) = entry.upstream.as_mut().filter(|u| u.generation == generation) else {
            return false;
        };
        if upstream.last_error.as_deref() != Some(error.as_str()) {
            upstream.last_error = Some(error.clone());
            let resolved = upstream.resolved_key.clone();
            broadcast_event(
                entry,
                HubEvent::Error { host_id: resolved.0, session_id: resolved.1, block_id: resolved.2, error },
            );
        }
        keep_upstream_if_live_watchers(entry)
    }
}

fn find_existing_block_key(blocks: &HashMap<BlockKey, BlockEntry>, key: &BlockKey) -> Option<BlockKey> {
    if blocks.contains_key(key) {
        return Some(key.clone());
    }
    blocks.iter().find_map(|(k, entry)| (entry.resolved_key.as_ref() == Some(key)).then(|| k.clone()))
}

fn keep_upstream_if_live_watchers(entry: &mut BlockEntry) -> bool {
    if entry.watchers.values().any(|w| w.live_tx.is_some()) {
        true
    } else {
        entry.upstream = None;
        false
    }
}

fn maybe_apply_orphaned_resize(entry: &mut BlockEntry, watcher_id: u64, vp: (u16, u16)) -> Option<(u16, u16)> {
    let orphaned = entry.orphaned_resize?;
    if entry.current_size.is_some_and(|cur| cur != orphaned) {
        entry.orphaned_resize = None;
        return None;
    }
    entry.orphaned_resize = None;
    if vp != orphaned {
        entry.current_size = Some(vp);
        entry.last_resized_by = Some(watcher_id);
        Some(vp)
    } else {
        None
    }
}

fn prune_orphaned_entries(blocks: &mut HashMap<BlockKey, BlockEntry>, keep: &BlockKey) {
    let orphaned_count = blocks.values().filter(|e| e.watchers.is_empty() && e.orphaned_resize.is_some()).count();
    if orphaned_count <= MAX_ORPHANED_ENTRIES {
        return;
    }
    let to_drop: Vec<BlockKey> = blocks
        .iter()
        .filter(|(k, e)| *k != keep && e.watchers.is_empty() && e.orphaned_resize.is_some())
        .take(orphaned_count - MAX_ORPHANED_ENTRIES)
        .map(|(k, _)| k.clone())
        .collect();
    for k in to_drop {
        blocks.remove(&k);
    }
}

fn enqueue_output(
    tx: &mpsc::Sender<HubEvent>,
    resolved_key: &BlockKey,
    bytes: &[u8],
    mut first_frame: bool,
    nonce: Option<u64>,
) -> bool {
    if bytes.is_empty() {
        return tx
            .try_send(HubEvent::Output {
                host_id: resolved_key.0.clone(),
                session_id: resolved_key.1.clone(),
                block_id: resolved_key.2.clone(),
                data: Vec::new(),
                fresh: first_frame,
                nonce,
            })
            .is_ok();
    }
    for part in bytes.chunks(CHUNK_CAP) {
        let fresh = first_frame;
        first_frame = false;
        if tx
            .try_send(HubEvent::Output {
                host_id: resolved_key.0.clone(),
                session_id: resolved_key.1.clone(),
                block_id: resolved_key.2.clone(),
                data: part.to_vec(),
                fresh,
                nonce,
            })
            .is_err()
        {
            return false;
        }
    }
    true
}

fn broadcast_output(
    entry: &mut BlockEntry,
    resolved_key: &BlockKey,
    bytes: &[u8],
    first_frame: bool,
    nonce: Option<u64>,
) {
    for watcher in entry.watchers.values_mut() {
        if let Some(ref tx) = watcher.live_tx
            && !enqueue_output(tx, resolved_key, bytes, first_frame, nonce)
        {
            // Drop stalled or closed live receiver so slow devices never block active watchers.
            watcher.live_tx = None;
        }
    }
}

fn broadcast_event(entry: &mut BlockEntry, event: HubEvent) {
    for watcher in entry.watchers.values_mut() {
        if let Some(ref tx) = watcher.live_tx
            && tx.try_send(event.clone()).is_err()
        {
            watcher.live_tx = None;
        }
    }
}

#[derive(Default)]
struct ApcResizeScanner {
    prefix: Vec<u8>,
    state: ApcScanState,
    buf: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum ApcScanState {
    #[default]
    Ground,
    SawEsc,
    InApc,
    InApcEsc,
}

impl ApcResizeScanner {
    fn new(nonce: u64) -> Self {
        Self { prefix: format!("rex1;{nonce};").into_bytes(), state: ApcScanState::Ground, buf: Vec::new() }
    }

    fn scan(&mut self, bytes: &[u8]) -> Option<(u16, u16)> {
        if self.prefix.is_empty() {
            return None;
        }
        let mut last_resize = None;
        for &b in bytes {
            match self.state {
                ApcScanState::Ground => {
                    if b == 0x1b {
                        self.state = ApcScanState::SawEsc;
                    }
                }
                ApcScanState::SawEsc => {
                    if b == b'_' {
                        self.buf.clear();
                        self.state = ApcScanState::InApc;
                    } else if b != 0x1b {
                        self.state = ApcScanState::Ground;
                    }
                }
                ApcScanState::InApc => {
                    if b == 0x1b {
                        self.state = ApcScanState::InApcEsc;
                    } else if self.buf.len() < MAX_APC_BYTES {
                        self.buf.push(b);
                        let check_len = self.buf.len().min(self.prefix.len());
                        if self.buf[..check_len] != self.prefix[..check_len] {
                            self.buf.clear();
                            self.state = ApcScanState::Ground;
                        }
                    } else {
                        self.buf.clear();
                        self.state = ApcScanState::Ground;
                    }
                }
                ApcScanState::InApcEsc => {
                    if b == b'\\' {
                        if let Some(json_bytes) = self.buf.strip_prefix(self.prefix.as_slice())
                            && let Some(size) = parse_rex_resize_apc(json_bytes)
                        {
                            last_resize = Some(size);
                        }
                        self.buf.clear();
                        self.state = ApcScanState::Ground;
                    } else {
                        self.buf.push(0x1b);
                        self.buf.push(b);
                        let check_len = self.buf.len().min(self.prefix.len());
                        if self.buf[..check_len] != self.prefix[..check_len] || self.buf.len() >= MAX_APC_BYTES {
                            self.buf.clear();
                            self.state = ApcScanState::Ground;
                        } else {
                            self.state = ApcScanState::InApc;
                        }
                    }
                }
            }
        }
        last_resize
    }
}

fn parse_rex_resize_apc(json_bytes: &[u8]) -> Option<(u16, u16)> {
    let val: Value = serde_json::from_slice(json_bytes).ok()?;
    if val["type"].as_str() != Some("resize") {
        return None;
    }
    let scope = val.get("payload").filter(|v| v.is_object()).unwrap_or(&val);
    let cols = scope["cols"]
        .as_u64()
        .or_else(|| scope["columns"].as_u64())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| n > 0)?;
    let rows = scope["rows"].as_u64().and_then(|n| u16::try_from(n).ok()).filter(|&n| n > 0)?;
    Some((cols, rows))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct MockChunkStream {
        rx: mpsc::UnboundedReceiver<Option<Vec<u8>>>,
        bytes: u64,
    }

    impl RexChunkStream for MockChunkStream {
        fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>>> {
            Box::pin(async move {
                match self.rx.recv().await {
                    Some(Some(chunk)) => {
                        self.bytes += chunk.len() as u64;
                        Ok(Some(chunk))
                    }
                    _ => Ok(None),
                }
            })
        }

        fn bytes_received(&self) -> u64 {
            self.bytes
        }

        fn reconnect_token(&self) -> [u8; 16] {
            [7u8; 16]
        }
    }

    struct MockBackend {
        open_count: AtomicUsize,
        senders: Mutex<Vec<mpsc::UnboundedSender<Option<Vec<u8>>>>>,
        resizes: Mutex<Vec<(BlockKey, u16, u16)>>,
    }

    impl Default for MockBackend {
        fn default() -> Self {
            Self { open_count: AtomicUsize::new(0), senders: Mutex::new(Vec::new()), resizes: Mutex::new(Vec::new()) }
        }
    }

    impl MockBackend {
        fn push_chunk(&self, stream_idx: usize, bytes: Vec<u8>) {
            let senders = self.senders.lock().unwrap();
            let _ = senders[stream_idx].send(Some(bytes));
        }

        fn resizes(&self) -> Vec<(BlockKey, u16, u16)> {
            self.resizes.lock().unwrap().clone()
        }
    }

    impl RexStreamBackend for MockBackend {
        fn open_stream(&self, key: BlockKey) -> BoxFuture<'static, Result<OpenedStream>> {
            let idx = self.open_count.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::unbounded_channel();
            // Send an initial snapshot immediately on every fresh stream open.
            let _ = tx.send(Some(format!("GHOSTSNP-snap-{idx}").into_bytes()));
            self.senders.lock().unwrap().push(tx);
            Box::pin(async move {
                Ok(OpenedStream {
                    host_id: key.0,
                    session_id: key.1,
                    block_id: key.2,
                    target: RexDataTarget::Tailscale { dial_host: "rex.ts.net".into(), port: 443 },
                    nonce: 100 + idx as u64,
                    stream: Box::new(MockChunkStream { rx, bytes: 0 }),
                })
            })
        }

        fn resume_stream(
            &self,
            _key: BlockKey,
            _target: RexDataTarget,
            _reconnect_token: [u8; 16],
            _bytes_received: u64,
        ) -> BoxFuture<'static, Result<OpenedStream>> {
            Box::pin(async move { anyhow::bail!("mock resume unsupported") })
        }

        fn read_vt_fallback(&self, key: BlockKey) -> BoxFuture<'static, Result<(BlockKey, Vec<u8>)>> {
            Box::pin(async move { Ok((key, b"fallback".to_vec())) })
        }

        fn resize(&self, key: &BlockKey, cols: u16, rows: u16) -> Result<()> {
            self.resizes.lock().unwrap().push((key.clone(), cols, rows));
            Ok(())
        }
    }

    async fn next_output(sub: &mut RexStreamSubscription) -> (Vec<u8>, bool, Option<u64>) {
        loop {
            match tokio::time::timeout(Duration::from_secs(2), sub.recv()).await.expect("timed out").expect("closed") {
                HubEvent::Output { data, fresh, nonce, .. } => return (data, fresh, nonce),
                HubEvent::Healthy(_) => continue,
                HubEvent::Error { error, .. } => panic!("unexpected hub error: {error}"),
            }
        }
    }

    #[tokio::test]
    async fn two_watchers_share_one_upstream_stream_and_late_joiner_gets_replay() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::new(backend.clone());
        let key = ("rex".into(), "session:1".into(), "block:1".into());

        let mut watcher_a = hub.subscribe(key.clone(), true, Some((130, 44)), false);
        assert_eq!(next_output(&mut watcher_a).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        backend.push_chunk(0, b"live-1".to_vec());
        assert_eq!(next_output(&mut watcher_a).await, (b"live-1".to_vec(), false, Some(100)));

        // Second device opens the same block: must NOT open a second upstream stream!
        let mut watcher_b = hub.subscribe(key.clone(), true, Some((48, 44)), false);
        assert_eq!(backend.open_count.load(Ordering::SeqCst), 1);
        assert_eq!(next_output(&mut watcher_b).await, (b"GHOSTSNP-snap-0live-1".to_vec(), true, Some(100)));

        // Subsequent live bytes fan out to both devices in order.
        backend.push_chunk(0, b"live-2".to_vec());
        assert_eq!(next_output(&mut watcher_a).await, (b"live-2".to_vec(), false, Some(100)));
        assert_eq!(next_output(&mut watcher_b).await, (b"live-2".to_vec(), false, Some(100)));
        assert_eq!(backend.open_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn overflowed_replay_buffer_refreshes_upstream_for_late_joiner() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::with_replay_cap(backend.clone(), 24);
        let key = ("rex".into(), "session:1".into(), "block:1".into());

        let mut watcher_a = hub.subscribe(key.clone(), true, Some((130, 44)), false);
        assert_eq!(next_output(&mut watcher_a).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        // Exceed the 24-byte replay cap.
        backend.push_chunk(0, b"0123456789abcdef".to_vec());
        assert_eq!(next_output(&mut watcher_a).await, (b"0123456789abcdef".to_vec(), false, Some(100)));

        // Late joiner triggers a fresh upstream open so it gets a valid GHOSTSNP snapshot.
        let mut watcher_b = hub.subscribe(key.clone(), true, Some((80, 24)), false);
        assert_eq!(next_output(&mut watcher_b).await, (b"GHOSTSNP-snap-1".to_vec(), true, Some(101)));
        assert_eq!(next_output(&mut watcher_a).await, (b"GHOSTSNP-snap-1".to_vec(), true, Some(101)));
        assert_eq!(backend.open_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn quitting_mobile_watcher_auto_fits_remaining_desktop_watcher() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::new(backend.clone());
        let key = ("rex".into(), "session:1".into(), "block:1".into());

        let _desktop = hub.subscribe(key.clone(), true, Some((130, 44)), false);
        let mobile = hub.subscribe(key.clone(), true, Some((48, 44)), false);
        let mobile_id = mobile.watcher_id();

        // Mobile claims and resizes the PTY to 48x44.
        hub.record_resize(&key, Some(mobile_id), (48, 44));
        assert!(backend.resizes().is_empty());

        // Mobile quits: hub automatically resizes the block back to Desktop's 130x44 viewport.
        drop(mobile);
        assert_eq!(backend.resizes(), vec![(key, 130, 44)]);
    }

    #[tokio::test]
    async fn orphaned_mobile_resize_auto_fits_next_desktop_watcher() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::new(backend.clone());
        let key = ("rex".into(), "session:1".into(), "block:1".into());

        // Mobile opens alone, resizes to 48x44, and quits.
        let mobile = hub.subscribe(key.clone(), true, Some((48, 44)), false);
        hub.record_resize(&key, Some(mobile.watcher_id()), (48, 44));
        drop(mobile);
        assert!(backend.resizes().is_empty());

        // Desktop opens later with viewport initially unknown, then reports 130x44 after layout.
        let desktop = hub.subscribe(key.clone(), true, None, false);
        assert!(backend.resizes().is_empty());
        desktop.update_viewport(130, 44);
        assert_eq!(backend.resizes(), vec![(key, 130, 44)]);
    }

    #[tokio::test]
    async fn passive_mobile_watcher_leaving_does_not_clobber_external_rex_size() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::new(backend.clone());
        let key = ("rex".into(), "session:1".into(), "block:1".into());

        let mut desktop = hub.subscribe(key.clone(), true, Some((130, 44)), false);
        assert_eq!(next_output(&mut desktop).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        // External native Rex client resizes to 100x40 (reported in-band via APC).
        backend.push_chunk(0, b"\x1b_rex1;100;{\"type\":\"resize\",\"cols\":100,\"rows\":40}\x1b\\".to_vec());
        let _ = next_output(&mut desktop).await;

        // Mobile joins passively without resizing, then quits.
        let mobile = hub.subscribe(key.clone(), true, Some((48, 44)), false);
        drop(mobile);

        assert!(backend.resizes().is_empty(), "passive mobile departure must not resize external Rex client");
    }

    #[tokio::test]
    async fn stalled_watcher_stops_orphaned_upstream_and_resubscribe_recovers_fresh_snapshot() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::new(backend.clone());
        let key = ("rex".into(), "session:1".into(), "block:1".into());

        let mut watcher = hub.subscribe(key.clone(), true, Some((120, 40)), false);
        let wid = watcher.watcher_id();
        assert_eq!(next_output(&mut watcher).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        // Overflow WATCHER_CHANNEL_CAP without reading from `watcher` so `live_tx` is dropped and,
        // because no live watchers remain, the orphaned upstream stream is torn down automatically.
        for i in 0..(WATCHER_CHANNEL_CAP + 8) {
            backend.push_chunk(0, format!("burst-{i}").into_bytes());
        }
        let is_stopped =
            || hub.blocks.lock().unwrap().get(&key).expect("entry retained while guard lives").upstream.is_none();
        let stopped = tokio::time::timeout(Duration::from_secs(10), async {
            while !is_stopped() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        stopped.await.expect("orphaned upstream must be stopped when all watchers lag out");

        // Drain the buffered frames until `recv()` yields `None`, then `resubscribe` on the same
        // `watcher_id` and verify a fresh `GHOSTSNP` snapshot is opened and delivered.
        while watcher.recv().await.is_some() {}
        let mut recovered_rx = hub.resubscribe(&key, wid).expect("watcher still active");
        let recovered = loop {
            match tokio::time::timeout(Duration::from_secs(2), recovered_rx.recv())
                .await
                .expect("timed out")
                .expect("closed")
            {
                HubEvent::Output { data, fresh, nonce, .. } => break (data, fresh, nonce),
                HubEvent::Healthy(_) => continue,
                HubEvent::Error { error, .. } => panic!("unexpected error: {error}"),
            }
        };
        assert_eq!(recovered, (b"GHOSTSNP-snap-1".to_vec(), true, Some(101)));
        assert_eq!(backend.open_count.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn watch_by_session_label_matches_resolved_block_resize_and_deduplicates_second_watcher() {
        struct ResolvingBackend {
            inner: MockBackend,
            resolved: BlockKey,
        }

        impl RexStreamBackend for ResolvingBackend {
            fn open_stream(&self, _key: BlockKey) -> BoxFuture<'static, Result<OpenedStream>> {
                let resolved = self.resolved.clone();
                let fut = self.inner.open_stream(resolved);
                Box::pin(fut)
            }

            fn resume_stream(
                &self,
                key: BlockKey,
                target: RexDataTarget,
                reconnect_token: [u8; 16],
                bytes_received: u64,
            ) -> BoxFuture<'static, Result<OpenedStream>> {
                self.inner.resume_stream(key, target, reconnect_token, bytes_received)
            }

            fn read_vt_fallback(&self, _key: BlockKey) -> BoxFuture<'static, Result<(BlockKey, Vec<u8>)>> {
                let resolved = self.resolved.clone();
                Box::pin(async move { Ok((resolved, b"fallback".to_vec())) })
            }

            fn resize(&self, key: &BlockKey, cols: u16, rows: u16) -> Result<()> {
                self.inner.resize(key, cols, rows)
            }
        }

        let resolved_key: BlockKey = ("rex".into(), "session:1".into(), "block:1".into());
        let backend = Arc::new(ResolvingBackend { inner: MockBackend::default(), resolved: resolved_key.clone() });
        let hub = RexStreamHub::new(backend.clone());

        // Desktop watches using a session label + `block: None` (`""`), which resolves to `session:1`/`block:1`.
        let label_key: BlockKey = ("rex".into(), "my-label".into(), String::new());
        let mut desktop = hub.subscribe(label_key, true, Some((130, 44)), false);
        assert_eq!(next_output(&mut desktop).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        // Mobile opens using the canonical resolved IDs: must share the SAME upstream stream (`open_count == 1`),
        // match `watcher_id_for(&resolved_key)`, and auto-fit Desktop on disconnect using `resolved_key`.
        let mut mobile = hub.subscribe(resolved_key.clone(), true, Some((48, 44)), false);
        assert_eq!(backend.inner.open_count.load(Ordering::SeqCst), 1);
        assert_eq!(next_output(&mut mobile).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        let (mobile_guard, _mobile_rx) = mobile.into_parts();
        let mobile_wid = mobile_guard.watcher_id_for(&resolved_key);
        assert!(mobile_wid.is_some(), "guard must match resolved_key even when entry started via session label");
        hub.record_resize(&resolved_key, mobile_wid, (48, 44));
        drop(mobile_guard);

        assert_eq!(backend.inner.resizes(), vec![(resolved_key, 130, 44)]);
    }

    #[tokio::test]
    async fn is_already_sized_matches_live_stream_size_and_clears_after_foreign_resize() {
        let backend = Arc::new(MockBackend::default());
        let hub = RexStreamHub::new(backend.clone());
        let key: BlockKey = ("rex".into(), "session:1".into(), "block:size".into());

        assert!(!hub.is_already_sized(&key, None, (120, 40)));
        assert!(hub.is_already_sized(&key, None, (0, 40)), "zero dimensions are always treated as no-op");

        let mut watcher = hub.subscribe(key.clone(), true, Some((120, 40)), false);
        assert_eq!(next_output(&mut watcher).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));
        let wid = watcher.watcher_id();

        hub.record_resize(&key, Some(wid), (120, 40));
        assert!(hub.is_already_sized(&key, Some(wid), (120, 40)));
        assert!(!hub.is_already_sized(&key, Some(wid), (100, 30)));

        // An in-band resize APC from another client updates `current_size` to (90, 28).
        let apc = "\x1b_rex1;100;{\"type\":\"resize\",\"columns\":90,\"rows\":28}\x1b\\".to_owned();
        backend.push_chunk(0, apc.into_bytes());
        let _ = next_output(&mut watcher).await;

        assert!(!hub.is_already_sized(&key, Some(wid), (120, 40)));
        assert!(hub.is_already_sized(&key, Some(wid), (90, 28)));
    }

    #[tokio::test]
    async fn paused_host_parks_without_emitting_error_and_resumes_on_wake() {
        use std::sync::atomic::AtomicBool;

        struct PausableBackend {
            inner: MockBackend,
            paused: AtomicBool,
        }

        impl RexStreamBackend for PausableBackend {
            fn open_stream(&self, key: BlockKey) -> BoxFuture<'static, Result<OpenedStream>> {
                if self.paused.load(Ordering::SeqCst) {
                    return Box::pin(async { Err(anyhow::anyhow!("Rex host is not connected: not connected yet")) });
                }
                self.inner.open_stream(key)
            }

            fn resume_stream(
                &self,
                key: BlockKey,
                target: RexDataTarget,
                reconnect_token: [u8; 16],
                bytes_received: u64,
            ) -> BoxFuture<'static, Result<OpenedStream>> {
                if self.paused.load(Ordering::SeqCst) {
                    return Box::pin(async { Err(anyhow::anyhow!("Rex host is not connected: not connected yet")) });
                }
                self.inner.resume_stream(key, target, reconnect_token, bytes_received)
            }

            fn read_vt_fallback(&self, _key: BlockKey) -> BoxFuture<'static, Result<(BlockKey, Vec<u8>)>> {
                Box::pin(async { Err(anyhow::anyhow!("Rex host is not connected: not connected yet")) })
            }

            fn resize(&self, key: &BlockKey, cols: u16, rows: u16) -> Result<()> {
                self.inner.resize(key, cols, rows)
            }

            fn is_host_paused(&self, _host: &str) -> bool {
                self.paused.load(Ordering::SeqCst)
            }
        }

        let backend = Arc::new(PausableBackend { inner: MockBackend::default(), paused: AtomicBool::new(false) });
        let hub = RexStreamHub::new(backend.clone());
        let key: BlockKey = ("bwg".into(), "session:1".into(), "block:1".into());

        // Start a live stream while enabled.
        let mut watcher = hub.subscribe(key.clone(), true, Some((120, 40)), false);
        assert_eq!(next_output(&mut watcher).await, (b"GHOSTSNP-snap-0".to_vec(), true, Some(100)));

        // User clicks Disconnect: host becomes paused and `wake_host` interrupts the active stream.
        backend.paused.store(true, Ordering::SeqCst);
        hub.wake_host("bwg", Some("BWG"));

        // Drain any Healthy(false) transition and verify NO HubEvent::Error is emitted while paused.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
        loop {
            match tokio::time::timeout_at(deadline, watcher.recv()).await {
                Ok(Some(HubEvent::Healthy(_))) => continue,
                Ok(Some(HubEvent::Error { error, .. })) => {
                    panic!("paused host must not emit HubEvent::Error, got: {error}");
                }
                Ok(Some(HubEvent::Output { .. })) => continue,
                Ok(None) => panic!("watcher closed unexpectedly"),
                Err(_) => break,
            }
        }
        assert_eq!(backend.inner.open_count.load(Ordering::SeqCst), 1, "paused host must not retry open_stream");

        // User clicks Connect: unpause and wake host -> fresh snapshot streams immediately.
        backend.paused.store(false, Ordering::SeqCst);
        hub.wake_host("bwg", Some("BWG"));
        assert_eq!(next_output(&mut watcher).await, (b"GHOSTSNP-snap-1".to_vec(), true, Some(101)));
        assert_eq!(backend.inner.open_count.load(Ordering::SeqCst), 2);
    }
}
