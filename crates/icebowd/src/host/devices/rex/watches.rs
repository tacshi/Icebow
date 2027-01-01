//! Rex terminal pane OSC 7501 status watches, inline wait / async session auto-wake, and
//! deduplicated blocked-pane encrypted phone push notifications.

use std::{
    collections::HashSet,
    sync::{Arc, Weak, atomic::Ordering},
    time::{Duration, Instant},
};

use icebow_proto::{RexSessionInfo, Saying, SessionId};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{
    REX_BLOCKED_PUSH_COOLDOWN, REX_WAKE_WINDOW, REX_WATCH_QUIET, REX_WATCH_TAIL_LINES, REX_WATCH_TTL, RexBlockKey,
    RexBridge,
    client::{BlockEventCallback, RexBlockEvent, RexBlockEventKind, RexClient},
    config::tail_lines,
    query::{fetch_terminal_meta, select_program_status},
};
use crate::host::shared::Tallied;

const REX_AUTH_SIGNING_IN_MAX_POLLS: usize = 20;

pub(super) struct PendingBlockedPush {
    token: u64,
    state: String,
    sig: String,
    abort: tokio::task::AbortHandle,
}

#[derive(Debug, Clone)]
pub(super) struct RexWatchOutcome {
    status: String,
    output: String,
}

impl RexWatchOutcome {
    #[cfg(test)]
    pub(super) fn status(&self) -> &str {
        &self.status
    }
}

pub(super) struct BlockWatch {
    watch_id: u64,
    icebow_session: Option<SessionId>,
    host_label: String,
    session_label: String,
    block_label: String,
    created_at: tokio::time::Instant,
    saw_working: bool,
    /// The connection went since, so what the pane did meanwhile was not heard.
    missed: bool,
    /// Suppresses premature parent `Done` phone pushes while Icebow is waiting on this Rex pane.
    _errand: Option<Tallied>,
    /// Synchronous inline waiter from `message_rex` / `start_rex` (`seconds > 0`).
    waiter: Option<oneshot::Sender<RexWatchOutcome>>,
    /// Whether to asynchronously wake `icebow_session` if no synchronous waiter consumes the event.
    wake_on_done: bool,
}

#[derive(Debug, Clone)]
struct WatchContext {
    icebow_session: Option<SessionId>,
    session_label: String,
    block_label: String,
    /// True when an Icebow session is actively waiting on / auto-waking from this pane's
    /// completion (`waiter.is_some()` or `wake_on_done && icebow_session.is_some()`).
    consumes_completion: bool,
}

struct WaitedRexWatch {
    completed: bool,
    waiting: bool,
    watching_status: bool,
    status: Option<String>,
    output: Option<String>,
}

impl WaitedRexWatch {
    fn apply_to(self, out: &mut Value) {
        out["watching_status"] = json!(self.watching_status);
        out["completed"] = json!(self.completed);
        out["waiting"] = json!(self.waiting);
        if let Some(status) = self.status {
            out["status"] = json!(status);
        }
        if let Some(output) = self.output {
            out["output"] = json!(output);
        }
    }
}

impl RexBridge {
    #[cfg(test)]
    pub(super) fn set_blocked_push_timing(&self, hold: Duration, auth_poll: Duration) {
        self.blocked_push_hold_ms.store(hold.as_millis() as u64, Ordering::Relaxed);
        self.auth_signing_in_poll_ms.store(auth_poll.as_millis() as u64, Ordering::Relaxed);
    }

    pub(super) fn clear_watches_for_host(&self, host_id: &str) {
        self.watches.lock().unwrap_or_else(|e| e.into_inner()).retain(|(h, _, _), _| h != host_id);
        self.drop_pending_blocked(host_id);
    }

    /// Notes that nothing is heard of the panes of a server until it is connected again and
    /// [`Self::sync_blocked_from_sessions`] tells how they stand.
    pub(super) fn miss_watches_for_host(&self, host_id: &str) {
        for ((h, _, _), watch) in self.watches.lock().unwrap_or_else(|e| e.into_inner()).iter_mut() {
            watch.missed |= h == host_id;
        }
        self.drop_pending_blocked(host_id);
    }

    fn drop_pending_blocked(&self, host_id: &str) {
        let mut pending = self.blocked_pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|(h, _, _), entry| {
            if h == host_id {
                entry.abort.abort();
                false
            } else {
                true
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn arm_block_watch(
        self: &Arc<Self>,
        host_id: String,
        host_label: String,
        session_id: String,
        session_label: String,
        block_id: String,
        block_label: String,
        icebow_session: Option<SessionId>,
        wake_on_done: bool,
        waiter: Option<oneshot::Sender<RexWatchOutcome>>,
    ) -> u64 {
        let now = tokio::time::Instant::now();
        let watch_id = self.watch_seq.fetch_add(1, Ordering::Relaxed);
        let errand = icebow_session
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
                    icebow_session,
                    host_label,
                    session_label,
                    block_label,
                    created_at: now,
                    saw_working: false,
                    missed: false,
                    _errand: errand,
                    waiter,
                    wake_on_done,
                },
            );
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let bridge = Arc::downgrade(self);
            handle.spawn(async move {
                tokio::time::sleep(REX_WATCH_QUIET).await;
                // A session that waits for a pane for long is told of its own turns again.
                if !bridge.upgrade().is_some_and(|bridge| bridge.quit_holding_back(&key, watch_id)) {
                    return;
                }
                tokio::time::sleep(REX_WATCH_TTL - REX_WATCH_QUIET).await;
                if let Some(bridge) = bridge.upgrade() {
                    bridge.disarm_block_watch(&key, watch_id);
                }
            });
        }
        watch_id
    }

