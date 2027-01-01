//! The panes of Rex that one client watches: what they write, and how they stand.

use std::{collections::HashMap, sync::Arc};

use icebow_proto::{Bytes, Frame};
use tokio::{
    sync::{broadcast::error::RecvError, mpsc},
    task::JoinHandle,
};

use crate::host::{Host, RexBlockKey, RexHubEvent, RexStreamGuard};

struct ActiveRexWatch {
    guard: RexStreamGuard,
    vt_only: bool,
    task: JoinHandle<()>,
}

impl Drop for ActiveRexWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) struct RexWatches {
    output: mpsc::Sender<Frame>,
    watches: HashMap<RexBlockKey, ActiveRexWatch>,
}

impl RexWatches {
    /// Sends what the panes write to `output`.
    pub(super) fn new(output: mpsc::Sender<Frame>) -> Self {
        Self { output, watches: HashMap::new() }
    }

    pub(super) fn stop(&mut self) {
        self.watches.clear();
    }

    pub(super) fn watcher_id_for(&self, key: &RexBlockKey) -> Option<u64> {
        self.watches.values().find_map(|w| w.guard.watcher_id_for(key))
    }

    pub(super) fn update_viewport(&self, key: &RexBlockKey, viewport: Option<(u16, u16)>) -> bool {
        for active in self.watches.values() {
            let matched = match viewport {
                Some((cols, rows)) => active.guard.update_viewport_for(key, cols, rows),
                None => active.guard.matches(key),
            };
            if matched {
                return true;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn watch(
        &mut self,
        host: Arc<Host>,
        rex_host: String,
        session: String,
        primary_block: Option<String>,
        blocks: Vec<String>,
        lines: Option<usize>,
        vt_only: bool,
        viewport: Option<(u16, u16)>,
        force_refresh: bool,
    ) {
        let mut desired_blocks: Vec<Option<String>> = Vec::new();
        for blk in blocks {
            let trimmed = blk.trim();
            if !trimmed.is_empty() && !desired_blocks.iter().any(|b| b.as_deref() == Some(trimmed)) {
                desired_blocks.push(Some(trimmed.to_owned()));
            }
        }
        if let Some(ref primary) = primary_block {
            let trimmed = primary.trim();
            if !trimmed.is_empty() && !desired_blocks.iter().any(|b| b.as_deref() == Some(trimmed)) {
                desired_blocks.insert(0, Some(trimmed.to_owned()));
            }
        }
        if desired_blocks.is_empty() {
            desired_blocks.push(primary_block.clone());
        }

        let desired_entries: Vec<(RexBlockKey, Option<String>)> = desired_blocks
            .into_iter()
            .map(|blk| (host.rex_watch_key(&rex_host, &session, blk.as_deref()), blk))
            .collect();

        // Keep watches that are still desired unless `force_refresh` or `vt_only` changed.
        self.watches.retain(|existing_key, watch| {
            !force_refresh
                && watch.vt_only == vt_only
                && desired_entries.iter().any(|(wanted, _)| watch.guard.matches(wanted) || existing_key == wanted)
        });

        for (key, block) in desired_entries {
            if self.watches.values().any(|w| w.guard.matches(&key)) {
                continue;
            }
            let block_viewport = if block == primary_block { viewport } else { None };
            let active = self.follow(
                host.clone(),
                rex_host.clone(),
                session.clone(),
                block,
                key.clone(),
                lines,
                vt_only,
                block_viewport,
                force_refresh,
            );
            self.watches.insert(key, active);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn follow(
        &self,
        host: Arc<Host>,
        rex_host: String,
        session: String,
        block: Option<String>,
        key: RexBlockKey,
        lines: Option<usize>,
        vt_only: bool,
        viewport: Option<(u16, u16)>,
        force_refresh: bool,
    ) -> ActiveRexWatch {
        let subscription = host.rex_subscribe_stream(key, !vt_only, viewport, force_refresh);
        let (guard, mut hub_rx) = subscription.into_parts();
        let hub_key = guard.hub_key();
        let watcher_id = guard.watcher_id();
        let output = self.output.clone();
        let task = tokio::spawn(async move {
            let meta_host = host.clone();
            let meta_output = output.clone();
            let meta_rex_host = rex_host.clone();
            let meta_session = session.clone();
            let meta_block = block.clone();
            let stream_healthy = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let meta_healthy = stream_healthy.clone();

            struct AbortOnDrop(tokio::task::JoinHandle<()>);
            impl Drop for AbortOnDrop {
                fn drop(&mut self) {
                    self.0.abort();
                }
            }

            let _stream_guard = AbortOnDrop(tokio::spawn(async move {
                const CHUNK_CAP: usize = 64 * 1024;

                if vt_only {
                    const VT_POLL: std::time::Duration = std::time::Duration::from_millis(500);
                    const VT_EVENT_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(60);
                    let mut backoff = std::time::Duration::from_secs(1);
                    let mut last_vt_fallback: Option<Vec<u8>> = None;
                    let mut last_error: Option<String> = None;
                    let mut vt_events = host.subscribe_rex_pane_events();
                    let mut resize_events = host.subscribe_rex_resize_events();
                    let mut resolved_key: Option<(String, String, String)> = None;

                    loop {
                        let ok = match host.rex_read_vt_fallback(&rex_host, &session, block.as_deref()).await {
                            Ok((h_id, s_id, b_id, vt)) => {
                                backoff = std::time::Duration::from_secs(1);
                                last_error = None;
                                resolved_key = Some((h_id.clone(), s_id.clone(), b_id.clone()));
                                if last_vt_fallback.as_ref() != Some(&vt) {
                                    last_vt_fallback = Some(vt.clone());
                                    let mut first = true;
                                    for part in vt.chunks(CHUNK_CAP) {
                                        let fresh = first;
                                        first = false;
                                        if output
                                            .send(Frame::RexOutput {
                                                host_id: h_id.clone(),
                                                session_id: s_id.clone(),
                                                block_id: b_id.clone(),
                                                data: Bytes(part.to_vec()),
                                                fresh,
                                                nonce: None,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    if vt.is_empty()
                                        && output
                                            .send(Frame::RexOutput {
                                                host_id: h_id,
                                                session_id: s_id,
                                                block_id: b_id,
                                                data: Bytes(Vec::new()),
                                                fresh: true,
                                                nonce: None,
                                            })
                                            .await
                                            .is_err()
                                    {
                                        return;
                                    }
                                }
                                true
                            }
                            Err(err) => {
                                if host.rex_is_host_paused(&rex_host) {
                                    last_error = None;
                                    false
                                } else {
                                    let msg = format!("{err:#}");
                                    if last_error.as_deref() != Some(msg.as_str()) {
                                        last_error = Some(msg.clone());
                                        if output
                                            .send(Frame::RexError {
                                                host_id: rex_host.clone(),
                                                session_id: session.clone(),
                                                block_id: block.clone().unwrap_or_default(),
                                                error: msg,
                                            })
                                            .await
                                            .is_err()
                                        {
                                            return;
                                        }
                                    }
                                    false
                                }
                            }
                        };

                        if !ok {
                            tokio::time::sleep(backoff).await;
                            backoff = (backoff * 2).min(std::time::Duration::from_secs(5));
                            continue;
                        }

                        loop {
                            let triggered = tokio::select! {
                                _ = tokio::time::sleep(VT_POLL) => true,
                                ev = vt_events.recv() => match ev {
                                    Ok((ev_host, ev_session, ev_block)) => {
                                        let matches = match &resolved_key {
                                            Some((h, s, b)) => ev_host == *h && ev_session == *s && ev_block == *b,
                                            None => ev_session == session && block.as_deref().is_none_or(|b| b == ev_block),
                                        };
                                        if matches {
                                            tokio::time::sleep(VT_EVENT_DEBOUNCE).await;
                                            while vt_events.try_recv().is_ok() {}
                                            while resize_events.try_recv().is_ok() {}
                                            true
                                        } else {
                                            false
                                        }
                                    }
                                    Err(RecvError::Lagged(_)) => true,
                                    Err(RecvError::Closed) => return,
                                },
                                ev = resize_events.recv() => match ev {
                                    Ok((ev_host, ev_session, ev_block)) => {
                                        let matches = match &resolved_key {
                                            Some((h, s, b)) => ev_host == *h && ev_session == *s && ev_block == *b,
                                            None => ev_session == session && block.as_deref().is_none_or(|b| b == ev_block),
                                        };
                                        if matches {
                                            tokio::time::sleep(VT_EVENT_DEBOUNCE).await;
                                            while vt_events.try_recv().is_ok() {}
                                            while resize_events.try_recv().is_ok() {}
                                            true
                                        } else {
                                            false
                                        }
                                    }
                                    Err(RecvError::Lagged(_)) => true,
                                    Err(RecvError::Closed) => return,
                                }
                            };
                            if triggered {
                                break;
                            }
                        }
                    }
                }

                let Some(mut rx) = hub_rx.take() else {
                    return;
                };
                loop {
                    while let Some(ev) = rx.recv().await {
                        match ev {
                            RexHubEvent::Healthy(healthy) => {
                                stream_healthy.store(healthy, std::sync::atomic::Ordering::Relaxed);
                            }
                            RexHubEvent::Output { host_id, session_id, block_id, data, fresh, nonce } => {
                                if output
                                    .send(Frame::RexOutput {
                                        host_id,
                                        session_id,
                                        block_id,
                                        data: Bytes(data),
                                        fresh,
                                        nonce,
                                    })
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            RexHubEvent::Error { host_id, session_id, block_id, error } => {
                                if output.send(Frame::RexError { host_id, session_id, block_id, error }).await.is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }

                    // `rx` closed because `RexStreamHub` dropped `live_tx` on transient
                    // backpressure (`WATCHER_CHANNEL_CAP` overflow). Once `output` drains, re-attach
                    // this watcher so the client seamlessly receives a fresh `GHOSTSNP` snapshot
                    // instead of remaining frozen forever.
                    stream_healthy.store(false, std::sync::atomic::Ordering::Relaxed);
                    if output.is_closed() {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                    if output.is_closed() {
                        return;
                    }
                    let Some(next_rx) = host.rex_resubscribe_stream(&hub_key, watcher_id) else {
                        return;
                    };
                    rx = next_rx;
                }
            }));

            // Keep Rex metadata (OSC 7501 status, pwd, title, handoff snapshot) synchronized.
            const HEALTHY_META_POLL: std::time::Duration = std::time::Duration::from_secs(4);
            const FALLBACK_META_POLL: std::time::Duration = std::time::Duration::from_millis(750);
            const EVENT_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(120);

            let mut events = meta_host.subscribe_rex_pane_events();
            let mut last_sent: Option<icebow_proto::RexPaneSnapshot> = None;
            let mut resolved_key: Option<(String, String, String)> = None;

            if let Ok(mut snap) =
                meta_host.rex_read_snapshot(&meta_rex_host, &meta_session, meta_block.as_deref(), lines).await
            {
                cap_rex_pane_output(&mut snap);
                resolved_key = Some((snap.host_id.clone(), snap.session_id.clone(), snap.block_id.clone()));
                last_sent = Some(snap.clone());
                if meta_output.send(Frame::RexPane(Box::new(snap))).await.is_err() {
                    return;
                }
            }

            loop {
                let wait = if meta_healthy.load(std::sync::atomic::Ordering::Relaxed) {
                    HEALTHY_META_POLL
                } else {
                    FALLBACK_META_POLL
                };
                let triggered = tokio::select! {
                    _ = tokio::time::sleep(wait) => true,
                    ev = events.recv() => match ev {
                        Ok((ev_host, ev_session, ev_block)) => {
                            let matches = match &resolved_key {
                                Some((h, s, b)) => ev_host == *h && ev_session == *s && ev_block == *b,
                                None => ev_session == meta_session && meta_block.as_deref().is_none_or(|b| b == ev_block),
                            };
                            if matches {
                                tokio::time::sleep(EVENT_DEBOUNCE).await;
                                while events.try_recv().is_ok() {}
                                true
                            } else {
                                false
                            }
                        }
                        Err(RecvError::Lagged(_)) => true,
                        Err(RecvError::Closed) => {
                            return;
                        }
                    }
                };
                if !triggered {
                    continue;
                }
                let healthy_now = meta_healthy.load(std::sync::atomic::Ordering::Relaxed);
                let fetch_res = if healthy_now && last_sent.is_some() {
                    meta_host
                        .rex_read_meta_snapshot(&meta_rex_host, &meta_session, meta_block.as_deref(), lines)
                        .await
                        .map(|mut snap| {
                            if let Some(prev) = &last_sent {
                                snap.output = prev.output.clone();
                                if snap.session_label.is_empty() {
                                    snap.session_label = prev.session_label.clone();
                                }
                                if snap.block_label.is_empty() {
                                    snap.block_label = prev.block_label.clone();
                                }
                            }
                            snap
                        })
                } else {
                    meta_host.rex_read_snapshot(&meta_rex_host, &meta_session, meta_block.as_deref(), lines).await
                };
                if let Ok(mut snap) = fetch_res {
                    cap_rex_pane_output(&mut snap);
                    resolved_key = Some((snap.host_id.clone(), snap.session_id.clone(), snap.block_id.clone()));
                    if last_sent.as_ref() != Some(&snap) {
                        last_sent = Some(snap.clone());
                        if meta_output.send(Frame::RexPane(Box::new(snap))).await.is_err() {
                            return;
                        }
                    }
                }
            }
        });
        ActiveRexWatch { guard, vt_only, task }
    }
}

fn cap_rex_pane_output(snap: &mut icebow_proto::RexPaneSnapshot) {
    const MAX_BYTES: usize = 128 * 1024;
    if snap.output.len() > MAX_BYTES {
        let mut start = snap.output.len() - MAX_BYTES;
        while start < snap.output.len() && !snap.output.is_char_boundary(start) {
            start += 1;
        }
        snap.output = snap.output[start..].to_owned();
    }
}
