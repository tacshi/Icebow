//! Client-side ownership of built-in Tailscale (`icebow-tsnet` sidecar in desktop `LocalHost::Off`
//! mode, or in-process `libicebow_tsnet.{a,so}` on iOS/Android), with clean runtime handoff on
//! desktop `set_local_host(true/false)` and foreground recovery on mobile `Lifecycle::Active`.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use icebow_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus, TailscaleLoginRequest};
use nsh_core::{
    platform::{Lifecycle, NetworkKind},
    prelude::*,
    time::unix_ms,
};
use web_time::Instant;

#[derive(Clone, Copy)]
pub(crate) struct ClientTsnet {
    home: Stored<PathBuf>,
    supervisor: Stored<Arc<icebow_link::TsnetSupervisor>>,
    status: Signal<EmbeddedTailscaleStatus>,
    network_epoch: Signal<u64>,
    client_owned: Stored<Arc<AtomicBool>>,
    op_gen: Stored<Arc<AtomicU64>>,
    last_targets: Stored<Arc<std::sync::Mutex<Option<Vec<String>>>>>,
}

/// Brief cellular radio handoffs (e.g. 5G <-> 4G tower reselection) often emit a sub-second
/// `NetworkKind::None` blip before returning to `NetworkKind::Cellular`. Only suppress rebinding
/// for those brief cellular blips; trigger a full `tsnet`/`iroh` rebind and host reconnect
/// immediately whenever the interface kind changes, `expensive` flips (e.g. Home Wi-Fi <-> iPhone
/// Personal Hotspot, where `NetworkKind` stays `Wifi`), a non-cellular interface recovers from
/// `NetworkKind::None` (e.g. switching Wi-Fi SSIDs), coming online from a cold offline start, or
/// sustained cellular offline lasted at least this long.
const BRIEF_OFFLINE_THRESHOLD: Duration = Duration::from_secs(3);
const RECOVERY_NUDGE_TIMEOUT: Duration = Duration::from_secs(6);
const PROLONGED_INACTIVE_RECOVERY_MS: f64 = 30_000.0;

#[derive(Clone, Copy, PartialEq, Eq)]
struct OnlineRoute {
    kind: NetworkKind,
    expensive: bool,
}

#[derive(Default)]
struct NetworkRouteTracker {
    last_online: Option<OnlineRoute>,
    offline_since: Option<Instant>,
}

impl NetworkRouteTracker {
    fn on_network(&mut self, next: NetworkKind, expensive: bool, now: Instant) -> bool {
        match next {
            NetworkKind::Unknown => false,
            NetworkKind::None => {
                self.offline_since.get_or_insert(now);
                false
            }
            online => {
                let offline_dur = self.offline_since.take().map(|since| now.saturating_duration_since(since));
                let cur = OnlineRoute { kind: online, expensive };
                let prev = self.last_online.replace(cur);
                match prev {
                    None => offline_dur.is_some(),
                    Some(before) if before != cur => true,
                    Some(_) => match offline_dur {
                        Some(d) if online == NetworkKind::Cellular => d >= BRIEF_OFFLINE_THRESHOLD,
                        Some(_) => true,
                        None => false,
                    },
                }
            }
        }
    }
}

/// Full OS background suspension (`Lifecycle::Background`) freezes in-process sockets on
/// iOS/Android. Transient `Lifecycle::Inactive` transitions (Notification Center, Control Center,
/// system sheets, cold-launch activation) must not trigger `tsnet` rebinds or disrupt live links,
/// but a prolonged wall-clock `Inactive` interval (>= 30s) also triggers recovery in case iOS
/// coalesced `Background` before delivering `Active` or the device slept while inactive.
#[derive(Default)]
struct LifecycleRecoveryTracker {
    was_backgrounded: bool,
    inactive_since_ms: Option<f64>,
}

impl LifecycleRecoveryTracker {
    fn on_lifecycle(&mut self, next: Lifecycle, now_ms: f64) -> bool {
        match next {
            Lifecycle::Background => {
                self.was_backgrounded = true;
                self.inactive_since_ms = None;
                false
            }
            Lifecycle::Inactive => {
                self.inactive_since_ms.get_or_insert(now_ms);
                false
            }
            Lifecycle::Active => {
                let from_background = std::mem::replace(&mut self.was_backgrounded, false);
                let inactive_ms = self.inactive_since_ms.take().map(|since| (now_ms - since).max(0.0));
                from_background || inactive_ms.is_some_and(|ms| ms >= PROLONGED_INACTIVE_RECOVERY_MS)
            }
        }
    }
}

