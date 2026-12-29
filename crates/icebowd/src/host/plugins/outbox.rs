//! Durable `Seq` post-hook outbox coordinator (`state.sqlite` -> `plugin.hook`).

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use icebow_proto::SessionId;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{scope::EffectScope, triggers::now_unix_ms};
use crate::host::shared::Shared;

const BATCH_LIMIT: usize = 32;
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_HOOK_ATTEMPTS: u32 = 3;
/// Events kept when no plugin listens for hooks.
const IDLE_MAX_ROWS: i64 = 1_000;
/// Events kept at most, even when a listening plugin has not taken them yet.
const HARD_MAX_ROWS: i64 = 10_000;

pub(super) enum OutboxStep {
    Stop,
    Idle,
    Retry,
}

pub(super) type BoxDrainFuture = Pin<Box<dyn Future<Output = OutboxStep> + Send + 'static>>;

/// One durable post-hook event persisted in `plugin_outbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OutboxEvent {
    pub seq: u64,
    pub event: String,
    pub session: Option<SessionId>,
    pub payload: Value,
    pub at_ms: u64,
}

/// The post-hook events waiting in `plugin_outbox`, each listening plugin's place in them
/// (`plugin_cursors`), and the wake-up for the loop that hands them out.
pub(super) struct Outbox {
    shared: Arc<Shared>,
    notify: Notify,
    stopped: AtomicBool,
}

