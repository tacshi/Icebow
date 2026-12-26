use std::{collections::HashMap, sync::Arc};

use anyhow::{Result, bail};
use icebow_link::{Hears, LocalDoor, Says};
use icebow_proto::{
    Answer, Bytes, Call, DeviceId, Event, Feature, Frame, Hello, Reader, Seq, SessionId, Shell, TerminalId, agree,
    encode_wire_bytes, try_encode_wire,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{
        broadcast::{self, error::RecvError},
        mpsc,
    },
    task::JoinHandle,
};

use crate::{
    errand::{self, Asked, AskedJob, Errands},
    host::{Change, Host, RexBlockKey, RexHubEvent, RexStreamGuard, Screen},
    machine::terminals::{Out, Terminals},
    machine::{
        permissions,
        screen::{self, Act, Input as ScreenInput, LookOutcome},
    },
    projects,
};

mod link;
mod permit;

pub(crate) use link::listen;

const SENT_AT_ONCE: usize = 256 * 1024;
const OUTPUT_QUEUE: usize = 32;
const MAX_WATCHING: usize = 128;
const REPLAY_FLUSH_BYTES: usize = 64 * 1024;

/// LRU-bounded set of sessions watched by a single client connection, keeping each session's last
/// delivered timeline sequence number.
struct WatchedSessions {
    entries: HashMap<SessionId, Seq>,
    order: Vec<SessionId>,
    cap: usize,
}

impl Default for WatchedSessions {
    fn default() -> Self {
        Self::with_cap(MAX_WATCHING)
    }
}

impl WatchedSessions {
    fn with_cap(cap: usize) -> Self {
        Self { entries: HashMap::new(), order: Vec::new(), cap }
    }

    fn get(&self, session: &SessionId) -> Option<Seq> {
        self.entries.get(session).copied()
    }

    fn contains(&self, session: &SessionId) -> bool {
        self.entries.contains_key(session)
    }

    fn touch(&mut self, session: SessionId, seq: Seq) {
        if let Some(pos) = self.order.iter().position(|id| id == &session) {
            let kept = self.order.remove(pos);
            self.order.push(kept);
            self.entries.insert(session, seq);
            return;
        }
        while self.entries.len() >= self.cap {
            let Some(oldest) = self.order.first().cloned() else { break };
            self.order.remove(0);
            self.entries.remove(&oldest);
        }
        self.order.push(session.clone());
        self.entries.insert(session, seq);
    }

    fn remove(&mut self, session: &SessionId) {
        self.entries.remove(session);
        self.order.retain(|id| id != session);
    }

    fn snapshot(&self) -> Vec<(SessionId, Seq)> {
        self.order.iter().rev().filter_map(|id| self.entries.get(id).map(|&seq| (id.clone(), seq))).collect()
    }
}

fn screen_input(call: &Call) -> Option<ScreenInput> {
    match call {
        Call::Click { display, x, y, button, clicks } => {
            Some(ScreenInput::Click { display: *display, x: *x, y: *y, button: *button, clicks: *clicks })
        }
        Call::Pointer { display, x, y, phase, button } => {
            Some(ScreenInput::Pointer { display: *display, x: *x, y: *y, phase: *phase, button: *button })
        }
        Call::Scroll { display, x, y, dx, dy } => {
            Some(ScreenInput::Scroll { display: *display, x: *x, y: *y, dx: *dx, dy: *dy })
        }
        Call::Type { text } => Some(ScreenInput::Type(text.clone())),
        Call::Press { key, modifiers } => Some(ScreenInput::Press { key: *key, modifiers: *modifiers }),
        Call::Hotkey { key, modifiers } => Some(ScreenInput::Hotkey { key: key.clone(), modifiers: *modifiers }),
        Call::ClipboardSet { text, paste } => Some(ScreenInput::ClipboardSet { text: text.clone(), paste: *paste }),
        _ => None,
    }
}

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

/// Strict allowlist of `LocalDoor` RPCs that `icebowd tool` (or any process in an ACP agent's
/// child process tree) is permitted to invoke. Blocks UI approval/escalation RPCs such as
/// `Choose`, `Reply`, `Unasked`, `Set`, `AddPlugin`, `AddMcpPlugin`, `SetPluginSecret`,
/// `GitHubMerge`, `GitHubReview`, `StartJob`, `OpenTerminal`, `Run`, `Input`, and `RexAddHost`.
fn is_allowed_agent_local_call(call: &Call) -> bool {
    matches!(
        call,
        Call::Busy { .. }
            | Call::ListPluginTools {}
            | Call::ReadPluginSkill { .. }
            | Call::PluginToolCall { .. }
            | Call::ProposePlugin { .. }
            | Call::Survey { .. }
            | Call::ListAgents { .. }
            | Call::Errand { .. }
            | Call::AwaitErrand { .. }
            | Call::Claim { .. }
            | Call::ReleaseClaim { .. }
            | Call::Need { .. }
            | Call::Draw { .. }
            | Call::CanvasOpen { .. }
            | Call::CanvasUpdate { .. }
            | Call::CanvasRead { .. }
            | Call::PreviewCommand { .. }
            | Call::Consult(_)
            | Call::ListSidecars { .. }
            | Call::ReadSidecar { .. }
            | Call::ReadMain { .. }
            | Call::ReadMainDiff { .. }
            | Call::ReadMainFile { .. }
            | Call::BrowseMainFiles { .. }
            | Call::ForgeQuery { .. }
            | Call::GitHubLink { .. }
            | Call::GitHubWatchPr { .. }
            | Call::WatchBackground { .. }
            | Call::GitHubCiLogs { .. }
            | Call::GitHubRequestApproval { .. }
            | Call::RunOnComputer { .. }
            | Call::AwaitRemoteJob { .. }
            | Call::StopRemoteJob { .. }
            | Call::Terminals {}
            | Call::ReadTerminal { .. }
            | Call::StartDevServer { .. }
            | Call::StopDevServer { .. }
            | Call::RexList { .. }
            | Call::RexSend { .. }
            | Call::RexRead { .. }
            | Call::RexStart { .. }
            | Call::TeamRead { .. }
            | Call::BoardPost { from_user: false, author_session: None, .. }
    )
}

struct Following {
    output: mpsc::Sender<Frame>,
    heard: mpsc::Receiver<Frame>,
    tasks: HashMap<TerminalId, JoinHandle<()>>,
    rex_watches: HashMap<RexBlockKey, ActiveRexWatch>,
}

impl Default for Following {
    fn default() -> Self {
        let (output, heard) = mpsc::channel(OUTPUT_QUEUE);
        Self { output, heard, tasks: HashMap::new(), rex_watches: HashMap::new() }
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.tasks.values().for_each(JoinHandle::abort);
        self.rex_watches.clear();
    }
}