fn should_nudge_tsnet(st: &EmbeddedTailscaleStatus) -> bool {
    st.enabled
        && matches!(
            st.state,
            EmbeddedTailscaleState::Starting
                | EmbeddedTailscaleState::Running
                | EmbeddedTailscaleState::NeedsLogin
                | EmbeddedTailscaleState::NeedsMachineAuth
        )
}

/// The next value of what `rx` watches, and `rx` to watch on; none once nothing sets it any more.
#[cfg(not(target_arch = "wasm32"))]
async fn changed<T: Clone + Send + Sync + 'static>(
    mut rx: tokio::sync::watch::Receiver<T>,
) -> Option<(tokio::sync::watch::Receiver<T>, T)> {
    let waits = move || {
        icebow_link::block_on_link(rx.changed()).ok()?;
        let next = rx.borrow_and_update().clone();
        Some((rx, next))
    };
    icebow_ground::off_thread(waits).await.flatten()
}

#[cfg(target_arch = "wasm32")]
async fn changed<T: Clone>(mut rx: tokio::sync::watch::Receiver<T>) -> Option<(tokio::sync::watch::Receiver<T>, T)> {
    rx.changed().await.ok()?;
    let next = rx.borrow_and_update().clone();
    Some((rx, next))
}

impl ClientTsnet {
    pub(crate) fn start(home: PathBuf, local_host_on: bool) -> Self {
        let supervisor = icebow_link::new_tsnet_supervisor(home.clone());
        let saved_cfg = icebow_link::load_tsnet_config(&home);
        supervisor.seed_config(saved_cfg.clone());
        let initial = supervisor.status();
        let client_owned = Arc::new(AtomicBool::new(!local_host_on));
        let op_gen = Arc::new(AtomicU64::new(1));
        let resuming = Arc::new(AtomicBool::new(false));
        let pending_again = Arc::new(AtomicBool::new(false));
        let pending_tsnet = Arc::new(AtomicBool::new(false));
        let (net_tx, mut net_rx) = tokio::sync::watch::channel(0_u64);
        let net_tx = Arc::new(net_tx);
        let this = Self {
            home: stored(home.clone()),
            supervisor: stored(supervisor.clone()),
            status: signal(initial),
            network_epoch: signal(0),
            client_owned: stored(client_owned),
            op_gen: stored(op_gen),
            last_targets: stored(Arc::new(std::sync::Mutex::new(None))),
        };

        // Single writer to `status`: consumes updates on `icebow_link`'s long-lived Tokio runtime.
        let status_sig = this.status;
        let mut rx = supervisor.watch_status();
        drop(spawn(async move {
            loop {
                let Some((next_rx, next_status)) = changed(rx).await else {
                    break;
                };
                rx = next_rx;
                status_sig.set(next_status);
            }
        }));

        // Single writer to `network_epoch`: bumps after `tsnet` + `iroh` finish rebinding.
        let epoch_sig = this.network_epoch;
        drop(spawn(async move {
            loop {
                let Some((next_rx, next_epoch)) = changed(net_rx).await else {
                    break;
                };
                net_rx = next_rx;
                epoch_sig.set(next_epoch);
            }
        }));

        if !local_host_on && saved_cfg.enabled && icebow_link::is_tsnet_available() {
            this.launch_client(saved_cfg, None, false);
        }

        let trigger_recovery = {
            let sup = supervisor;
            Arc::new(move |nudge_tsnet: bool| {
                if nudge_tsnet {
                    pending_tsnet.store(true, Ordering::Release);
                }
                if resuming.swap(true, Ordering::AcqRel) {
                    pending_again.store(true, Ordering::Release);
                    return;
                }
                let sup = sup.clone();
                let resuming = resuming.clone();
                let pending_again = pending_again.clone();
                let pending_tsnet = pending_tsnet.clone();
                let net_tx = net_tx.clone();
                icebow_link::spawn_on_link(async move {
                    loop {
                        pending_again.store(false, Ordering::Release);
                        let do_tsnet = pending_tsnet.swap(false, Ordering::AcqRel);
                        if do_tsnet {
                            let _ = tokio::time::timeout(RECOVERY_NUDGE_TIMEOUT, sup.network_change()).await;
                        }
                        let _ = tokio::time::timeout(RECOVERY_NUDGE_TIMEOUT, icebow_link::network_changed()).await;
                        net_tx.send_modify(|v| *v = v.wrapping_add(1));
                        if !pending_again.swap(false, Ordering::AcqRel) {
                            resuming.store(false, Ordering::Release);
                            if pending_again.swap(false, Ordering::AcqRel) && !resuming.swap(true, Ordering::AcqRel) {
                                continue;
                            }
                            break;
                        }
                    }
                });
            })
        };

        // Observe OS network route transitions (e.g. Wi-Fi <-> 5G, Home Wi-Fi <-> Personal Hotspot,
        // Wi-Fi SSID reassociation, or sustained offline -> online) so `tsnet` and cached `iroh`
        // endpoints rebind immediately and hosts reconnect on the fresh route, while ignoring
        // transient cellular handoff blips.
        {
            let tracker = stored(NetworkRouteTracker::default());
            let trigger = trigger_recovery.clone();
            effect(move || {
                let net = network();
                if tracker.with(|state| state.on_network(net.kind, net.expensive, Instant::now())) {
                    let st = untracked(|| status_sig.get());
                    trigger(should_nudge_tsnet(&st));
                }
            });
        }

        // On iOS/Android, OS suspension freezes in-process sockets; nudge `tsnet` and `iroh` when
        // returning from full background (or a prolonged inactive spell in case `Background` was
        // coalesced) so tunnels recover promptly before reconnecting hosts.
        if cfg!(any(target_os = "ios", target_os = "android")) {
            let tracker = stored(LifecycleRecoveryTracker::default());
            let trigger = trigger_recovery;
            effect(move || {
                let state = lifecycle();
                if tracker.with(|state_tracker| state_tracker.on_lifecycle(state, unix_ms())) {
                    let st = untracked(|| status_sig.get());
                    trigger(should_nudge_tsnet(&st));
                }
            });
        }

        this
    }