    /// Lets the notices of the session that waits for a pane go out, and returns whether it still waits.
    fn quit_holding_back(&self, key: &RexBlockKey, watch_id: u64) -> bool {
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        let watch = watches.get_mut(key).filter(|watch| watch.watch_id == watch_id);
        watch.is_some_and(|watch| {
            watch._errand = None;
            true
        })
    }

    pub(super) fn disarm_block_watch(&self, key: &(String, String, String), watch_id: u64) {
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        if watches.get(key).is_some_and(|w| w.watch_id == watch_id) {
            watches.remove(key);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn await_block_watch_into(
        &self,
        client: &RexClient,
        key: &(String, String, String),
        watch_id: u64,
        waiter_rx: oneshot::Receiver<RexWatchOutcome>,
        wait_secs: u64,
        keep_async_watch: bool,
        out: &mut Value,
    ) {
        let waited = match tokio::time::timeout(Duration::from_secs(wait_secs), waiter_rx).await {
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
                let meta = fetch_terminal_meta(client, &key.1, &key.2).await;
                let output = fetch_watch_tail(client, &key.1, &key.2).await;
                WaitedRexWatch {
                    completed: false,
                    waiting: true,
                    watching_status: still_watching,
                    status: meta.program_state.or_else(|| Some("running".to_owned())),
                    output: (!output.is_empty()).then_some(output),
                }
            }
        };
        waited.apply_to(out);
    }

    pub(super) fn make_block_event_handler(self: &Arc<Self>, host_id: String) -> BlockEventCallback {
        let this = self.clone();
        Arc::new(move |ev: RexBlockEvent| {
            this.handle_block_event(&host_id, ev);
        })
    }

    pub(super) fn handle_block_event(self: &Arc<Self>, host_id: &str, ev: RexBlockEvent) {
        let now = Instant::now();
        let key = (host_id.to_owned(), ev.session_id.clone(), ev.block_id.clone());
        let _ = self.pane_events.send(key.clone());

        if matches!(ev.kind, RexBlockEventKind::Activity) {
            return;
        }

        // Check for a watched Icebow session before consuming the watch so blocked-pane phone
        // pushes can deep-link into the originating Icebow session when one exists.
        let watch_snapshot = {
            let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
            watches.retain(|_, w| w.created_at.elapsed() < REX_WATCH_TTL);
            watches.get(&key).map(|w| WatchContext {
                icebow_session: w.icebow_session.clone(),
                session_label: w.session_label.clone(),
                block_label: w.block_label.clone(),
                consumes_completion: w.waiter.is_some() || (w.wake_on_done && w.icebow_session.is_some()),
            })
        };

        self.handle_status_transition(host_id, &ev, watch_snapshot.as_ref(), now);
        self.settle_watch(key, ev);
    }

    /// Ends the watch of the pane `ev` tells of when its program finished, blocked or exited, and
    /// tells who waits for it.
    fn settle_watch(self: &Arc<Self>, key: RexBlockKey, ev: RexBlockEvent) {
        let triggered: Option<(BlockWatch, String)> = {
            let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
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
                        if state == "blocked"
                            && icebow_proto::notice::is_rex_transient_auth_progress(
                                kind.as_deref(),
                                detail.as_deref(),
                                None,
                            )
                        {
                            None
                        } else {
                            let mut desc = state.clone();
                            if let Some(k) = kind {
                                desc.push_str(&format!(" ({k})"));
                            }
                            if let Some(d) = detail {
                                desc.push_str(&format!(": {d}"));
                            }
                            watches.remove(&key).map(|w| (w, desc))
                        }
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
        handle.spawn(async move {
            let host_id = key.0.clone();
            let client = bridge.client_for_host(&host_id);
            let tail = match client {
                Some(ref client) => fetch_watch_tail(client, &ev.session_id, &ev.block_id).await,
                None => String::new(),
            };

            if let RexBlockEventKind::ProgramStatus { state, kind, detail } = &ev.kind
                && state == "blocked"
                && !tail.is_empty()
                && icebow_proto::notice::is_rex_transient_auth_progress(kind.as_deref(), detail.as_deref(), Some(&tail))
            {
                let mut watches = bridge.watches.lock().unwrap_or_else(|e| e.into_inner());
                watches.entry(key).or_insert(watch);
                return;
            }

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
            let Some(icebow_session) = watch.icebow_session else {
                return;
            };
            let Some(send_session) = bridge.session_sender.get() else {
                return;
            };
            // The session was promised this, so it waits for its turn.
            while bridge.check_wake_budget(&host_id).is_err() {
                tokio::time::sleep(REX_WAKE_WINDOW / 4).await;
            }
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
            let said = Saying { session: Some(icebow_session), text: body, ..Saying::default() };
            let _ = send_session(&said, &format!("rex:{host_id}"));
        });
    }

    pub(super) fn sync_blocked_from_sessions(self: &Arc<Self>, host_id: &str, sessions: &[RexSessionInfo]) {
        let mut live_blocked = HashSet::new();
        for sess in sessions {
            for blk in &sess.blocks {
                if blk.program_state.as_deref() == Some("blocked") {
                    live_blocked.insert((sess.session_id.clone(), blk.block_id.clone()));
                }
            }
        }
        self.replace_blocked_blocks(host_id, live_blocked, sessions.len());
        self.catch_up_watches(host_id, sessions);
    }

    /// Settles the watches of panes that changed while their server was out of reach.
    fn catch_up_watches(self: &Arc<Self>, host_id: &str, sessions: &[RexSessionInfo]) {
        let mut stands = Vec::new();
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        watches.retain(|_, watch| watch.created_at.elapsed() < REX_WATCH_TTL);
        for (key, watch) in watches.iter_mut() {
            if key.0 != host_id || !watch.missed {
                continue;
            }
            let session = sessions.iter().find(|session| session.session_id == key.1);
            if session.is_some_and(|session| session.blocks.is_empty()) {
                // Its panes could not be listed: the next list tells.
                continue;
            }
            watch.missed = false;
            // A program that rests now has worked meanwhile on what it was asked.
            watch.saw_working = true;
            let block = session.and_then(|session| session.blocks.iter().find(|block| block.block_id == key.2));
            let kind = match block {
                None => RexBlockEventKind::ChildExited { exit_code: None },
                Some(block) => RexBlockEventKind::ProgramStatus {
                    state: block.program_state.clone().unwrap_or_default(),
                    kind: block.program_kind.clone(),
                    detail: block.program_detail.clone(),
                },
            };
            stands.push((key.clone(), kind));
        }
        drop(watches);
        for (key, kind) in stands {
            let ev = RexBlockEvent { session_id: key.1.clone(), block_id: key.2.clone(), kind };
            self.settle_watch(key, ev);
        }
    }

    fn cancel_pending_blocked(&self, key: &RexBlockKey) {
        if let Some(entry) = self.blocked_pending.lock().unwrap_or_else(|e| e.into_inner()).remove(key) {
            entry.abort.abort();
        }
    }

    fn is_pending_blocked_current(&self, key: &RexBlockKey, token: u64) -> bool {
        self.blocked_pending.lock().unwrap_or_else(|e| e.into_inner()).get(key).is_some_and(|e| e.token == token)
    }

    fn finish_pending_blocked(&self, key: &RexBlockKey, token: u64) -> bool {
        let mut pending = self.blocked_pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.get(key).is_some_and(|e| e.token == token) {
            pending.remove(key);
            true
        } else {
            false
        }
    }

    /// Tracks currently blocked Rex blocks per host and schedules settled, deduplicated phone
    /// push notifications when any Rex pane enters OSC 7501 `blocked` (`permission`, `question`,
    /// `auth`), `done` (agent turn finished), or `error` state.
    ///
    /// Holds notifications briefly so sub-second flickers cancel cleanly when the pane returns to
    /// `idle`/`working`, suppresses `kind=auth` while the terminal is actively rendering an
    /// automatic background sign-in spinner (such as `agy`'s `⣿ Signing in...`), and skips
    /// `done`/`error` pushes when an active Icebow `BlockWatch` is already waking its parent
    /// session for that completion.
    fn handle_status_transition(
        self: &Arc<Self>,
        host_id: &str,
        ev: &RexBlockEvent,
        watch: Option<&WatchContext>,
        now: Instant,
    ) {
        let key = (host_id.to_owned(), ev.session_id.clone(), ev.block_id.clone());
        let (target_state, kind, detail) = match &ev.kind {
            RexBlockEventKind::ProgramStatus { state, kind, detail }
                if matches!(state.as_str(), "blocked" | "done" | "error") =>
            {
                (state.clone(), kind.clone(), detail.clone())
            }
            _ => {
                self.cancel_pending_blocked(&key);
                self.blocked_pushed.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                self.set_blocked_block(host_id, ev.session_id.clone(), ev.block_id.clone(), false);
                return;
            }
        };

        let is_blocked = target_state == "blocked";
        if !is_blocked {
            self.set_blocked_block(host_id, ev.session_id.clone(), ev.block_id.clone(), false);
            if watch.is_some_and(|w| w.consumes_completion) {
                self.cancel_pending_blocked(&key);
                return;
            }
        }

        let is_auth_like = is_blocked && kind.as_deref().is_some_and(|k| k.trim().eq_ignore_ascii_case("auth"));
        if is_auth_like && let Some(soon) = self.prompt_soon.get() {
            soon.notify_one();
        }
        let has_live_client = self.client_for_host(host_id).is_some();
        let defer_badge = is_blocked
            && (icebow_proto::notice::is_rex_transient_auth_progress(kind.as_deref(), detail.as_deref(), None)
                || (is_auth_like && has_live_client));
        if is_blocked && !defer_badge {
            self.set_blocked_block(host_id, ev.session_id.clone(), ev.block_id.clone(), true);
        }

        let host_cfg = self.find_host(host_id).filter(|c| c.enabled);
        let want_push =
            host_cfg.as_ref().is_some_and(|c| c.notify_blocked) && self.pushes.get().and_then(Weak::upgrade).is_some();
        if !want_push && !defer_badge {
            if !is_blocked {
                self.cancel_pending_blocked(&key);
            }
            return;
        }

        let sig = format!("{target_state}|{}|{}", kind.as_deref().unwrap_or(""), detail.as_deref().unwrap_or(""));
        if want_push && !defer_badge {
            let pushed = self.blocked_pushed.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((last_at, last_state, last_sig)) = pushed.get(&key)
                && *last_state == target_state
                && (!is_blocked || *last_sig == sig || now.duration_since(*last_at) < REX_BLOCKED_PUSH_COOLDOWN)
            {
                return;
            }
        }

        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };

        let mut pending = self.blocked_pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.get(&key).is_some_and(|p| p.state == target_state && (!is_blocked || p.sig == sig)) {
            return;
        }
        let token = self.blocked_seq.fetch_add(1, Ordering::Relaxed);
        let linked_session = watch.and_then(|w| w.icebow_session.clone());
        let known_sess_label = watch.map(|w| w.session_label.clone()).filter(|s| !s.is_empty());
        let known_blk_label = watch.map(|w| w.block_label.clone()).filter(|s| !s.is_empty());
        let session_id = ev.session_id.clone();
        let block_id = ev.block_id.clone();
        let host_id_owned = host_id.to_owned();
        let bridge = self.clone();
        let task_key = key.clone();
        let task_state = target_state.clone();

        let join = handle.spawn(async move {
            let hold = Duration::from_millis(bridge.blocked_push_hold_ms.load(Ordering::Relaxed));
            if !hold.is_zero() {
                tokio::time::sleep(hold).await;
            }

            let mut effective_kind = kind;
            let mut effective_detail = detail;
            let mut screen_content: Option<String> = None;

            let max_attempts = if is_blocked { REX_AUTH_SIGNING_IN_MAX_POLLS } else { 0 };
            for attempt in 0..=max_attempts {
                if !bridge.is_pending_blocked_current(&task_key, token) {
                    return;
                }
                screen_content = None;
                if let Some(client) = bridge.client_for_host(&host_id_owned) {
                    let quick = Duration::from_secs(2);
                    if let Ok(status_val) = client
                        .call(
                            "com.superlogical.terminal.program_status",
                            json!({ "session_id": session_id, "block_id": block_id, "args": {} }),
                            quick,
                        )
                        .await
                        && let Some(records) = status_val["records"].as_array()
                    {
                        let (live_state, live_kind, live_detail) = select_program_status(records);
                        if live_state.as_deref().is_none_or(|s| !s.eq_ignore_ascii_case(&task_state)) {
                            bridge.finish_pending_blocked(&task_key, token);
                            if is_blocked {
                                bridge.set_blocked_block(&host_id_owned, session_id.clone(), block_id.clone(), false);
                            }
                            return;
                        }
                        if live_kind.is_some() {
                            effective_kind = live_kind;
                        }
                        if live_detail.is_some() {
                            effective_detail = live_detail;
                        }
                    }

                    let need_screen = is_blocked
                        && (effective_detail.as_deref().is_none_or(|d| d.trim().is_empty())
                            || effective_kind
                                .as_deref()
                                .is_none_or(|k| k.trim().is_empty() || k.trim().eq_ignore_ascii_case("auth")));
                    if need_screen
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
                        screen_content = Some(content.to_owned());
                    }
                }

                if !bridge.is_pending_blocked_current(&task_key, token) {
                    return;
                }

                if is_blocked
                    && icebow_proto::notice::is_rex_transient_auth_progress(
                        effective_kind.as_deref(),
                        effective_detail.as_deref(),
                        screen_content.as_deref(),
                    )
                {
                    bridge.set_blocked_block(&host_id_owned, session_id.clone(), block_id.clone(), false);
                    if attempt >= REX_AUTH_SIGNING_IN_MAX_POLLS {
                        bridge.finish_pending_blocked(&task_key, token);
                        return;
                    }
                    let base_ms = bridge.auth_signing_in_poll_ms.load(Ordering::Relaxed);
                    let wait_ms = if attempt < 8 { base_ms } else { base_ms.saturating_mul(2) };
                    if wait_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    }
                    continue;
                }

                break;
            }

            if !bridge.finish_pending_blocked(&task_key, token) {
                return;
            }

            if is_blocked {
                bridge.set_blocked_block(&host_id_owned, session_id.clone(), block_id.clone(), true);
                let _ = bridge.pane_events.send(task_key.clone());
            }

            let Some(cfg) = bridge.find_host(&host_id_owned).filter(|c| c.enabled && c.notify_blocked) else {
                return;
            };
            let Some(pushes) = bridge.pushes.get().and_then(Weak::upgrade) else {
                return;
            };

            let final_sig = format!(
                "{task_state}|{}|{}",
                effective_kind.as_deref().unwrap_or(""),
                effective_detail.as_deref().unwrap_or("")
            );
            let push_now = Instant::now();
            {
                let mut pushed = bridge.blocked_pushed.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((last_at, last_state, last_sig)) = pushed.get(&task_key)
                    && *last_state == task_state
                    && (!is_blocked
                        || *last_sig == final_sig
                        || push_now.duration_since(*last_at) < REX_BLOCKED_PUSH_COOLDOWN)
                {
                    return;
                }
                pushed.insert(task_key, (push_now, task_state.clone(), final_sig));
            }

            let mut session_label = known_sess_label;
            let mut block_label = known_blk_label;
            if let Some(client) = bridge.client_for_host(&host_id_owned) {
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
            }

            let notice = match task_state.as_str() {
                "done" => icebow_proto::notice::rex_done(
                    &cfg.label,
                    session_label.as_deref(),
                    block_label.as_deref(),
                    effective_detail.as_deref(),
                ),
                "error" => icebow_proto::notice::rex_error(
                    &cfg.label,
                    session_label.as_deref(),
                    block_label.as_deref(),
                    effective_detail.as_deref(),
                ),
                _ => {
                    let snippet = if effective_detail.as_deref().is_none_or(|d| d.trim().is_empty()) {
                        screen_content.as_deref().and_then(last_meaningful_line)
                    } else {
                        None
                    };
                    icebow_proto::notice::rex_blocked(
                        &cfg.label,
                        session_label.as_deref(),
                        block_label.as_deref(),
                        effective_kind.as_deref(),
                        effective_detail.as_deref(),
                        snippet.as_deref(),
                    )
                }
            };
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

        if let Some(prev) =
            pending.insert(key, PendingBlockedPush { token, state: target_state, sig, abort: join.abort_handle() })
        {
            prev.abort.abort();
        }
    }
}

pub(super) fn last_meaningful_line(content: &str) -> Option<String> {
    content
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && line.chars().any(|c| c.is_alphanumeric()))
        .map(ToOwned::to_owned)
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use futures_util::{SinkExt, StreamExt};
    use icebow_proto::RexHostState;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::{
            Message,
            handshake::server::{Request, Response},
            http::header::{HeaderValue, SEC_WEBSOCKET_PROTOCOL},
        },
    };

    use super::*;
    use crate::host::{
        devices::{
            Pairing, Pushes,
            rex::{
                REX_CLIENT_LABEL,
                client::{PerformHandler, REX_CONTROL_PROTOCOL, RexPerformReply},
                transport::RexDataTarget,
            },
        },
        shared::Shared,
    };

    type Woken = Arc<Mutex<Vec<String>>>;

    /// A bridge with one Rex server it is connected to, and the messages its sessions are woken with.
    fn bridged(name: &str) -> (std::path::PathBuf, Arc<Pushes>, Arc<RexBridge>, String, Woken) {
        let home = std::env::temp_dir().join(format!("icebow-rex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let pairing = Pairing::new(shared.clone());
        let pushes = Pushes::new(shared.clone(), None);
        let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
        rex.attach_pushes(&pushes);
        let woken = Woken::default();
        let heard = woken.clone();
        rex.attach_session_sender(Arc::new(move |said, _| {
            heard.lock().unwrap().push(said.text.clone());
            let session = said.session.clone().unwrap();
            Ok(crate::host::devices::rex::RexSessionDelivery { session, turn: Some(1), held: None })
        }));
        let server = rex.add_host(Some("Linux".into()), "linux.tail1234.ts.net".into(), None).unwrap().id;
        link(&rex, &server, RexHostState::Connected);
        (home, pushes, rex, server, woken)
    }

    fn link(rex: &Arc<RexBridge>, server: &str, state: RexHostState) {
        rex.set_host_state(server, state, None, None, None, None);
    }

    fn promise(rex: &Arc<RexBridge>, server: &str, pane: &str) {
        let text = |words: &str| words.to_owned();
        let session = Some(SessionId("w77".into()));
        rex.arm_block_watch(
            text(server),
            text("Linux"),
            text("s1"),
            text("work"),
            text(pane),
            text(pane),
            session,
            true,
            None,
        );
    }

    fn says(pane: &str, state: &str) -> RexBlockEvent {
        let kind = RexBlockEventKind::ProgramStatus { state: state.into(), kind: None, detail: None };
        RexBlockEvent { session_id: "s1".into(), block_id: pane.into(), kind }
    }

    fn listed(panes: &[(&str, &str)]) -> Vec<RexSessionInfo> {
        let blocks = panes
            .iter()
            .map(|(pane, state)| icebow_proto::RexBlockInfo {
                block_id: (*pane).into(),
                program_state: Some((*state).into()),
                ..Default::default()
            })
            .collect();
        vec![RexSessionInfo { session_id: "s1".into(), label: "work".into(), blocks, ..Default::default() }]
    }

    async fn settled() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_promised_wake_comes_after_an_hour_too() {
        let (home, _pushes, rex, server, woken) = bridged("hour");
        promise(&rex, &server, "b1");
        rex.handle_block_event(&server, says("b1", "working"));
        tokio::time::sleep(Duration::from_secs(3600)).await;
        {
            let watches = rex.watches.lock().unwrap();
            let watch = watches.values().next().expect("the pane is still watched");
            assert!(watch._errand.is_none(), "notices of the session are held back for a while only");
        }
        rex.handle_block_event(&server, says("b1", "done"));
        settled().await;
        assert_eq!(woken.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn what_ended_while_rex_was_out_of_reach_wakes_once_it_is_back() {
        let (home, _pushes, rex, server, woken) = bridged("away");
        for pane in ["ends", "works", "goes", "idles"] {
            promise(&rex, &server, pane);
            rex.handle_block_event(&server, says(pane, "working"));
        }
        // A list read while nothing was missed may show how a pane stood before it was told anything.
        rex.sync_blocked_from_sessions(
            &server,
            &listed(&[("ends", "done"), ("works", "done"), ("goes", "done"), ("idles", "done")]),
        );
        settled().await;
        assert!(woken.lock().unwrap().is_empty(), "{:?}", woken.lock().unwrap());

        link(&rex, &server, RexHostState::Disconnected);
        link(&rex, &server, RexHostState::Connecting);
        link(&rex, &server, RexHostState::Connected);
        rex.sync_blocked_from_sessions(&server, &listed(&[("ends", "done"), ("works", "working"), ("idles", "idle")]));
        settled().await;
        let mut heard = woken.lock().unwrap().clone();
        heard.sort();
        assert_eq!(heard.len(), 3, "{heard:#?}");
        for (said, pane) in heard.iter().zip(["ends is now done", "goes is now exited", "idles is now idle"]) {
            assert!(said.contains(pane), "{said}");
        }
        assert_eq!(rex.watches.lock().unwrap().len(), 1, "the pane that works is still watched");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test(start_paused = true)]
    async fn panes_that_finish_together_all_wake_their_sessions() {
        let (home, _pushes, rex, server, woken) = bridged("many");
        let most = crate::host::devices::rex::REX_WAKE_LIMIT_PER_MIN;
        for pane in 0..=most {
            let pane = format!("b{pane}");
            promise(&rex, &server, &pane);
            rex.handle_block_event(&server, says(&pane, "done"));
        }
        settled().await;
        assert_eq!(woken.lock().unwrap().len(), most, "no more than that in a minute");
        tokio::time::sleep(Duration::from_secs(90)).await;
        settled().await;
        assert_eq!(woken.lock().unwrap().len(), most + 1);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    #[allow(clippy::result_large_err)]
    async fn agy_startup_signing_in_and_turn_completion_notifications() {
        let home = std::env::temp_dir().join(format!("icebow-rex-agy-signin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("host.key"), "09".repeat(32)).unwrap();

        let shared = Shared::open(&home).unwrap();
        let phone = icebow_proto::DeviceId("phone-agy".into());
        shared
            .store()
            .write(|tx| {
                tx.execute("INSERT INTO devices (id, name, added_ms) VALUES (?1, 'iPhone', 1)", [&phone.0])?;
                Ok(())
            })
            .unwrap();

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let push_url = format!("http://{}/v1/push", listener.local_addr().unwrap());
        let (push_tx, mut push_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = Vec::new();
                let body = loop {
                    let mut chunk = [0u8; 4096];
                    let n = stream.read(&mut chunk).await.unwrap();
                    if n == 0 {
                        break Vec::new();
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let mut headers = [httparse::EMPTY_HEADER; 32];
                    let mut req = httparse::Request::new(&mut headers);
                    if let Ok(httparse::Status::Complete(at)) = req.parse(&buf) {
                        let len: usize = req
                            .headers
                            .iter()
                            .find(|h| h.name.eq_ignore_ascii_case("content-length"))
                            .and_then(|h| std::str::from_utf8(h.value).ok())
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        if buf.len() >= at + len {
                            break buf[at..at + len].to_vec();
                        }
                    }
                };
                if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                    let _ = push_tx.send(v);
                }
                let reply = r#"{"status":200,"gone":false}"#;
                let resp = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{reply}", reply.len());
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let pushes = Pushes::new(shared.clone(), Some(push_url));
        assert!(
            pushes.keep(&phone, &"cd".repeat(32), true, Some(&"3b".repeat(32)), icebow_proto::PushKind::Apns).unwrap()
        );

        let pairing = Pairing::new(shared.clone());
        let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
        rex.attach_pushes(&pushes);
        rex.set_blocked_push_timing(Duration::from_millis(40), Duration::from_millis(40));
        let status = rex.add_host(Some("rockymac-rex".into()), "rockymac-rex.tail1234.ts.net".into(), None).unwrap();

        // Shared mock Rex server state for session `s1` / block `b1` ("Icebow" / "shell").
        let mock_state =
            Arc::new(Mutex::new((vec![json!({ "state": "idle" })], "shibang@rockymac Icebow % ".to_owned())));
        let srv_state = mock_state.clone();
        let (client_io, server_io) = tokio::io::duplex(65_536);

        let srv_task = tokio::spawn(async move {
            let mut ws = accept_hdr_async(server_io, |_req: &Request, mut resp: Response| {
                resp.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(REX_CONTROL_PROTOCOL));
                Ok(resp)
            })
            .await
            .expect("accept mock rex ws");

            let _hello = ws.next().await.expect("hello frame").expect("hello ok");
            ws.send(Message::Text(
                json!({
                    "type": "welcome",
                    "protocol": REX_CONTROL_PROTOCOL,
                    "api_revision": 31,
                    "client": { "id": "client:1" },
                    "server": { "host_id": "host:rocky" },
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let req: Value = serde_json::from_str(&text).unwrap();
                if req["type"].as_str() != Some("request") {
                    continue;
                }
                let id = req["id"].as_str().unwrap_or_default().to_owned();
                let method = req["method"].as_str().unwrap_or_default();
                let result = match method {
                    "client.keymap" => json!({}),
                    "client.list" => json!({ "clients": [] }),
                    "session.attach_all" => json!({ "sessions": [{ "session_id": "s1" }] }),
                    "session.list" => json!({ "sessions": [{ "session_id": "s1", "label": "Icebow" }] }),
                    "session.list_blocks" => json!({
                        "blocks": [{
                            "block_id": "b1",
                            "label": "shell",
                            "creator_name": "com.superlogical.terminal",
                        }]
                    }),
                    "session.view" => json!({
                        "active_window_id": "w1",
                        "windows": [{ "window_id": "w1", "focused_block_id": "b1" }],
                    }),
                    "com.superlogical.terminal.title" => json!({ "title": "agy" }),
                    "com.superlogical.terminal.pwd" => json!({ "pwd": "/Users/shibang/Code/personal/rust/Icebow" }),
                    "com.superlogical.terminal.program_status" => {
                        let records = srv_state.lock().unwrap().0.clone();
                        json!({ "records": records })
                    }
                    "com.superlogical.terminal.format" => {
                        let screen = srv_state.lock().unwrap().1.clone();
                        json!({ "content": screen })
                    }
                    _ => json!({}),
                };
                let _ = ws
                    .send(Message::Text(json!({ "type": "response", "id": id, "payload": result }).to_string().into()))
                    .await;
            }
        });

        let on_perform: PerformHandler =
            Arc::new(|_req| Box::pin(async { RexPerformReply::Ok(json!({ "ok": true })) }));
        let (client, client_task) = RexClient::connect_plain(
            client_io,
            "127.0.0.1",
            0,
            REX_CLIENT_LABEL,
            "icebow-mac",
            None,
            on_perform,
            None,
            Some(rex.make_block_event_handler(status.id.clone())),
            None,
            None,
        )
        .await
        .expect("connect mock RexClient");

        rex.set_host_state(
            &status.id,
            RexHostState::Connected,
            Some(client.clone()),
            Some(RexDataTarget::Http { host: "127.0.0.1".into(), port: 7500 }),
            Some(client.welcome().clone()),
            None,
        );

        let agy_boot_blocked = RexBlockEvent {
            session_id: "s1".into(),
            block_id: "b1".into(),
            kind: RexBlockEventKind::ProgramStatus {
                state: "blocked".into(),
                kind: Some("auth".into()),
                detail: Some("Sign in required".into()),
            },
        };
        let agy_idle = RexBlockEvent {
            session_id: "s1".into(),
            block_id: "b1".into(),
            kind: RexBlockEventKind::ProgramStatus { state: "idle".into(), kind: None, detail: None },
        };

        // 1. Slow automatic `agy` sign-in (`⣿ Signing in...` stays up across multiple hold + poll ticks,
        //    then transitions to `idle`): must NOT push `Sign-in needed` or spike `blocked_count`, and
        //    `read_snapshot` reports `working` rather than `blocked`.
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "blocked", "kind": "auth", "msg": "Sign in required" })];
            st.1 = "shibang@rockymac Icebow % agy\n\u{28ff} Signing in...\n".to_owned();
        }
        rex.handle_block_event(&status.id, agy_boot_blocked.clone());
        assert_eq!(rex.statuses()[0].blocked_count, 0);

        let snap = rex.read_snapshot(&status.id, "s1", Some("b1"), Some(40)).await.unwrap();
        assert_eq!(snap.program_state.as_deref(), Some("working"));
        assert_eq!(snap.program_kind, None);

        assert!(tokio::time::timeout(Duration::from_millis(180), push_rx.recv()).await.is_err());
        assert_eq!(rex.statuses()[0].blocked_count, 0);

        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "idle" })];
            st.1 = "shibang@rockymac Icebow % agy\n> \n".to_owned();
        }
        rex.handle_block_event(&status.id, agy_idle);
        assert!(tokio::time::timeout(Duration::from_millis(100), push_rx.recv()).await.is_err());
        assert_eq!(rex.statuses()[0].blocked_count, 0);

        // 2. Genuinely signed-out `agy`: boots with `⣿ Signing in...`, then switches screen to the
        //    interactive sign-in menu without emitting a second OSC 7501 event -> pushes `Sign-in needed`
        //    and raises `blocked_count` to 1.
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "blocked", "kind": "auth", "msg": "Sign in required" })];
            st.1 = "shibang@rockymac Icebow % agy\n\u{28ff} Signing in...\n".to_owned();
        }
        rex.handle_block_event(&status.id, agy_boot_blocked);
        assert!(tokio::time::timeout(Duration::from_millis(90), push_rx.recv()).await.is_err());
        assert_eq!(rex.statuses()[0].blocked_count, 0);

        {
            let mut st = mock_state.lock().unwrap();
            st.1 = "Welcome back! You are currently not signed in.\n\n\u{276f} 1. Continue with Google\n".to_owned();
        }
        let pushed = tokio::time::timeout(Duration::from_secs(2), push_rx.recv())
            .await
            .expect("expected push once interactive sign-in menu replaced Signing in...")
            .expect("push payload");
        assert!(pushed["collapse"].as_str().unwrap().starts_with("rex-b1@"));
        assert_eq!(rex.statuses()[0].blocked_count, 1);

        let push_key = [0x3bu8; 32];
        let opened_auth = crate::host::devices::pushes::tests::open_sealed_push(&push_key, &pushed["payload"]);
        assert_eq!(opened_auth["title"], "Rex \u{00b7} rockymac-rex / Icebow");
        assert_eq!(opened_auth["body"], "Sign-in needed \u{00b7} shell: Sign in required");

        // 3. Agent turn completes (`working` -> `done` with final reply in `msg`): pushes `Done` notice
        //    with the reply text, deduplicates a subsequent `done` title update, and cancels brief
        //    `done` -> `working` flickers.
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "working", "msg": "Running tests" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus {
                    state: "working".into(),
                    kind: None,
                    detail: Some("Running tests".into()),
                },
            },
        );
        assert_eq!(rex.statuses()[0].blocked_count, 0);

        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({
                "state": "done",
                "msg": "Started a new worktree and fixed the notification."
            })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus {
                    state: "done".into(),
                    kind: None,
                    detail: Some("Started a new worktree and fixed the notification.".into()),
                },
            },
        );
        let done_push = tokio::time::timeout(Duration::from_secs(2), push_rx.recv())
            .await
            .expect("expected push after agent turn finished")
            .expect("done push payload");
        assert!(done_push["collapse"].as_str().unwrap().starts_with("rex-b1@"));
        let opened_done = crate::host::devices::pushes::tests::open_sealed_push(&push_key, &done_push["payload"]);
        assert_eq!(opened_done["title"], "Rex \u{00b7} rockymac-rex / Icebow");
        assert_eq!(opened_done["body"], "Done \u{00b7} shell: Started a new worktree and fixed the notification.");

        // Duplicate `done` event (e.g. auto-generated conversation title arriving) must NOT double-push.
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus {
                    state: "done".into(),
                    kind: None,
                    detail: Some("Fix startup notification".into()),
                },
            },
        );
        assert!(tokio::time::timeout(Duration::from_millis(120), push_rx.recv()).await.is_err());

        // Brief `done` -> `working` flicker within the settle hold cancels cleanly without pushing.
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "working" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus { state: "working".into(), kind: None, detail: None },
            },
        );
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "done", "msg": "Intermediate step" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus {
                    state: "done".into(),
                    kind: None,
                    detail: Some("Intermediate step".into()),
                },
            },
        );
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "working" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus { state: "working".into(), kind: None, detail: None },
            },
        );
        assert!(tokio::time::timeout(Duration::from_millis(120), push_rx.recv()).await.is_err());

        // 4. Error state pushes an `Error` notification.
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "error", "msg": "Agent stopped with an error" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus {
                    state: "error".into(),
                    kind: None,
                    detail: Some("Agent stopped with an error".into()),
                },
            },
        );
        let err_push = tokio::time::timeout(Duration::from_secs(2), push_rx.recv())
            .await
            .expect("expected push when agent stops with an error")
            .expect("error push payload");
        let opened_err = crate::host::devices::pushes::tests::open_sealed_push(&push_key, &err_push["payload"]);
        assert_eq!(opened_err["title"], "Rex \u{00b7} rockymac-rex / Icebow");
        assert_eq!(opened_err["body"], "Error \u{00b7} shell: Agent stopped with an error");

        // 5. When an active Icebow `BlockWatch` (`wake_on_done = true`) is already waking a parent
        //    session for this pane's completion, Rex does NOT send a duplicate `Done` phone push.
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "working" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus { state: "working".into(), kind: None, detail: None },
            },
        );
        rex.arm_block_watch(
            status.id.clone(),
            "rockymac-rex".into(),
            "s1".into(),
            "Icebow".into(),
            "b1".into(),
            "shell".into(),
            Some(SessionId("w99".into())),
            true,
            None,
        );
        {
            let mut st = mock_state.lock().unwrap();
            st.0 = vec![json!({ "state": "done", "msg": "Handled by parent session" })];
        }
        rex.handle_block_event(
            &status.id,
            RexBlockEvent {
                session_id: "s1".into(),
                block_id: "b1".into(),
                kind: RexBlockEventKind::ProgramStatus {
                    state: "done".into(),
                    kind: None,
                    detail: Some("Handled by parent session".into()),
                },
            },
        );
        assert!(tokio::time::timeout(Duration::from_millis(120), push_rx.recv()).await.is_err());

        client.close();
        client_task.abort();
        srv_task.abort();
        let _ = std::fs::remove_dir_all(&home);
    }
}