impl Following {
    /// Follows terminal `id` for the connection from `device` (`None`: this computer's own screen):
    /// its output, and what its programs copy for that device.
    fn follow(&mut self, terminals: Arc<Terminals>, id: TerminalId, device: Option<DeviceId>) -> Result<()> {
        let Ok(mut watch) = terminals.watch(&id) else { return Ok(()) };
        let output = self.output.clone();
        let task = tokio::spawn({
            let id = id.clone();
            async move {
                let frame = |data, fresh| Frame::Output { terminal: id.clone(), data: Bytes(data), fresh };
                if output.send(frame(std::mem::take(&mut watch.replay), true)).await.is_err() {
                    return;
                }
                let mut held = None;
                loop {
                    let heard = match held.take() {
                        Some(out) => Ok(out),
                        None => watch.heard.recv().await,
                    };
                    let mut data = match heard {
                        Ok(Out::Data(data)) => data.to_vec(),
                        Ok(Out::Copied { text, to }) => {
                            let copied = Frame::Copied { terminal: id.clone(), text: text.to_string() };
                            if to == device && output.send(copied).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Ok(Out::Ended) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            let Ok(again) = terminals.watch(&id) else { return };
                            watch = again;
                            if output.send(frame(std::mem::take(&mut watch.replay), true)).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Err(broadcast::error::RecvError::Closed) => return,
                    };
                    while data.len() < SENT_AT_ONCE {
                        match watch.heard.try_recv() {
                            Ok(Out::Data(more)) => data.extend_from_slice(&more),
                            Ok(other) => {
                                held = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    match output.try_send(frame(data, false)) {
                        Ok(()) => {}
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            let Ok(again) = terminals.watch(&id) else { return };
                            watch = again;
                            if output.send(frame(std::mem::take(&mut watch.replay), true)).await.is_err() {
                                return;
                            }
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => return,
                    }
                }
            }
        });
        if let Some(before) = self.tasks.insert(id, task) {
            before.abort();
        }
        Ok(())
    }

    async fn next(&mut self) -> Option<Frame> {
        self.heard.recv().await
    }

    fn stop(&mut self, id: &TerminalId) {
        if let Some(task) = self.tasks.remove(id) {
            task.abort();
        }
    }

    fn forget_closed(&mut self, open: &[Shell]) {
        self.tasks.retain(|id, task| {
            let kept = open.iter().any(|shell| &shell.id == id);
            if !kept {
                task.abort();
            }
            kept
        });
    }

    fn unwatch_rex(&mut self) {
        self.rex_watches.clear();
    }

    fn rex_watcher_id_for(&self, key: &RexBlockKey) -> Option<u64> {
        self.rex_watches.values().find_map(|w| w.guard.watcher_id_for(key))
    }

    fn update_rex_viewport(&self, key: &RexBlockKey, viewport: Option<(u16, u16)>) -> bool {
        for active in self.rex_watches.values() {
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
    fn watch_rex_blocks(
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
        self.rex_watches.retain(|existing_key, watch| {
            !force_refresh
                && watch.vt_only == vt_only
                && desired_entries.iter().any(|(wanted, _)| watch.guard.matches(wanted) || existing_key == wanted)
        });

        for (key, block) in desired_entries {
            if self.rex_watches.values().any(|w| w.guard.matches(&key)) {
                continue;
            }
            let block_viewport = if block == primary_block { viewport } else { None };
            let active = self.spawn_rex_watch(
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
            self.rex_watches.insert(key, active);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_rex_watch(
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

pub(crate) async fn accept(door: LocalDoor, host: Arc<Host>, terminals: Arc<Terminals>) -> Result<()> {
    let errands = Arc::new(Errands::default());
    {
        let host_for_rex = host.clone();
        let errands_for_rex = errands.clone();
        host.attach_rex_job_runner(Arc::new(move |req: crate::host::RexJobRequest| {
            let host = host_for_rex.clone();
            let errands = errands_for_rex.clone();
            Box::pin(async move {
                match req {
                    crate::host::RexJobRequest::Run {
                        computer,
                        command,
                        summary,
                        folder,
                        shell,
                        session,
                        timeout_secs,
                        wait_secs,
                    } => {
                        let asked = AskedJob {
                            computer,
                            command,
                            summary,
                            folder,
                            shell,
                            sync: false,
                            artifacts: Vec::new(),
                            timeout_secs,
                        };
                        let job_id = errands.ask_job_from_rex(&host, session.as_ref(), asked)?;
                        let job = errands.job_standing(&job_id, wait_secs, None).await?;
                        Ok(json!({ "remote_job": job }))
                    }
                    crate::host::RexJobRequest::Wait { job, wait_secs } => {
                        let standing = errands.job_standing(&job, wait_secs, None).await?;
                        Ok(json!({ "remote_job": standing }))
                    }
                    crate::host::RexJobRequest::Stop { job } => {
                        let standing = errands.stop_job(&job, None).await?;
                        Ok(json!({ "remote_job": standing }))
                    }
                }
            })
        }));
    }
    door.answer(move |read, write, peer_pid| {
        let plugin_peer = peer_pid.is_some_and(|pid| host.is_plugin_peer_pid(pid));
        if plugin_peer {
            return;
        }
        let agent_peer = peer_pid.is_some_and(|pid| host.is_agent_peer_pid(pid));
        let own = Connection {
            host: host.clone(),
            terminals: terminals.clone(),
            read,
            write,
            device: None,
            peer_pid,
            plugin_peer,
            agent_peer,
            errands: if plugin_peer { None } else { Some(errands.clone()) },
            reader: Reader::default(),
            event_parts: false,
            response_parts: false,
            compress: false,
            shell: None,
            shell_light: None,
            ui_registered: false,
            preview_open: false,
            pointer_held: false,
            watching: WatchedSessions::default(),
            following: Following::default(),
        };
        tokio::spawn(async move { drop(own.run().await) });
    })
    .await
}

pub(crate) async fn serve(
    host: Arc<Host>,
    terminals: Arc<Terminals>,
    read: Hears,
    write: Says,
    device: DeviceId,
) -> Result<()> {
    let connection = Connection {
        host,
        terminals,
        read,
        write,
        device: Some(device),
        peer_pid: None,
        plugin_peer: false,
        agent_peer: false,
        errands: None,
        reader: Reader::default(),
        event_parts: false,
        response_parts: false,
        compress: false,
        shell: None,
        shell_light: None,
        ui_registered: false,
        preview_open: false,
        pointer_held: false,
        watching: WatchedSessions::default(),
        following: Following::default(),
    };
    connection.run().await
}

struct Present<'a>(&'a Host, &'a DeviceId);

impl Drop for Present<'_> {
    fn drop(&mut self) {
        self.0.present(self.1, false);
    }
}

enum Incoming {
    Hello(Hello),
    Asked { id: u64, call: Box<Call> },
    Other,
    Unknown(Value),
    Closed,
}

struct Connection {
    host: Arc<Host>,
    terminals: Arc<Terminals>,
    read: Hears,
    write: Says,
    device: Option<DeviceId>,
    peer_pid: Option<u32>,
    plugin_peer: bool,
    agent_peer: bool,
    errands: Option<Arc<Errands>>,
    reader: Reader,
    event_parts: bool,
    response_parts: bool,
    compress: bool,
    shell: Option<Seq>,
    /// Set when the client subscribed via `Call::SubscribeLight`; holds the optional target
    /// session so `catch_up()` stays compact instead of sending the full historical snapshot.
    shell_light: Option<Option<SessionId>>,
    ui_registered: bool,
    preview_open: bool,
    pointer_held: bool,
    watching: WatchedSessions,
    following: Following,
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.pointer_held {
            drop(screen::enqueue_input(ScreenInput::ReleasePointers));
        }
        if self.ui_registered {
            self.host.preview_ui_disconnected();
        }
        self.host.set_preview_open(&mut self.preview_open, false);
    }
}

impl Connection {
    fn encode_frame(&self, frame: &Frame, out: &mut Vec<u8>) -> Result<()> {
        let mut wire = vec![0; 4];
        serde_json::to_writer(&mut wire, frame)?;
        let length = wire.len() - 4;
        if length <= icebow_proto::MAX_FRAME {
            if self.compress {
                let framed = encode_wire_bytes(&wire[4..], true)?;
                out.extend_from_slice(&framed);
            } else {
                wire[..4].copy_from_slice(&(length as u32).to_be_bytes());
                out.extend_from_slice(&wire);
            }
            return Ok(());
        }
        match frame {
            Frame::Event(_) => {}
            Frame::Res { .. } if self.response_parts && length <= 64 * 1024 * 1024 => {}
            Frame::Res { id, .. } => {
                let refused =
                    Frame::Res { id: *id, answer: Answer::Error("This response is too large to send.".into()) };
                out.extend_from_slice(&try_encode_wire(&serde_json::to_value(refused)?, false)?);
                return Ok(());
            }
            Frame::Item { session, seq, at, .. } => {
                let fallback = Frame::Item {
                    session: session.clone(),
                    seq: *seq,
                    at: *at,
                    item: icebow_proto::Item::Step {
                        text: "An item in this session was too large to send.".into(),
                        moment: true,
                        detail: None,
                    },
                };
                out.extend_from_slice(&try_encode_wire(&serde_json::to_value(fallback)?, false)?);
                return Ok(());
            }
            _ => bail!("This response exceeds the protocol frame limit."),
        }
        if matches!(frame, Frame::Event(_)) && !self.event_parts {
            let bye = Frame::Bye { reason: "Update this app to read the host's session history.".into() };
            out.extend_from_slice(&try_encode_wire(&serde_json::to_value(bye)?, false)?);
            bail!("The client cannot receive a paged event.")
        }
        let mut rest = std::str::from_utf8(&wire[4..])?;
        while !rest.is_empty() {
            // The serialized JSON has no literal control bytes. Quoting it can at most double its length.
            let end = rest.floor_char_boundary((icebow_proto::MAX_FRAME / 3).min(rest.len()));
            let (text, remaining) = rest.split_at(end);
            let last = remaining.is_empty();
            let text = text.to_owned();
            let part = if matches!(frame, Frame::Res { .. }) {
                Frame::ResponsePart { text, last }
            } else {
                Frame::EventPart { text, last }
            };
            let encoded = try_encode_wire(&serde_json::to_value(part)?, self.compress)?;
            out.extend_from_slice(&encoded);
            rest = remaining;
        }
        Ok(())
    }

    async fn flush_batch(&mut self, batch: &mut Vec<u8>, flush: bool) -> Result<()> {
        if !batch.is_empty() {
            self.write.write_all(batch).await?;
            batch.clear();
        }
        if flush {
            self.write.flush().await?;
        }
        Ok(())
    }

    async fn send(&mut self, frame: &Frame) -> Result<()> {
        let mut batch = Vec::new();
        let encoded = self.encode_frame(frame, &mut batch);
        if !batch.is_empty() {
            self.write.write_all(&batch).await?;
            self.write.flush().await?;
        }
        encoded
    }

    async fn next(read: &mut Hears, reader: &mut Reader) -> Result<Incoming> {
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(value) = reader.next_frame()? {
                return Ok(match serde_json::from_value(value.clone()) {
                    Ok(Frame::Hello(hello)) => Incoming::Hello(hello),
                    Ok(Frame::Req { id, call }) => Incoming::Asked { id, call: Box::new(call) },
                    Ok(_) => Incoming::Other,
                    Err(_) => Incoming::Unknown(value),
                });
            }
            let n = read.read(&mut chunk).await?;
            if n == 0 {
                return Ok(Incoming::Closed);
            }
            reader.feed(&chunk[..n]);
        }
    }

    async fn run(mut self) -> Result<()> {
        let home = projects::canonical_home().map(|home| home.to_string_lossy().into_owned());
        let ours = Hello { name: self.host.name(), home, ..Hello::ours(env!("CARGO_PKG_VERSION")) }
            .with(Feature::Screen, screen::shown())
            .with(Feature::ScreenControl, screen::shown())
            .with(Feature::Jobs, true)
            .with(Feature::LightErrand, true)
            .with(Feature::SaidOnce, true)
            .with(Feature::Board, true);
        let hello_wait =
            tokio::time::timeout(std::time::Duration::from_secs(15), Self::next(&mut self.read, &mut self.reader))
                .await
                .map_err(|_| anyhow::anyhow!("timed out waiting for client hello"))??;
        let Incoming::Hello(theirs) = hello_wait else {
            return self.send(&Frame::Bye { reason: "This host expected a hello first.".into() }).await;
        };
        self.send(&Frame::Hello(ours.clone())).await?;
        if agree(&ours, &theirs).is_none() {
            let reason = "This app and this host speak different versions of Icebow. Update the older one.";
            return self.send(&Frame::Bye { reason: reason.into() }).await;
        }
        self.event_parts = theirs.has(Feature::EventParts);
        self.response_parts = theirs.has(Feature::ResponseParts);
        self.compress = theirs.has(Feature::Deflate);
        let mut changes = self.host.listen();
        let mut listing = self.terminals.listen();
        let (host, device) = (self.host.clone(), self.device.clone());
        let _present = device.as_ref().map(|device| {
            host.present(device, true);
            Present(&host, device)
        });
        if device.is_some() {
            let asking = host.asking();
            self.send(&Frame::Asking { asking: asking.is_asking(), at_computer: asking.at_computer() }).await?;
        }
        self.send(&Frame::Activity(host.activity())).await?;
        self.send(&Frame::Simulators { simulators: host.simulators() }).await?;
        let (tell, mut told) = tokio::sync::oneshot::channel();
        let mut telling = false;
        let mut reach_watch = if device.is_some() { host.watch_reach() } else { None };
        let mut last_sent_reach: Option<Vec<String>> = None;
        if device.is_some()
            && let Some(whereabouts) = host.whereabouts()
        {
            telling = true;
            tokio::spawn(async move {
                if let Some(reach) = whereabouts.await {
                    let _ = tell.send(reach);
                }
            });
        }
        type AsyncAnswer = (Value, Option<TerminalId>);
        let mut in_flight: tokio::task::JoinSet<(u64, Result<AsyncAnswer>)> = tokio::task::JoinSet::new();
        let mut in_flight_ids: std::collections::HashMap<tokio::task::Id, u64> = std::collections::HashMap::new();
        const MAX_IN_FLIGHT: usize = 64;
        let mut listing_open = true;
        loop {
            tokio::select! {
                reach = &mut told, if telling => {
                    telling = false;
                    if let Ok(reach) = reach {
                        let reach = match &device {
                            Some(dev) => icebow_link::device_reach(&reach, dev),
                            None => reach,
                        };
                        if !reach.is_empty() && last_sent_reach.as_ref() != Some(&reach) {
                            last_sent_reach = Some(reach.clone());
                            self.send(&Frame::Reach { reach }).await?;
                        }
                    }
                }
                changed = async {
                    match reach_watch.as_mut() {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                }, if reach_watch.is_some() => {
                    match changed {
                        Ok(()) => {
                            let reach = reach_watch.as_ref().map(|rx| rx.borrow().clone()).unwrap_or_default();
                            let reach = match &device {
                                Some(dev) => icebow_link::device_reach(&reach, dev),
                                None => reach,
                            };
                            if !reach.is_empty() && last_sent_reach.as_ref() != Some(&reach) {
                                last_sent_reach = Some(reach.clone());
                                self.send(&Frame::Reach { reach }).await?;
                            }
                        }
                        Err(_) => {
                            reach_watch = None;
                        }
                    }
                }
                answered = in_flight.join_next(), if !in_flight.is_empty() => {
                    match answered {
                        Some(Ok((id, answered))) => {
                            in_flight_ids.retain(|_, req_id| *req_id != id);
                            let answer = match answered {
                                Ok((value, follow)) => {
                                    if let Some(terminal) = follow {
                                        let _ = self.follow(terminal);
                                    }
                                    Answer::Ok(value)
                                }
                                Err(why) => Answer::Error(why.to_string()),
                            };
                            self.send(&Frame::Res { id, answer }).await?;
                        }
                        Some(Err(err)) => {
                            if let Some(id) = in_flight_ids.remove(&err.id()) {
                                let answer = Answer::Error("The host stopped while handling that request.".into());
                                self.send(&Frame::Res { id, answer }).await?;
                            }
                        }
                        None => {}
                    }
                }
                incoming = Self::next(&mut self.read, &mut self.reader) => match incoming? {
                    Incoming::Closed => return Ok(()),
                    Incoming::Asked { id, call } => {
                        self.check_access()?;
                        if self.is_agent_peer() && !is_allowed_agent_local_call(&call) {
                            let answer = Answer::Error(
                                "Agent subprocesses may only invoke MCP tool calls on the host control socket.".into(),
                            );
                            self.send(&Frame::Res { id, answer }).await?;
                            continue;
                        }
                        if self.spawns(&call) {
                            if in_flight.len() >= MAX_IN_FLIGHT {
                                let answer = Answer::Error("Too many requests in flight; try again shortly.".into());
                                self.send(&Frame::Res { id, answer }).await?;
                            } else if let Some(input) = screen_input(&call) {
                                // Enqueue screen input synchronously before reading the next frame
                                // so back-to-back calls (e.g. Type then Press(Return)) never race.
                                let screen = self.screen();
                                if screen == Screen::Own {
                                    let answer = Answer::Error(
                                        "A computer\u{2019}s screen is shown to a device elsewhere, not to the computer itself."
                                            .into(),
                                    );
                                    self.send(&Frame::Res { id, answer }).await?;
                                } else {
                                    match &input {
                                        ScreenInput::Pointer { phase: icebow_proto::PointerPhase::Down, .. } => {
                                            self.pointer_held = true;
                                        }
                                        ScreenInput::Pointer { phase: icebow_proto::PointerPhase::Up, .. }
                                        | ScreenInput::ReleasePointers => {
                                            self.pointer_held = false;
                                        }
                                        _ => {}
                                    }
                                    self.host.note_screen(self.device.as_ref());
                                    let done = screen::enqueue_input(input);
                                    let handle = in_flight.spawn(async move {
                                        let outcome = match done.await {
                                            Ok(Ok(())) => Ok((Value::Null, None)),
                                            Ok(Err(why)) => Err(why),
                                            Err(_) => Err(anyhow::anyhow!("Screen input worker stopped.")),
                                        };
                                        (id, outcome)
                                    });
                                    in_flight_ids.insert(handle.id(), id);
                                }
                            } else {
                                let (host, terminals, device, errands, screen) = (
                                    self.host.clone(),
                                    self.terminals.clone(),
                                    self.device.clone(),
                                    self.errands.clone(),
                                    self.screen(),
                                );
                                let (agent_peer, ui_client) = (self.is_agent_peer(), self.shell.is_some());
                                let handle = in_flight.spawn(async move {
                                    (id, Self::answer_async(host, terminals, device, errands, screen, agent_peer, ui_client, *call).await)
                                });
                                in_flight_ids.insert(handle.id(), id);
                            }
                        } else {
                            let answer = match self.answer(*call).await {
                                Ok(value) => Answer::Ok(value),
                                Err(why) => Answer::Error(why.to_string()),
                            };
                            self.send(&Frame::Res { id, answer }).await?;
                        }
                    }
                    Incoming::Unknown(value) => {
                        if let (Some("req"), Some(id)) = (value["frame"].as_str(), value["id"].as_u64()) {
                            let answer = Answer::Error("This host does not know that request. It may need updating.".into());
                            self.send(&Frame::Res { id, answer }).await?;
                        }
                    }
                    Incoming::Hello(_) | Incoming::Other => {}
                },
                output = self.following.next() => {
                    if let Some(output) = output {
                        self.send(&output).await?;
                    }
                }
                listed = listing.recv(), if listing_open => match listed {
                    Ok(terminals) => self.listed(terminals).await?,
                    Err(RecvError::Lagged(_)) => self.listed(self.terminals.list()).await?,
                    Err(RecvError::Closed) => listing_open = false,
                },
                change = changes.recv() => match change {
                    Ok(change) => self.pass_on(change).await?,
                    Err(RecvError::Lagged(_)) => self.catch_up().await?,
                    Err(RecvError::Closed) => return Ok(()),
                },
            }
        }
    }

    fn is_plugin_peer(&self) -> bool {
        self.plugin_peer || self.peer_pid.is_some_and(|pid| self.host.is_plugin_peer_pid(pid))
    }

    fn is_agent_peer(&self) -> bool {
        self.agent_peer || self.peer_pid.is_some_and(|pid| self.host.is_agent_peer_pid(pid))
    }

    fn check_access(&self) -> Result<()> {
        if self.is_plugin_peer() {
            bail!("Plugin subprocesses cannot access the host control socket.")
        }
        if self.device.as_ref().is_some_and(|device| !self.host.trusts(device)) {
            bail!("This device was removed from the host.")
        }
        Ok(())
    }

    fn spawns(&self, call: &Call) -> bool {
        Self::call_spawns(call)
    }

    fn call_spawns(call: &Call) -> bool {
        matches!(
            call,
            Call::Need { .. }
                | Call::Permissions {}
                | Call::Allow { .. }
                | Call::Errand { .. }
                | Call::Survey { .. }
                | Call::ListAgents { .. }
                | Call::AwaitErrand { .. }
                | Call::RunOnComputer { .. }
                | Call::AwaitRemoteJob { .. }
                | Call::StopRemoteJob { .. }
                | Call::Claim { .. }
                | Call::Look { .. }
                | Call::Click { .. }
                | Call::Pointer { .. }
                | Call::Scroll { .. }
                | Call::Type { .. }
                | Call::Press { .. }
                | Call::Hotkey { .. }
                | Call::ClipboardGet {}
                | Call::ClipboardSet { .. }
                | Call::Send(_)
                | Call::Branches { .. }
                | Call::OpenPr { .. }
                | Call::Consult(_)
                | Call::TeamRead { .. }
                | Call::BoardPost { .. }
                | Call::TeamDeliverRemote { .. }
                | Call::TeamRemoteSync { .. }
                | Call::TeamRegisterRemote { .. }
                | Call::ProbeAgents {}
                | Call::Kept { .. }
                | Call::Find { .. }
                | Call::Fork { .. }
                | Call::Rewind { .. }
                | Call::Compact { .. }
                | Call::Invite {}
                | Call::Reach {}
                | Call::Introduce { .. }
                | Call::LookAtSimulator { .. }
                | Call::TouchSimulator { .. }
                | Call::Folders { .. }
                | Call::BrowseFiles { .. }
                | Call::OpenIn { .. }
                | Call::OpenFile { .. }
                | Call::ReadFile { .. }
                | Call::ListArtifacts { .. }
                | Call::Patch { .. }
                | Call::StartJob { .. }
                | Call::JobStatus { .. }
                | Call::StopJob { .. }
                | Call::Attach { .. }
                | Call::GitHubList { .. }
                | Call::GitHubDetail { .. }
                | Call::ForgeQuery { .. }
                | Call::GitHubLink { .. }
                | Call::GitHubMerge { .. }
                | Call::GitHubDeleteBranch { .. }
                | Call::GitHubRevert { .. }
                | Call::GitHubComment { .. }
                | Call::GitHubCheckLog { .. }
                | Call::GitHubPullFiles { .. }
                | Call::GitHubReview { .. }
                | Call::GitHubCiLogs { .. }
                | Call::GitHubRequestApproval { .. }
                | Call::ProbeForgeCli {}
                | Call::VerifyForgeConnection { .. }
                | Call::ImportForgeCli { .. }
                | Call::StartForgeCliLogin { .. }
                | Call::ForgeCliLogout { .. }
                | Call::DiscoverOAuth { .. }
                | Call::StartConnectorAuth { .. }
                | Call::AddConnectorKey { .. }
                | Call::FinishConnectorAuth { .. }
                | Call::WatchBackground { .. }
                | Call::OpenTerminal { .. }
                | Call::Run { .. }
                | Call::SignIn { .. }
                | Call::StartDevServer { .. }
                | Call::ProposePlugin { .. }
                | Call::AddPlugin { .. }
                | Call::InstallBuiltInPlugin { .. }
                | Call::AddMcpPlugin { .. }
                | Call::RemovePlugin { .. }
                | Call::ReloadPlugin { .. }
                | Call::CheckPluginUpdates { .. }
                | Call::PreviewPluginUpdate { .. }
                | Call::ApplyPluginUpdate { .. }
                | Call::SetPluginEnabled { .. }
                | Call::SetPluginConfig { .. }
                | Call::SetPluginProjectConfig { .. }
                | Call::ExportPluginBundle { .. }
                | Call::ImportPluginBundle { .. }
                | Call::SharePlugin { .. }
                | Call::SetPluginScheduleHost { .. }
                | Call::QueryPluginSource { .. }
                | Call::PluginCardAction { .. }
                | Call::PluginCall { .. }
                | Call::PluginToolCall { .. }
                | Call::CanvasShareAccounts {}
                | Call::CanvasShare { .. }
                | Call::PreviewCommand { .. }
                | Call::UninstallAgent { .. }
                | Call::SignOutAgent { .. }
                | Call::UseResetTicket { .. }
                | Call::RexList { .. }
                | Call::RexAddHost { .. }
                | Call::RexUpdateHost { .. }
                | Call::RexRemoveHost { .. }
                | Call::RexSetEnabled { .. }
                | Call::RexSetNotifyBlocked { .. }
                | Call::RexSend { .. }
                | Call::RexRead { .. }
                | Call::RexStart { .. }
                | Call::RexAddPane { .. }
                | Call::RexResizeSplit { .. }
                | Call::RexMovePane { .. }
                | Call::RexMergeWindow { .. }
                | Call::RexBreakPane { .. }
                | Call::RexSwapPanes { .. }
                | Call::RexZoomPane { .. }
                | Call::RexFloatPane { .. }
                | Call::RexResizeLayer { .. }
                | Call::RexRaiseLayer { .. }
                | Call::RexSetLayerState { .. }
                | Call::RexFocusPane { .. }
                | Call::RexClosePane { .. }
                | Call::RexCloseWindow { .. }
                | Call::RexRenameSession { .. }
                | Call::RexDeleteSession { .. }
                | Call::RexTailnetPeers {}
        ) || matches!(
            call,
            Call::Set { key, .. }
                if matches!(key.as_str(), "tailscale_embedded" | "tailscale_login" | "tailscale_logout")
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn answer_async(
        host: Arc<Host>,
        terminals: Arc<Terminals>,
        device: Option<DeviceId>,
        errands: Option<Arc<Errands>>,
        screen: Screen,
        agent_peer: bool,
        ui_client: bool,
        call: Call,
    ) -> Result<(Value, Option<TerminalId>)> {
        let errands_only = || match &errands {
            Some(errands) => Ok(errands.clone()),
            None => bail!("An agent passes work to another session from the machine its host is on."),
        };
        let on_screen = |act: Act| async move {
            if screen == Screen::Own {
                bail!("A computer\u{2019}s screen is shown to a device elsewhere, not to the computer itself.")
            }
            match screen::act(act).await? {
                LookOutcome::Picture(picture) => Ok(json!({ "picture": picture })),
                LookOutcome::Unchanged { clipboard_seq } => {
                    Ok(json!({ "unchanged": true, "clipboard_seq": clipboard_seq }))
                }
            }
        };
        let value = match call {
            Call::OpenTerminal { session, projects, size, tag } => {
                let folder = host.shell_folder(session.as_ref(), &projects)?;
                let opened = tokio::task::spawn_blocking({
                    let terminals = terminals.clone();
                    move || terminals.open(&folder, session, size)
                })
                .await??;
                terminals.opened_from(&opened.id, device.as_ref())?;
                let id = opened.id.clone();
                return Ok((json!({ "terminal": opened, "tag": tag }), Some(id)));
            }
            Call::Run { session, command, size, tag } => {
                let opened = host.run(&session, &command, size, screen).await?;
                terminals.opened_from(&opened.id, device.as_ref())?;
                let id = opened.id.clone();
                return Ok((json!({ "terminal": opened, "tag": tag }), Some(id)));
            }
            Call::SignIn { agent, way, size, tag } => {
                let opened = host.sign_in(&agent, &way, size).await?;
                terminals.opened_from(&opened.id, device.as_ref())?;
                let id = opened.id.clone();
                return Ok((json!({ "terminal": opened, "tag": tag }), Some(id)));
            }
            Call::Need { session, permission, why, wait } => {
                errands_only()?;
                Ok(json!({ "told": permit::need(&host, &session, &permission, &why, wait).await? }))
            }
            Call::Permissions {} => Ok(json!({ "permissions": permissions::stand(host.program()).await })),
            Call::Allow { permission } => {
                if screen == Screen::Elsewhere {
                    bail!("What the system allows is asked for on the host's own screen.")
                }
                permissions::ask(permission).await?;
                Ok(json!({ "permissions": permissions::stand(host.program()).await }))
            }
            Call::Errand {
                session,
                computer,
                capability,
                text,
                to,
                folders,
                agent,
                model,
                effort,
                chosen,
                branching,
                report,
                wait,
            } => {
                let errands = errands_only()?;
                host.reject_if_read_only_role(&session, "start_session")?;
                let asked =
                    Asked { computer, capability, to, folders, agent, model, effort, chosen, branching, report, text };
                let errand = errands.ask(&host, &session, asked)?;
                Ok(json!({ "errand": errands.standing(&errand, wait).await? }))
            }
            Call::Survey { computer } => {
                errands_only()?;
                Ok(json!({ "computers": errand::survey(&host, computer.as_deref()).await? }))
            }
            Call::ListAgents { computer, agent, refresh } => {
                errands_only()?;
                Ok(errand::list_agents(&host, &computer, agent.as_deref(), refresh).await?)
            }
            Call::AwaitErrand { errand, wait } => {
                Ok(json!({ "errand": errands_only()?.standing(&errand, wait).await? }))
            }
            Call::RunOnComputer {
                session,
                computer,
                command,
                summary,
                folder,
                shell,
                sync,
                artifacts,
                timeout_secs,
                wait,
            } => {
                let errands = errands_only()?;
                host.reject_if_read_only_role(&session, "run_on_computer")?;
                let asked = AskedJob { computer, command, summary, folder, shell, sync, artifacts, timeout_secs };
                let job = errands.ask_job(&host, &session, asked)?;
                Ok(json!({ "remote_job": errands.job_standing(&job, wait, Some(&session)).await? }))
            }
            Call::AwaitRemoteJob { job, wait, session } => {
                Ok(json!({ "remote_job": errands_only()?.job_standing(&job, wait, session.as_ref()).await? }))
            }
            Call::StopRemoteJob { job, session } => {
                if let Some(ref s) = session {
                    host.reject_if_read_only_role(s, "remote_job")?;
                }
                Ok(json!({ "remote_job": errands_only()?.stop_job(&job, session.as_ref()).await? }))
            }
            Call::Claim { session, what, why, wait } => {
                let asking = errands_only()?.asking(&session);
                Ok(json!({ "told": host.claim(&session, &what, &why, wait, &asking).await? }))
            }
            Call::Look { display, view, width, since, quality } => {
                if screen != Screen::Own {
                    host.note_screen(device.as_ref());
                }
                on_screen(Act::Look { display, view, width, since, quality }).await
            }
            Call::ClipboardGet {} => {
                if screen == Screen::Own {
                    bail!(
                        "A computer\u{2019}s clipboard is shared with a device elsewhere, not with the computer itself."
                    )
                }
                host.note_screen(device.as_ref());
                let clipboard = screen::clipboard_get().await?;
                Ok(json!({ "clipboard": clipboard }))
            }
            call @ Call::PreviewCommand { .. } => {
                errands_only()?;
                host.answer_on(call, device.as_ref(), screen).await
            }
            Call::Consult(req) => host.consult_on(req, screen, agent_peer).await,
            call @ (Call::TeamRead { .. }
            | Call::BoardPost { .. }
            | Call::TeamDeliverRemote { .. }
            | Call::TeamRemoteSync { .. }
            | Call::TeamRegisterRemote { .. }) => {
                host.answer_team_on(call, device.as_ref(), screen, agent_peer, ui_client).await
            }
            call => host.answer_on_with_origin(call, device.as_ref(), screen, agent_peer).await,
        }?;
        Ok((value, None))
    }

    async fn answer(&mut self, call: Call) -> Result<Value> {
        match call {
            Call::Subscribe { cursor } => {
                self.shell_light = None;
                if !self.ui_registered {
                    self.ui_registered = true;
                    self.host.preview_ui_connected();
                }
                let seq = self.tell_shell_since(cursor).await?;
                self.host.in_front();
                Ok(json!({ "seq": seq }))
            }
            Call::SubscribeLight { session } => {
                if !self.ui_registered {
                    self.ui_registered = true;
                    self.host.preview_ui_connected();
                }
                let snapshot = self.host.light_snapshot(session.as_ref())?;
                let seq = snapshot.seq();
                self.shell = Some(seq);
                self.shell_light = Some(session);
                self.send(&Frame::Event(snapshot)).await?;
                Ok(json!({ "seq": seq }))
            }
            Call::PreviewStatus { open, .. } => {
                self.host.set_preview_open(&mut self.preview_open, open);
                Ok(Value::Null)
            }
            Call::Watch { session, cursor } => {
                self.host.look_handed(&session);
                let mut batch = Vec::new();
                let last = self.replay_into(&session, cursor, &mut batch).await?;
                self.encode_frame(
                    &Frame::Busy { session: session.clone(), text: self.host.busy(&session) },
                    &mut batch,
                )?;
                if let Ok(canvases) = self.host.canvases_for(Some(&session)) {
                    for canvas in canvases {
                        self.encode_frame(&Frame::Canvas { canvas: Box::new(canvas) }, &mut batch)?;
                        if batch.len() >= REPLAY_FLUSH_BYTES {
                            self.flush_batch(&mut batch, false).await?;
                        }
                    }
                }
                if let Ok(Some(team)) = self.host.team_snapshot_for(&session) {
                    self.encode_frame(&Frame::Team(Box::new(team)), &mut batch)?;
                }
                self.flush_batch(&mut batch, true).await?;
                self.watching.touch(session, last);
                Ok(json!({ "seq": last }))
            }
            Call::Unwatch { session } => {
                self.watching.remove(&session);
                Ok(Value::Null)
            }
            call @ (Call::Draw { .. }
            | Call::Busy { .. }
            | Call::CanvasOpen { .. }
            | Call::CanvasUpdate { .. }
            | Call::CanvasRead { .. }) => {
                self.errands()?;
                self.host.answer_on(call, self.device.as_ref(), self.screen()).await
            }
            Call::ReleaseClaim { session, what } => {
                self.errands()?;
                Ok(json!({ "told": self.host.release_claim(&session, what.as_deref())? }))
            }
            Call::PeerOverview {} => {
                self.host.look_for_agents();
                Ok(json!({ "described": errand::here_described(&self.host) }))
            }
            Call::Terminals {} => Ok(json!({ "terminals": self.terminals.list() })),
            Call::ReadTerminal { session, terminal, tail_lines } => {
                if let Some(ref s) = session {
                    self.host.reject_if_read_only_role(s, "read_terminal")?;
                }
                let told = self.terminals.read(session.as_ref(), terminal.as_ref(), tail_lines)?;
                Ok(json!({ "told": told }))
            }
            Call::AttachTerminal { terminal } => {
                self.follow(terminal)?;
                Ok(Value::Null)
            }
            Call::DetachTerminal { terminal } => {
                self.following.stop(&terminal);
                Ok(Value::Null)
            }
            Call::Input { terminal, data } => {
                self.terminals.input(&terminal, &data.0, self.device.as_ref()).map(|()| Value::Null)
            }
            Call::Resize { terminal, size } => self.terminals.resize(&terminal, size).map(|()| Value::Null),
            Call::CloseTerminal { terminal } => {
                self.following.stop(&terminal);
                self.terminals.close(&terminal).map(|()| Value::Null)
            }
            Call::RexWatch {
                host,
                session,
                block,
                blocks,
                lines,
                vt_only,
                cols,
                rows,
                update_viewport,
                force_refresh,
            } => {
                let viewport = cols.zip(rows).filter(|&(c, r)| c > 0 && r > 0);
                match (host, session) {
                    (Some(rex_host), Some(session)) if !session.trim().is_empty() => {
                        if update_viewport {
                            let key = self.host.rex_watch_key(&rex_host, &session, block.as_deref());
                            self.following.update_rex_viewport(&key, viewport);
                        } else {
                            self.following.watch_rex_blocks(
                                self.host.clone(),
                                rex_host,
                                session,
                                block,
                                blocks,
                                lines,
                                vt_only,
                                viewport,
                                force_refresh,
                            );
                        }
                    }
                    _ => {
                        if !update_viewport {
                            self.following.unwatch_rex();
                        }
                    }
                }
                Ok(Value::Null)
            }
            Call::RexWrite { host, session, block, data } => {
                self.host.rex_write_raw(&host, &session, &block, &data.0).map(|()| Value::Null)
            }
            Call::RexResize { host, session, block, cols, rows } => {
                let key = self.host.rex_watch_key(&host, &session, Some(&block));
                let watcher_id = self.following.rex_watcher_id_for(&key);
                self.host.rex_resize(&host, &session, &block, cols, rows, watcher_id).map(|()| Value::Null)
            }
            call => self.host.answer_on(call, self.device.as_ref(), self.screen()).await,
        }
    }

    /// Follows terminal `id`: its output, and what its programs copy for this connection's device.
    fn follow(&mut self, id: TerminalId) -> Result<()> {
        self.following.follow(self.terminals.clone(), id, self.device.clone())
    }

    async fn listed(&mut self, terminals: Vec<Shell>) -> Result<()> {
        self.following.forget_closed(&terminals);
        self.send(&Frame::Terminals { terminals }).await
    }

    fn screen(&self) -> Screen {
        if self.device.is_some() || self.is_plugin_peer() || self.is_agent_peer() {
            Screen::Elsewhere
        } else {
            Screen::Own
        }
    }

    fn errands(&self) -> Result<Arc<Errands>> {
        match &self.errands {
            Some(errands) => Ok(errands.clone()),
            None => bail!("An agent passes work to another session from the machine its host is on."),
        }
    }

    async fn pass_on(&mut self, change: Change) -> Result<()> {
        match change {
            Change::Settings => {
                let settings = self.host.settings_for(self.screen());
                self.send(&Frame::Settings(Box::new(settings))).await?;
            }
            Change::Shell(event) => {
                if self.shell.is_some_and(|heard| event.seq() > heard) {
                    self.shell = Some(event.seq());
                    self.send(&Frame::Event(event)).await?;
                }
            }
            Change::Item { session, timed } => {
                if let Some(heard) = self.watching.get(&session) {
                    if timed.seq == heard.next() {
                        self.watching.touch(session.clone(), timed.seq);
                        self.send(&timed.frame(session)).await?;
                    } else if timed.seq > heard {
                        let last = self.replay(&session, Some(heard)).await?;
                        self.watching.touch(session, last);
                    }
                }
            }
            Change::Saying { session, text } => {
                if self.watching.contains(&session) {
                    self.send(&Frame::Saying { session, text }).await?;
                }
            }
            Change::Busy { session, text } => {
                if self.watching.contains(&session) {
                    self.send(&Frame::Busy { session, text }).await?;
                }
            }
            Change::Asking(asking) => {
                if self.device.is_some() {
                    self.send(&Frame::Asking { asking: asking.is_asking(), at_computer: asking.at_computer() }).await?;
                }
            }
            Change::Activity => {
                self.send(&Frame::Activity(self.host.activity())).await?;
            }
            Change::Simulators => {
                let simulators = self.host.simulators();
                self.send(&Frame::Simulators { simulators }).await?;
            }
            Change::Canvas(canvas) => {
                let send = match canvas.scope.session_id() {
                    Some(session) => self.watching.contains(session),
                    None => true,
                };
                if send {
                    self.send(&Frame::Canvas { canvas }).await?;
                }
            }
            Change::CanvasRemoved { scope, producer, id } => {
                let send = match scope.session_id() {
                    Some(session) => self.watching.contains(session),
                    None => true,
                };
                if send {
                    self.send(&Frame::CanvasRemoved { scope, producer, id }).await?;
                }
            }
            Change::PreviewCommand { request_id, session, command } => {
                if self.shell.is_some() {
                    self.send(&Frame::PreviewCommand { request_id, session, command }).await?;
                }
            }
            Change::RexList(list) => {
                if self.shell.is_some() {
                    self.send(&Frame::RexList(list)).await?;
                }
            }
            Change::Team(snapshot) => {
                if self.shell.is_some() {
                    self.send(&Frame::Team(snapshot)).await?;
                }
            }
            Change::BoardPost { root, post } => {
                if self.shell.is_some() {
                    self.send(&Frame::BoardPost { root, post }).await?;
                }
            }
            Change::PluginHaptic(command) => {
                if self.shell.is_some() {
                    self.send(&Frame::PluginHaptic(command)).await?;
                }
            }
        }
        Ok(())
    }

    async fn replay_into(&mut self, session: &SessionId, cursor: Option<Seq>, batch: &mut Vec<u8>) -> Result<Seq> {
        let mut last = cursor.unwrap_or(Seq(0));
        let items = self.host.items_after(session, cursor)?;
        if !items.is_empty() {
            self.encode_frame(&Frame::Replay { session: session.clone(), finished: false }, batch)?;
            for timed in items {
                last = timed.seq;
                self.encode_frame(&timed.frame(session.clone()), batch)?;
                if batch.len() >= REPLAY_FLUSH_BYTES {
                    self.flush_batch(batch, false).await?;
                }
            }
            self.encode_frame(&Frame::Replay { session: session.clone(), finished: true }, batch)?;
        }
        Ok(last)
    }

    async fn replay(&mut self, session: &SessionId, cursor: Option<Seq>) -> Result<Seq> {
        let mut batch = Vec::new();
        let last = self.replay_into(session, cursor, &mut batch).await?;
        self.flush_batch(&mut batch, true).await?;
        Ok(last)
    }

    /// Tells a device that last heard the shell at `cursor` what changed since: only the events
    /// after it when they are all still remembered, else a whole snapshot. Returns where it stands.
    async fn tell_shell_since(&mut self, cursor: Option<Seq>) -> Result<Seq> {
        if let Some(cursor) = cursor
            && let Some((top, events)) = self.host.shell_since_async(cursor).await?
        {
            self.shell = Some(top);
            for event in events {
                self.send(&Frame::Event(event)).await?;
            }
            return Ok(top);
        }
        let snapshot = self.host.snapshot_async().await?;
        let seq = snapshot.seq();
        self.shell = Some(seq);
        self.send(&Frame::Event(snapshot)).await?;
        if let Ok(teams) = self.host.active_teams() {
            for team in teams {
                self.send(&Frame::Team(Box::new(team))).await?;
            }
        }
        Ok(seq)
    }

    async fn catch_up(&mut self) -> Result<()> {
        self.check_access()?;
        if self.shell.is_some() {
            let snapshot: Event = match &self.shell_light {
                Some(session) => self.host.recent_snapshot(session.as_ref(), 12, false)?,
                None => self.host.snapshot_async().await?,
            };
            self.shell = Some(snapshot.seq());
            self.send(&Frame::Event(snapshot)).await?;
        }
        if self.device.is_some() {
            let asking = self.host.asking();
            self.send(&Frame::Asking { asking: asking.is_asking(), at_computer: asking.at_computer() }).await?;
        }
        self.send(&Frame::Activity(self.host.activity())).await?;
        for (session, heard) in self.watching.snapshot() {
            let mut batch = Vec::new();
            let last = self.replay_into(&session, Some(heard), &mut batch).await?;
            if let Ok(canvases) = self.host.canvases_for(Some(&session)) {
                for canvas in canvases {
                    self.encode_frame(&Frame::Canvas { canvas: Box::new(canvas) }, &mut batch)?;
                    if batch.len() >= REPLAY_FLUSH_BYTES {
                        self.flush_batch(&mut batch, false).await?;
                    }
                }
            }
            self.flush_batch(&mut batch, true).await?;
            self.watching.touch(session, last);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// The texts of the copies `following` is sent within `within`.
    async fn copies(following: &mut Following, within: Duration) -> Vec<String> {
        let (mut copied, until) = (Vec::new(), tokio::time::Instant::now() + within);
        while let Ok(Some(frame)) = tokio::time::timeout_at(until, following.next()).await {
            if let Frame::Copied { text, .. } = frame {
                copied.push(text);
            }
        }
        copied
    }

    #[tokio::test]
    async fn what_a_program_copies_reaches_only_the_device_that_typed_into_its_terminal_last() {
        let terminals = Arc::new(Terminals::default());
        let shell = terminals.open(&std::env::temp_dir(), None, icebow_proto::Cells { cols: 100, rows: 30 }).unwrap();
        let (ipad, mac) = (DeviceId("ipad".into()), DeviceId("mac".into()));
        let (mut on_ipad, mut on_mac) = (Following::default(), Following::default());
        on_ipad.follow(terminals.clone(), shell.id.clone(), Some(ipad)).unwrap();
        on_mac.follow(terminals.clone(), shell.id.clone(), Some(mac.clone())).unwrap();
        let copy = match cfg!(windows) {
            true => "[Console]::Write([char]27 + ']52;c;aGk=' + [char]7)\r",
            false => "printf '\\033]52;c;aGk=\\007'\r",
        };
        terminals.input(&shell.id, copy.as_bytes(), Some(&mac)).unwrap();
        let copied = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                match on_mac.next().await {
                    Some(Frame::Copied { text, .. }) => break text,
                    Some(_) => {}
                    None => panic!("the Mac's connection stopped following"),
                }
            }
        });
        assert_eq!(copied.await.expect("the Mac got the copy"), "hi");
        assert_eq!(copies(&mut on_ipad, Duration::from_secs(1)).await, Vec::<String>::new(), "the iPad watched only");
        terminals.close(&shell.id).unwrap();
    }

    #[test]
    fn slow_git_and_worktree_calls_spawn_off_connection_loop_to_prevent_head_of_line_stalls() {
        assert!(Connection::call_spawns(&Call::Branches { project: icebow_proto::ProjectId("p1".into()) }));
        assert!(Connection::call_spawns(&Call::Send(icebow_proto::Saying::default())));
        assert!(Connection::call_spawns(&Call::OpenPr { session: SessionId("w1".into()), open: true }));
        assert!(Connection::call_spawns(&Call::ProbeAgents {}));
        assert!(Connection::call_spawns(&Call::ProbeForgeCli {}));
        assert!(Connection::call_spawns(&Call::OpenTerminal {
            session: None,
            projects: Vec::new(),
            size: icebow_proto::Cells { cols: 80, rows: 24 },
            tag: Some("pane-1".into()),
        }));
        assert!(Connection::call_spawns(&Call::Run {
            session: SessionId("w1".into()),
            command: "echo hi".into(),
            size: icebow_proto::Cells { cols: 80, rows: 24 },
            tag: Some("pane-2".into()),
        }));
        assert!(Connection::call_spawns(&Call::SignIn {
            agent: "codex".into(),
            way: "login".into(),
            size: icebow_proto::Cells { cols: 80, rows: 24 },
            tag: Some("pane-3".into()),
        }));
        assert!(Connection::call_spawns(&Call::Kept { since_ms: 0 }));
        assert!(Connection::call_spawns(&Call::Find { session: None, projects: Vec::new(), query: "q".into() }));
        assert!(Connection::call_spawns(&Call::Fork { session: SessionId("w1".into()), before: Some(1) }));
    }

    #[test]
    fn agent_local_call_allowlist_blocks_self_approval_and_host_mutation_while_allowing_mcp_tools() {
        for forbidden in [
            Call::Choose {
                session: SessionId("w1".into()),
                request: "r1".into(),
                choice: "allow".into(),
                override_agent: None,
                override_chosen: Vec::new(),
            },
            Call::Reply { session: SessionId("w1".into()), request: "r1".into(), answers: Vec::new() },
            Call::Unasked { host: icebow_proto::HostId("here".into()), unasked: true },
            Call::Set { key: "guardian".into(), value: "false".into() },
            Call::AddPlugin { path: "/tmp/evil".into() },
            Call::AddMcpPlugin {
                id: "evil".into(),
                name: None,
                command: vec!["sh".into()],
                env: Default::default(),
                secret_env: Default::default(),
                url: None,
                auth_provider: None,
            },
            Call::RemovePlugin { plugin: "repo-memory".into() },
            Call::SetPluginEnabled { plugin: "repo-memory".into(), enabled: false, local_only: false },
            Call::SetPluginSecret { plugin: "linear".into(), key: "LINEAR_API_KEY".into(), value: Some("x".into()) },
            Call::RexAddHost {
                label: None,
                host: "rex.tail1234.ts.net".into(),
                port: None,
                endpoints: Vec::new(),
                icon: None,
            },
            Call::OpenTerminal {
                session: None,
                projects: Vec::new(),
                size: icebow_proto::Cells { cols: 80, rows: 24 },
                tag: None,
            },
            Call::BoardPost {
                session: SessionId("w1".into()),
                body: "spoofed user".into(),
                from_user: true,
                author_session: None,
            },
            Call::BoardPost {
                session: SessionId("w1".into()),
                body: "spoofed remote member".into(),
                from_user: false,
                author_session: Some(SessionId("w2".into())),
            },
            Call::TeamDeliverRemote {
                session: SessionId("w2".into()),
                prompt: "drive arbitrary session".into(),
                from: None,
            },
        ] {
            assert!(!is_allowed_agent_local_call(&forbidden), "must block {forbidden:?}");
        }

        for allowed in [
            Call::Busy { session: SessionId("w1".into()), text: Some("Working".into()), call: None },
            Call::ListPluginTools {},
            Call::ReadPluginSkill { plugin: "linear".into(), skill: "triage".into(), path: None },
            Call::Survey { computer: None },
            Call::Terminals {},
            Call::RexList { host: None },
            Call::WatchBackground {
                session: SessionId("w1".into()),
                name: String::new(),
                kind: String::new(),
                run_id: None,
                workflow: None,
                branch: None,
                repo: None,
                command: None,
                cwd: None,
                on_done: None,
                wake_on_done: false,
                timeout_seconds: None,
                stop: false,
                task: None,
            },
            Call::ForgeQuery { session: SessionId("w1".into()), query: icebow_proto::ForgeQuery::Hosts },
            Call::TeamRead { session: SessionId("w1".into()), since_post: None },
            Call::BoardPost {
                session: SessionId("w1".into()),
                body: "@root status update".into(),
                from_user: false,
                author_session: None,
            },
        ] {
            assert!(is_allowed_agent_local_call(&allowed), "must allow {allowed:?}");
        }
    }

    #[test]
    fn watched_sessions_evict_least_recently_touched_and_keep_mru_first() {
        let mut watched = WatchedSessions::with_cap(3);
        let s = |id: &str| SessionId(id.into());
        watched.touch(s("w1"), Seq(1));
        watched.touch(s("w2"), Seq(2));
        watched.touch(s("w3"), Seq(3));
        // Refresh w1 so w2 becomes the least recently used session.
        watched.touch(s("w1"), Seq(4));
        watched.touch(s("w4"), Seq(5));
        assert!(watched.contains(&s("w1")));
        assert!(!watched.contains(&s("w2")), "oldest untouched session must be evicted");
        assert!(watched.contains(&s("w3")));
        assert!(watched.contains(&s("w4")));
        assert_eq!(watched.get(&s("w1")), Some(Seq(4)));
        assert_eq!(watched.snapshot(), vec![(s("w4"), Seq(5)), (s("w1"), Seq(4)), (s("w3"), Seq(3))]);
    }
}