    pub(crate) fn status(self) -> EmbeddedTailscaleStatus {
        self.status.get()
    }

    pub(crate) fn network_epoch(self) -> u64 {
        self.network_epoch.get()
    }

    pub(crate) fn sync_allowed_targets(self) {
        if cfg!(any(target_os = "ios", target_os = "android")) {
            return;
        }
        let owned = self.client_owned.get();
        if !owned.load(Ordering::Acquire) {
            return;
        }
        let home = self.home.get();
        let supervisor = self.supervisor.get();
        let last_targets = self.last_targets.get();
        icebow_link::spawn_on_link(async move {
            let targets = collect_client_tsnet_targets(&home);
            {
                let mut prev = last_targets.lock().unwrap_or_else(|e| e.into_inner());
                if prev.as_ref() == Some(&targets) {
                    return;
                }
                *prev = Some(targets.clone());
            }
            supervisor.set_allowed_targets(targets).await;
        });
    }

    fn launch_client(self, cfg: icebow_link::TsnetConfig, auth_key: Option<String>, retry_lock: bool) {
        let supervisor = self.supervisor.get();
        let home = self.home.get();
        let owned = self.client_owned.get();
        let gen_counter = self.op_gen.get();
        let last_targets = self.last_targets.get();
        *last_targets.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let epoch = gen_counter.fetch_add(1, Ordering::AcqRel) + 1;

        icebow_link::spawn_on_link(async move {
            let attempts = if retry_lock { 8 } else { 1 };
            for attempt in 0..attempts {
                if !owned.load(Ordering::Acquire) || gen_counter.load(Ordering::Acquire) != epoch {
                    return;
                }
                match supervisor.start(cfg.clone(), auth_key.clone(), false).await {
                    Ok(()) => {
                        if !owned.load(Ordering::Acquire) || gen_counter.load(Ordering::Acquire) != epoch {
                            supervisor.stop().await;
                            return;
                        }
                        if !cfg!(any(target_os = "ios", target_os = "android")) {
                            let targets = collect_client_tsnet_targets(&home);
                            *last_targets.lock().unwrap_or_else(|e| e.into_inner()) = Some(targets.clone());
                            supervisor.set_allowed_targets(targets).await;
                        }
                        return;
                    }
                    Err(err) => {
                        let lock_busy = err.to_string().contains("already owns built-in Tailscale");
                        if lock_busy && attempt + 1 < attempts {
                            tokio::time::sleep(Duration::from_millis(250)).await;
                            continue;
                        }
                        return;
                    }
                }
            }
        });
    }

