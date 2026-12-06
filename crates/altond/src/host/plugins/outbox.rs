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
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{scope::EffectScope, subprocess::HostBridge};

const BATCH_LIMIT: usize = 32;
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const MAX_HOOK_ATTEMPTS: u32 = 3;

pub(super) type BoxDrainFuture = Pin<Box<dyn Future<Output = bool> + Send + 'static>>;

#[derive(Default)]
pub(super) struct OutboxSignal {
    notify: Notify,
    stopped: AtomicBool,
}

impl OutboxSignal {
    pub(super) fn nudge(&self) {
        self.notify.notify_one();
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub(super) async fn wait(&self) {
        tokio::select! {
            _ = self.notify.notified() => {}
            _ = tokio::time::sleep(POLL_INTERVAL) => {}
        }
    }
}

pub(super) fn spawn_loop<F>(signal: Arc<OutboxSignal>, step: F)
where
    F: Fn() -> BoxDrainFuture + Send + Sync + 'static,
{
    tokio::spawn(async move {
        loop {
            if signal.is_stopped() {
                return;
            }
            if !step().await {
                return;
            }
            signal.wait().await;
        }
    });
}

/// Drains pending durable outbox events for a single plugin in strict `Seq` order.
/// Poison events are dead-lettered after [`MAX_HOOK_ATTEMPTS`] failed attempts without tripping
/// the synchronous tool/interceptor circuit breaker.
pub(super) async fn drain_plugin<F, Fut>(
    plugin_id: &str,
    decommissioned: &AtomicBool,
    scope: &Mutex<EffectScope>,
    bridge: &dyn HostBridge,
    mut deliver: F,
) where
    F: FnMut(Value) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    if decommissioned.load(Ordering::SeqCst) {
        return;
    }
    let Ok(events) = bridge.pending_outbox_events(plugin_id, BATCH_LIMIT) else {
        return;
    };
    for ev in events {
        if decommissioned.load(Ordering::SeqCst) {
            return;
        }
        let (subscribed, tripped) = {
            let guard = scope.lock().unwrap_or_else(|p| p.into_inner());
            (guard.listens_to(&ev.event), guard.is_breaker_open_now())
        };
        if !subscribed || ev.payload["origin_plugin"].as_str() == Some(plugin_id) {
            let _ = bridge.ack_outbox_event(plugin_id, ev.seq);
            continue;
        }
        if tripped {
            break;
        }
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
                scope.lock().unwrap_or_else(|p| p.into_inner()).record_hook_ok(started.elapsed().as_millis() as u64);
                let _ = bridge.ack_outbox_event(plugin_id, ev.seq);
            }
            Err(why) => {
                let err_msg = format!("{why:#}");
                scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_hook_err(started.elapsed().as_millis() as u64, err_msg.clone());
                let attempts = bridge.record_outbox_failure(plugin_id, ev.seq).unwrap_or(1);
                if attempts >= MAX_HOOK_ATTEMPTS {
                    crate::host_log!(
                        "plugin {plugin_id}: dead-lettering hook `{}` seq={} after {attempts} failures: {err_msg}",
                        ev.event,
                        ev.seq
                    );
                    let _ = bridge.ack_outbox_event(plugin_id, ev.seq);
                    continue;
                }
                break;
            }
        }
    }
}
