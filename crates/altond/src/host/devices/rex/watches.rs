//! Rex terminal pane OSC 7501 status watches, inline wait / async session auto-wake, and
//! deduplicated blocked-pane encrypted phone push notifications.

use std::{
    collections::HashSet,
    sync::{Arc, Weak, atomic::Ordering},
    time::{Duration, Instant},
};

use alton_proto::{RexSessionInfo, Saying, SessionId};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{
    REX_BLOCKED_PUSH_COOLDOWN, REX_WATCH_TAIL_LINES, REX_WATCH_TTL, RexBridge,
    client::{BlockEventCallback, RexBlockEvent, RexBlockEventKind, RexClient},
    config::tail_lines,
    query::fetch_terminal_meta,
};
use crate::host::devices::ActiveErrand;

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
    pub(super) fn clear_watches_for_host(&self, host_id: &str) {
        let mut watches = self.watches.lock().unwrap_or_else(|e| e.into_inner());
        watches.retain(|(h, _, _), _| h != host_id);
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
            let client = bridge.client_for_host(&host_id);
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
        let is_blocked = matches!(&ev.kind, RexBlockEventKind::ProgramStatus { state, .. } if state == "blocked");
        self.set_blocked_block(host_id, ev.session_id.clone(), ev.block_id.clone(), is_blocked);
    }

    pub(super) fn sync_blocked_from_sessions(&self, host_id: &str, sessions: &[RexSessionInfo]) {
        let mut live_blocked = HashSet::new();
        for sess in sessions {
            for blk in &sess.blocks {
                if blk.program_state.as_deref() == Some("blocked") {
                    live_blocked.insert((sess.session_id.clone(), blk.block_id.clone()));
                }
            }
        }
        self.replace_blocked_blocks(host_id, live_blocked, sessions.len());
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
            let client = bridge.client_for_host(&host_id);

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