    pub(crate) fn set_enabled(self, enabled: bool) {
        let home = self.home.get();
        let mut cfg = icebow_link::load_tsnet_config(&home);
        cfg.enabled = enabled;
        let _ = icebow_link::save_tsnet_config(&home, &cfg);
        if enabled {
            self.launch_client(cfg, None, false);
        } else {
            self.stop_async();
        }
    }

    pub(crate) fn login(self, req: TailscaleLoginRequest) -> Result<(), String> {
        let home = self.home.get();
        let (cfg, auth_key) = icebow_link::apply_tsnet_login_config(&home, &req).map_err(|e| format!("{e:#}"))?;
        self.launch_client(cfg, auth_key, false);
        Ok(())
    }

    pub(crate) fn logout(self) {
        let home = self.home.get();
        let _ = icebow_link::clear_tsnet_config_on_logout(&home);
        let supervisor = self.supervisor.get();
        let gen_counter = self.op_gen.get();
        *self.last_targets.get().lock().unwrap_or_else(|e| e.into_inner()) = None;
        gen_counter.fetch_add(1, Ordering::AcqRel);
        icebow_link::spawn_on_link(async move {
            let _ = supervisor.logout().await;
        });
    }

    pub(crate) fn on_proxy_changed(self) {
        let owned = self.client_owned.get();
        if !owned.load(Ordering::Acquire) {
            return;
        }
        let supervisor = self.supervisor.get();
        let home = self.home.get();
        let last_targets = self.last_targets.get();
        *last_targets.lock().unwrap_or_else(|e| e.into_inner()) = None;
        icebow_link::spawn_on_link(async move {
            if supervisor.restart_for_proxy().await.is_ok() && !cfg!(any(target_os = "ios", target_os = "android")) {
                let targets = collect_client_tsnet_targets(&home);
                *last_targets.lock().unwrap_or_else(|e| e.into_inner()) = Some(targets.clone());
                supervisor.set_allowed_targets(targets).await;
            }
        });
    }

    /// Immediately marks client ownership inactive so no queued client launch can race with `icebowd`,
    /// then stops any running client-owned `icebow-tsnet` off the UI thread.
    pub(crate) async fn release_for_local_host(self) {
        self.client_owned.get().store(false, Ordering::Release);
        *self.last_targets.get().lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.op_gen.get().fetch_add(1, Ordering::AcqRel);
        let supervisor = self.supervisor.get();
        let _ = icebow_ground::off_thread(move || {
            icebow_link::block_on_link(supervisor.stop());
        })
        .await;
    }

    /// Re-arms client ownership after local `icebowd` stops (on desktop `set_local_host(false)`),
    /// retrying briefly while `icebowd` finishes releasing `<ICEBOW_HOME>/tsnet/owner.lock`.
    pub(crate) fn resume_after_local_host_stopped(self) {
        self.client_owned.get().store(true, Ordering::Release);
        let home = self.home.get();
        let cfg = icebow_link::load_tsnet_config(&home);
        if cfg.enabled && icebow_link::is_tsnet_available() {
            self.launch_client(cfg, None, true);
        }
    }

    fn stop_async(self) {
        let supervisor = self.supervisor.get();
        let gen_counter = self.op_gen.get();
        gen_counter.fetch_add(1, Ordering::AcqRel);
        icebow_link::spawn_on_link(async move {
            supervisor.stop().await;
        });
    }
}