impl Outbox {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, notify: Notify::new(), stopped: AtomicBool::new(false) }
    }

    pub(super) fn nudge(&self) {
        self.notify.notify_one();
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    async fn wait(&self, retry: bool) {
        if retry {
            tokio::select! {
                _ = self.notify.notified() => {}
                _ = tokio::time::sleep(POLL_INTERVAL) => {}
            }
        } else {
            self.notify.notified().await;
        }
    }

    /// Keeps `event` for every plugin in `listening`, drops events they have all taken, and wakes
    /// the loop that hands them out.
    pub(super) fn add(
        &self,
        event: &str,
        session: Option<&SessionId>,
        payload: &Value,
        listening: &[String],
    ) -> Result<u64> {
        let payload = serde_json::to_string(payload)?;
        let seq = self.shared.store().write(|tx| {
            tx.execute(
                "INSERT INTO plugin_outbox (event, session_id, payload, at_ms) VALUES (?1, ?2, ?3, ?4)",
                params![event, session.map(|s| s.0.as_str()), payload, sql(now_unix_ms())],
            )?;
            let seq = tx.last_insert_rowid().max(0) as u64;
            prune(tx, listening);
            Ok(seq)
        })?;
        self.nudge();
        Ok(seq)
    }

    /// Starts handing events to `plugin`. A plugin seen for the first time starts at the newest
    /// event; with `skip_backlog` (a plugin turned back on) it also skips what came while it was
    /// off.
    pub(super) fn follow(&self, plugin: &str, skip_backlog: bool) {
        let keep = if skip_backlog {
            "DO UPDATE SET
                 last_seq = MAX(plugin_cursors.last_seq, excluded.last_seq),
                 failed_seq = 0,
                 failed_attempts = 0,
                 updated_ms = excluded.updated_ms"
        } else {
            "DO NOTHING"
        };
        let _ = self.shared.store().write(|tx| {
            tx.execute(
                &format!(
                    "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
                     VALUES (?1, (SELECT COALESCE(MAX(seq), 0) FROM plugin_outbox), 0, 0, ?2)
                     ON CONFLICT(plugin) {keep}"
                ),
                params![plugin, sql(now_unix_ms())],
            )?;
            Ok(())
        });
        self.nudge();
    }

    /// Forgets a removed plugin's place in the events.
    pub(super) fn forget(&self, plugin: &str) {
        let _ =
            self.shared.store().write(|tx| Ok(tx.execute("DELETE FROM plugin_cursors WHERE plugin = ?1", [plugin])?));
    }

    /// Up to `limit` events `plugin` has not taken yet, oldest first.
    pub(super) fn pending(&self, plugin: &str, limit: usize) -> Result<Vec<OutboxEvent>> {
        self.shared.store().read(|db| {
            let mut stmt = db.prepare(
                "SELECT seq, event, session_id, payload, at_ms
                 FROM plugin_outbox
                 WHERE seq > ?1
                 ORDER BY seq ASC
                 LIMIT ?2",
            )?;
            stmt.query_map(params![taken(db, plugin)?, limit.max(1) as i64], |r| {
                let session: Option<String> = r.get(2)?;
                let payload: String = r.get(3)?;
                Ok(OutboxEvent {
                    seq: r.get::<_, i64>(0)?.max(0) as u64,
                    event: r.get(1)?,
                    session: session.filter(|s| !s.is_empty()).map(SessionId),
                    payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                    at_ms: r.get::<_, i64>(4)?.max(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<_>>()
            .map_err(Into::into)
        })
    }

    /// Moves `plugin`'s place forward to at least `seq` and clears its failures.
    fn took(&self, plugin: &str, seq: u64) {
        let _ = self.shared.store().write(|tx| {
            tx.execute(
                "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
                 VALUES (?1, ?2, 0, 0, ?3)
                 ON CONFLICT(plugin) DO UPDATE SET
                     last_seq = MAX(plugin_cursors.last_seq, excluded.last_seq),
                     failed_seq = 0,
                     failed_attempts = 0,
                     updated_ms = excluded.updated_ms",
                params![plugin, sql(seq), sql(now_unix_ms())],
            )?;
            Ok(())
        });
        self.nudge();
    }

    /// Counts a failed hand-over of `seq` to `plugin` and returns how many times it has failed.
    fn failed(&self, plugin: &str, seq: u64) -> u32 {
        let attempts = self.shared.store().write(|tx| {
            tx.execute(
                "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
                 VALUES (?1, 0, ?2, 1, ?3)
                 ON CONFLICT(plugin) DO UPDATE SET
                     failed_attempts = CASE WHEN plugin_cursors.failed_seq = ?2 THEN plugin_cursors.failed_attempts + 1 ELSE 1 END,
                     failed_seq = ?2,
                     updated_ms = ?3",
                params![plugin, sql(seq), sql(now_unix_ms())],
            )?;
            Ok(tx.query_row("SELECT failed_attempts FROM plugin_cursors WHERE plugin = ?1", [plugin], |r| {
                r.get::<_, i64>(0)
            })?)
        });
        attempts.map_or(1, |n| n.max(1) as u32)
    }

    /// Drains pending durable outbox events for a single plugin in strict `Seq` order.
    /// Poison events are dead-lettered after [`MAX_HOOK_ATTEMPTS`] failed attempts without tripping
    /// the synchronous tool/interceptor circuit breaker. Returns `true` when events still remain
    /// pending (batch full, circuit breaker open, or transient delivery failure) and need a retry.
    pub(super) async fn drain<F, Fut>(
        &self,
        plugin_id: &str,
        decommissioned: &AtomicBool,
        scope: &Mutex<EffectScope>,
        mut deliver: F,
    ) -> bool
    where
        F: FnMut(Value) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        if decommissioned.load(Ordering::SeqCst) {
            return false;
        }
        let Ok(events) = self.pending(plugin_id, BATCH_LIMIT) else {
            return true;
        };
        let full_batch = events.len() >= BATCH_LIMIT;
        for ev in events {
            if decommissioned.load(Ordering::SeqCst) {
                return false;
            }
            let (subscribed, observe_own, tripped) = {
                let guard = scope.lock().unwrap_or_else(|p| p.into_inner());
                (guard.listens_to(&ev.event), guard.observe_own_turns(), guard.is_breaker_open_now())
            };
            let is_self_origin = ev.payload["origin_plugin"].as_str() == Some(plugin_id);
            if !subscribed || (!observe_own && is_self_origin) {
                self.took(plugin_id, ev.seq);
                continue;
            }
            if tripped {
                return true;
            }
            struct SelfOriginGuard<'a> {
                scope: &'a Mutex<EffectScope>,
                active: bool,
            }
            impl Drop for SelfOriginGuard<'_> {
                fn drop(&mut self) {
                    if self.active {
                        self.scope.lock().unwrap_or_else(|p| p.into_inner()).leave_self_origin_hook();
                    }
                }
            }
            let _self_origin_guard = if is_self_origin {
                scope.lock().unwrap_or_else(|p| p.into_inner()).enter_self_origin_hook();
                Some(SelfOriginGuard { scope, active: true })
            } else {
                None
            };
            let started = Instant::now();
            let rpc_payload = json!({
                "seq": ev.seq,
                "event": ev.event,
                "session": ev.session.as_ref().map(|s| s.0.as_str()),
                "payload": ev.payload,
                "at_ms": ev.at_ms,
            });
            match deliver(rpc_payload).await {
                Ok(()) => {
                    scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_hook_ok(started.elapsed().as_millis() as u64);
                    self.took(plugin_id, ev.seq);
                }
                Err(why) => {
                    let err_msg = format!("{why:#}");
                    scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_hook_err(started.elapsed().as_millis() as u64, err_msg.clone());
                    let attempts = self.failed(plugin_id, ev.seq);
                    if attempts >= MAX_HOOK_ATTEMPTS {
                        crate::host_log!(
                            "plugin {plugin_id}: dead-lettering hook `{}` seq={} after {attempts} failures: {err_msg}",
                            ev.event,
                            ev.seq
                        );
                        self.took(plugin_id, ev.seq);
                        continue;
                    }
                    return true;
                }
            }
        }
        full_batch
    }
}

pub(super) fn spawn_loop<F>(outbox: Arc<Outbox>, step: F)
where
    F: Fn() -> BoxDrainFuture + Send + Sync + 'static,
{
    tokio::spawn(async move {
        loop {
            if outbox.is_stopped() {
                return;
            }
            let retry = match step().await {
                OutboxStep::Stop => return,
                OutboxStep::Idle => false,
                OutboxStep::Retry => true,
            };
            outbox.wait(retry).await;
        }
    });
}

/// The last event `plugin` has taken.
fn taken(db: &Connection, plugin: &str) -> rusqlite::Result<i64> {
    Ok(db
        .query_row("SELECT last_seq FROM plugin_cursors WHERE plugin = ?1", [plugin], |r| r.get(0))
        .optional()?
        .unwrap_or(0))
}

/// Drops events every plugin in `listening` has taken, and past [`HARD_MAX_ROWS`] the oldest
/// ones anyway ([`IDLE_MAX_ROWS`] when nothing listens).
fn prune(db: &Connection, listening: &[String]) {
    let oldest_beyond = "DELETE FROM plugin_outbox
         WHERE seq <= COALESCE((
             SELECT seq FROM plugin_outbox ORDER BY seq DESC LIMIT 1 OFFSET ?1
         ), -1)";
    if listening.is_empty() {
        let _ = db.execute(oldest_beyond, [IDLE_MAX_ROWS]);
        return;
    }
    let all_took = listening.iter().map(|plugin| taken(db, plugin).unwrap_or(0)).min();
    if let Some(floor) = all_took {
        let _ = db.execute("DELETE FROM plugin_outbox WHERE seq <= ?1", [floor]);
    }
    let _ = db.execute(oldest_beyond, [HARD_MAX_ROWS]);
}

fn sql(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keeps_events_a_plugin_has_not_taken_and_counts_its_failures() {
        let home = std::env::temp_dir().join(format!("icebow-outbox-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let outbox = Outbox::new(Shared::open(&home).unwrap());

        outbox.took("alpha", 0);
        let listening = vec!["alpha".to_owned()];
        let session = SessionId("w1".into());
        for i in 1..=1_050 {
            outbox.add("session.turn.after", Some(&session), &json!({ "turn": i }), &listening).unwrap();
        }
        // `alpha` has taken nothing, so the first event outlives the idle limit.
        assert_eq!(outbox.pending("alpha", 5).unwrap()[0].seq, 1);

        // Failures count up on the same event and reset once it is taken.
        assert_eq!(outbox.failed("alpha", 1), 1);
        assert_eq!(outbox.failed("alpha", 1), 2);
        assert_eq!(outbox.failed("alpha", 1), 3);
        outbox.took("alpha", 1_040);
        assert_eq!(outbox.failed("alpha", 1_041), 1);

        // The next event drops everything `alpha` has taken.
        outbox.add("ci.failed", Some(&session), &json!({ "pr": 9 }), &listening).unwrap();
        assert_eq!(outbox.pending("alpha", 20).unwrap()[0].seq, 1_041);

        // Following again without the backlog skips to the newest event.
        outbox.follow("alpha", false);
        assert_eq!(outbox.pending("alpha", 20).unwrap()[0].seq, 1_041);
        outbox.follow("alpha", true);
        assert!(outbox.pending("alpha", 10).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }
}