fn collect_client_tsnet_targets(home: &Path) -> Vec<String> {
    let mut targets = Vec::new();
    for folder in icebow_link::others(home) {
        for place in icebow_link::reach_of(&folder) {
            if let Some(rest) = place.strip_prefix("tsnet:")
                && !targets.iter().any(|t| t == rest)
            {
                targets.push(rest.to_owned());
            }
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_recovery_triggers_on_interface_switch_hotspot_and_wifi_reassociation_not_brief_cellular_blip() {
        let t0 = Instant::now();

        // Cold start online must not trigger rebind.
        let mut cold = NetworkRouteTracker::default();
        assert!(!cold.on_network(NetworkKind::Unknown, false, t0));
        assert!(!cold.on_network(NetworkKind::Wifi, false, t0 + Duration::from_millis(10)));
        assert!(!cold.on_network(NetworkKind::Wifi, false, t0 + Duration::from_secs(1)));

        // Home Wi-Fi -> iPhone Personal Hotspot (Wifi -> Wifi, expensive false -> true) triggers immediately.
        assert!(cold.on_network(NetworkKind::Wifi, true, t0 + Duration::from_millis(1200)));
        // Staying on Hotspot does not re-trigger.
        assert!(!cold.on_network(NetworkKind::Wifi, true, t0 + Duration::from_millis(1400)));
        // Returning from Personal Hotspot -> Home Wi-Fi (expensive true -> false) triggers immediately.
        assert!(cold.on_network(NetworkKind::Wifi, false, t0 + Duration::from_millis(1600)));

        // Brief Wi-Fi drop (< 3s) followed by Wifi (switching SSIDs / joining hotspot) triggers immediately.
        assert!(!cold.on_network(NetworkKind::None, false, t0 + Duration::from_millis(1700)));
        assert!(cold.on_network(NetworkKind::Wifi, false, t0 + Duration::from_millis(1900)));

        // Genuine interface switches trigger immediately.
        assert!(cold.on_network(NetworkKind::Cellular, true, t0 + Duration::from_secs(2)));
        assert!(!cold.on_network(NetworkKind::Unknown, false, t0 + Duration::from_secs(3)));
        assert!(!cold.on_network(NetworkKind::Cellular, true, t0 + Duration::from_secs(4)));

        // Brief 5G <-> 4G offline blip (< 3s) returning to Cellular must NOT trigger rebind.
        assert!(!cold.on_network(NetworkKind::None, false, t0 + Duration::from_secs(5)));
        assert!(!cold.on_network(NetworkKind::Cellular, true, t0 + Duration::from_secs(6)));

        // Sustained offline (>= 3s) returning to Cellular MUST trigger rebind.
        assert!(!cold.on_network(NetworkKind::None, false, t0 + Duration::from_secs(10)));
        assert!(cold.on_network(NetworkKind::Cellular, true, t0 + Duration::from_secs(10) + BRIEF_OFFLINE_THRESHOLD));

        // Brief offline followed by a different interface (Cellular -> None -> Wifi) triggers immediately.
        assert!(!cold.on_network(NetworkKind::None, false, t0 + Duration::from_secs(20)));
        assert!(cold.on_network(NetworkKind::Wifi, false, t0 + Duration::from_secs(20) + Duration::from_millis(200)));

        // Cold start offline -> first online interface triggers recovery.
        let mut offline_first = NetworkRouteTracker::default();
        assert!(!offline_first.on_network(NetworkKind::None, false, t0));
        assert!(offline_first.on_network(NetworkKind::Cellular, true, t0 + Duration::from_millis(500)));

        // Wired -> Wifi triggers immediately.
        let mut wired = NetworkRouteTracker::default();
        assert!(!wired.on_network(NetworkKind::Wired, false, t0));
        assert!(wired.on_network(NetworkKind::Wifi, false, t0 + Duration::from_secs(1)));
    }

    #[test]
    fn lifecycle_recovery_triggers_after_background_or_prolonged_inactive_not_transient_inactive() {
        let mut tracker = LifecycleRecoveryTracker::default();
        let t0 = 1_000_000.0;

        // Cold launch Inactive -> Active and transient foreground Inactive blips must not trigger rebind.
        assert!(!tracker.on_lifecycle(Lifecycle::Inactive, t0));
        assert!(!tracker.on_lifecycle(Lifecycle::Active, t0 + 500.0));
        assert!(!tracker.on_lifecycle(Lifecycle::Inactive, t0 + 2_000.0));
        assert!(!tracker.on_lifecycle(Lifecycle::Active, t0 + 10_000.0));

        // Full backgrounding (often preceded/followed by Inactive on iOS) triggers once on Active.
        assert!(!tracker.on_lifecycle(Lifecycle::Inactive, t0 + 20_000.0));
        assert!(!tracker.on_lifecycle(Lifecycle::Background, t0 + 20_100.0));
        assert!(!tracker.on_lifecycle(Lifecycle::Inactive, t0 + 25_000.0));
        assert!(tracker.on_lifecycle(Lifecycle::Active, t0 + 25_200.0));
        assert!(!tracker.on_lifecycle(Lifecycle::Active, t0 + 25_300.0));

        // Prolonged wall-clock Inactive (e.g. Lock Screen / coalesced Background during sleep) triggers recovery.
        assert!(!tracker.on_lifecycle(Lifecycle::Inactive, t0 + 40_000.0));
        assert!(tracker.on_lifecycle(Lifecycle::Active, t0 + 40_000.0 + PROLONGED_INACTIVE_RECOVERY_MS));
        assert!(!tracker.on_lifecycle(Lifecycle::Active, t0 + 40_000.0 + PROLONGED_INACTIVE_RECOVERY_MS + 100.0));
    }
}
