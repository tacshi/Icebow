//! Which devices may reach this host and which computers it is paired with: a device is trusted
//! with a code or vouched for by a paired computer, and one removed here is disowned on the others.

use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Call, Computer, Device, DeviceId, EmbeddedTailscaleStatus, Event, HostId, MachineInfo, TailscaleLoginRequest,
    TailscaleStatus,
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    host::shared::{Change, Settings, Shared},
    host_log, vouch,
};

const DEVICE_NAME: usize = 40;

const UNASKED: &str = "unasked:";
const MOVES_UNASKED: &str = "moves-unasked:";
const PEER_INFO: &str = "peer-info:";
const VOUCHED: &str = "vouched:";
const VOUCHED_MOBILE: &str = "vouched-mobile:";
const VOUCHED_FOR: &str = "vouched-for:";
const PENDING_VOUCH: &str = "vouch-pending:";
const REFUSED: &str = "refused:";
const DISOWN: &str = "disown:";
const JOIN_PROOF_MAX_SKEW_MS: u64 = 5 * 60_000;
const DISOWN_AGAIN: Duration = Duration::from_secs(60);
const VOUCH_AGAIN: Duration = Duration::from_secs(15);
const PEER_LINK_EVERY: Duration = Duration::from_secs(15);
const PEER_LINK_MAX_BACKOFF: Duration = Duration::from_secs(300);
const REACH_SYNC_AGAIN: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PendingVouch {
    device: DeviceId,
    name: String,
    #[serde(default)]
    mobile_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub(crate) struct CachedPeerInfo {
    #[serde(default)]
    pub system: String,
    #[serde(default)]
    pub machine: MachineInfo,
    #[serde(default)]
    pub last_seen_ms: u64,
}
const TAILSCALE_TTL: Duration = Duration::from_secs(15);
/// Background health-tick TTL when Tailscale is running (avoids spawning `tailscale status --json`
/// every 30s while keeping routing changes timely).
const TAILSCALE_BG_ACTIVE_TTL: Duration = Duration::from_secs(60);
/// Background health-tick TTL when Tailscale is stopped/uninstalled and not the active relay mode.
const TAILSCALE_BG_IDLE_TTL: Duration = Duration::from_secs(300);
const NETWORK_CHANGE_COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Default)]
struct TailscaleCache {
    status: TailscaleStatus,
    checked_at: Option<Instant>,
    probing: bool,
    initialized: bool,
}

type ExtraTsnetTargetsFn = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

pub(in crate::host) struct Pairing {
    shared: Arc<Shared>,
    trusted: Devices,
    linked: RwLock<Option<icebow_link::Linked>>,
    tsnet: Arc<icebow_link::TsnetSupervisor>,
    extra_tsnet_targets: Mutex<Option<ExtraTsnetTargetsFn>>,
    tsnet_ops: tokio::sync::Mutex<()>,
    relays_changed: Arc<tokio::sync::Notify>,
    tailscale: Mutex<TailscaleCache>,
    last_network_change: Mutex<Option<Instant>>,
    here: Mutex<HashMap<DeviceId, u32>>,
    disowning: AtomicBool,
    vouching: AtomicBool,
    vouch_notify: Arc<tokio::sync::Notify>,
    peer_linking: AtomicBool,
    peer_notify: Arc<tokio::sync::Notify>,
    pending_reach_sync: Mutex<HashMap<HostId, u64>>,
    reach_sync_gen: AtomicU64,
    reach_syncing: AtomicBool,
    reach_sync_notify: Arc<tokio::sync::Notify>,
}

/// The devices this host trusts, in `devices`: each by its key on the link, with the name it
/// gave and the one a person gave it here. Only the one that [`Pairing`] has changes them.
pub(in crate::host) struct Devices {
    shared: Arc<Shared>,
    /// The keys of them all, once they were read: every word a device says asks for its own.
    keys: Mutex<Option<HashSet<DeviceId>>>,
}

impl Devices {
    pub(in crate::host) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, keys: Mutex::new(None) }
    }

    /// Every trusted device, the first paired first. None of them is marked here.
    fn all(&self) -> Result<Vec<Device>> {
        self.shared.store().read(|db| {
            let mut all =
                db.prepare("SELECT id, coalesce(given, name), added_ms FROM devices ORDER BY added_ms, id")?;
            let devices = all.query_map([], |row| {
                Ok(Device {
                    id: DeviceId(row.get(0)?),
                    name: row.get(1)?,
                    added_ms: row.get::<_, i64>(2)? as u64,
                    here: false,
                })
            })?;
            Ok(devices.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// What a trusted device is called, if it is trusted and called anything.
    pub(in crate::host) fn name_of(&self, device: &DeviceId) -> Option<String> {
        let name: Option<String> = self
            .shared
            .store()
            .read(|db| {
                Ok(db
                    .query_row("SELECT coalesce(given, name) FROM devices WHERE id = ?1", [&device.0], |row| row.get(0))
                    .optional()?)
            })
            .ok()
            .flatten();
        name.map(|name| name.trim().to_owned()).filter(|name| !name.is_empty())
    }

    fn trusts(&self, device: &DeviceId) -> bool {
        let mut keys = self.keys.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if keys.is_none() {
            *keys = self.all().ok().map(|all| all.into_iter().map(|device| device.id).collect());
        }
        keys.as_ref().is_some_and(|keys| keys.contains(device))
    }

    fn change<T>(&self, change: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>) -> Result<T> {
        // Held until it is written, so that the keys are not read as they were before.
        let mut keys = self.keys.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *keys = None;
        self.shared.store().write(change)
    }

    /// Trusts `device` under the name it gave, keeping a name a person gave it here.
    pub(in crate::host) fn trust(&self, device: &DeviceId, name: &str) -> Result<()> {
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        self.change(|tx| {
            tx.execute(
                "INSERT INTO devices (id, name, added_ms) VALUES (?1, ?2, ?3) ON CONFLICT (id) DO UPDATE SET name = ?2",
                rusqlite::params![device.0, name, now],
            )?;
            Ok(())
        })
    }

    /// Gives a trusted device a name here, or takes it back. Says whether the device is trusted.
    pub(in crate::host) fn rename(&self, device: &DeviceId, name: Option<&str>) -> Result<bool> {
        self.change(|tx| {
            Ok(tx.execute("UPDATE devices SET given = ?2 WHERE id = ?1", rusqlite::params![device.0, name])? > 0)
        })
    }

    /// Trusts `device` no more. Says whether it was trusted.
    fn untrust(&self, device: &DeviceId) -> Result<bool> {
        self.change(|tx| Ok(tx.execute("DELETE FROM devices WHERE id = ?1", [&device.0])? > 0))
    }
}

fn active_magic_dns(status: &TailscaleStatus) -> Option<String> {
    status.running.then(|| status.dns_name.clone()).flatten()
}

fn parsed_tailscale_ips(status: &TailscaleStatus) -> Vec<IpAddr> {
    status.ips.iter().filter_map(|raw| raw.trim().parse::<IpAddr>().ok()).collect()
}

fn active_tailscale_ips(status: &TailscaleStatus) -> Vec<IpAddr> {
    if !status.running {
        return Vec::new();
    }
    parsed_tailscale_ips(status)
}

/// Tailscale IPs and MagicDNS to advertise for `relays`.
///
/// Outside `Relays::Tailscale` (or when Tailscale is not installed), stopped Tailscale metadata is
/// never advertised. When the user explicitly selects `Relays::Tailscale`, a logged-in but stopped
/// Tailscale node's known tailnet IPs and MagicDNS are still included so peers and devices receive
/// its Tailscale address before the previous relay closes instead of being stranded on LAN-only
/// addresses.
fn tailscale_advert_for_relays(
    status: &TailscaleStatus,
    relays: &icebow_link::Relays,
) -> (Vec<IpAddr>, Option<String>) {
    if status.running {
        return (active_tailscale_ips(status), active_magic_dns(status));
    }
    if *relays == icebow_link::Relays::Tailscale && status.installed {
        return (parsed_tailscale_ips(status), status.dns_name.clone());
    }
    (Vec::new(), None)
}

fn tsnet_entries_from_embedded(status: &EmbeddedTailscaleStatus) -> Vec<String> {
    if !status.is_running() {
        return Vec::new();
    }
    let port = icebow_link::ICEBOW_TSNET_PORT;
    let mut out = Vec::new();
    for raw in &status.ips {
        if let Ok(ip) = raw.trim().parse::<IpAddr>() {
            let entry = match ip.to_canonical() {
                IpAddr::V4(v4) => format!("tsnet:{v4}:{port}"),
                IpAddr::V6(v6) => format!("tsnet:[{v6}]:{port}"),
            };
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
    }
    if let Some(dns) = &status.dns_name {
        let trimmed = dns.trim().trim_end_matches('.').to_ascii_lowercase();
        if !trimmed.is_empty() && trimmed.contains('.') {
            let entry = format!("tsnet:{trimmed}:{port}");
            if !out.contains(&entry) {
                out.push(entry);
            }
        }
    }
    out
}

fn can_reuse_switch_tailscale_cache(cache: &TailscaleCache) -> bool {
    cache.initialized && cache.status.running && cache.checked_at.is_some_and(|at| at.elapsed() < TAILSCALE_TTL)
}

impl Pairing {
    pub(in crate::host) fn new(shared: Arc<Shared>) -> Arc<Self> {
        let tsnet = icebow_link::new_tsnet_supervisor(shared.home().to_path_buf());
        Arc::new(Self {
            trusted: Devices::new(shared.clone()),
            shared,
            linked: RwLock::new(None),
            tsnet,
            extra_tsnet_targets: Mutex::new(None),
            tsnet_ops: tokio::sync::Mutex::new(()),
            relays_changed: Arc::new(tokio::sync::Notify::new()),
            tailscale: Mutex::new(TailscaleCache::default()),
            last_network_change: Mutex::new(None),
            here: Mutex::new(HashMap::new()),
            disowning: AtomicBool::new(false),
            vouching: AtomicBool::new(false),
            vouch_notify: Arc::new(tokio::sync::Notify::new()),
            peer_linking: AtomicBool::new(false),
            peer_notify: Arc::new(tokio::sync::Notify::new()),
            pending_reach_sync: Mutex::new(HashMap::new()),
            reach_sync_gen: AtomicU64::new(0),
            reach_syncing: AtomicBool::new(false),
            reach_sync_notify: Arc::new(tokio::sync::Notify::new()),
        })
    }

    pub(in crate::host) fn tsnet(&self) -> Arc<icebow_link::TsnetSupervisor> {
        self.tsnet.clone()
    }

    pub(in crate::host) fn begin_tsnet(self: &Arc<Self>, relays: icebow_link::Relays) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let this = self.clone();
        let mut status_rx = self.tsnet.watch_status();
        handle.spawn(async move {
            loop {
                if status_rx.changed().await.is_err() {
                    break;
                }
                let embedded = status_rx.borrow_and_update().clone();
                let tsnet_entries = tsnet_entries_from_embedded(&embedded);
                let reach_changed = if let Some(linked) = this.linked_ref() {
                    let (ips, dns) = {
                        let cache = this.tailscale.lock().unwrap_or_else(|e| e.into_inner());
                        tailscale_advert_for_relays(&cache.status, linked.relays())
                    };
                    linked.set_tailscale_with_tsnet(ips, dns, tsnet_entries)
                } else {
                    false
                };
                if reach_changed {
                    this.sync_reach_to_peers();
                    this.peer_notify.notify_one();
                }
                this.tell(Change::Settings);
            }
        });

        let cfg = icebow_link::load_tsnet_config(self.shared.home());
        self.tsnet.seed_config(cfg.clone());
        if cfg.enabled {
            let this = self.clone();
            let fallback_listen = relays == icebow_link::Relays::Tailscale;
            handle.spawn(async move {
                let _guard = this.tsnet_ops.lock().await;
                let live_cfg = icebow_link::load_tsnet_config(this.shared.home());
                if !live_cfg.enabled {
                    return;
                }
                let listen = this.should_tsnet_listen(fallback_listen);
                if let Err(err) = this.tsnet.start(live_cfg, None, listen).await {
                    host_log!("built-in Tailscale failed to start on boot: {err:#}");
                }
                this.push_allowed_peer_tsnet_targets().await;
                this.tell(Change::Settings);
            });
        }
    }

    fn should_tsnet_listen(&self, fallback: bool) -> bool {
        self.linked_ref().map_or(fallback, |linked| *linked.relays() == icebow_link::Relays::Tailscale)
    }

    pub(in crate::host) async fn shutdown_tsnet(&self) {
        // Bound waiting on `tsnet_ops` so a slow/stalled start or restart cannot block `SIGTERM`.
        let _guard = tokio::time::timeout(Duration::from_millis(800), self.tsnet_ops.lock()).await.ok();
        let _ = tokio::time::timeout(Duration::from_millis(1500), self.tsnet.stop()).await;
    }

    pub(in crate::host) async fn set_tsnet_enabled(&self, enabled: bool, fallback_listen: bool) -> Result<()> {
        let _guard = self.tsnet_ops.lock().await;
        let mut cfg = icebow_link::load_tsnet_config(self.shared.home());
        cfg.enabled = enabled;
        icebow_link::save_tsnet_config(self.shared.home(), &cfg)?;
        let res = if enabled {
            let listen = self.should_tsnet_listen(fallback_listen);
            let r = self.tsnet.start(cfg, None, listen).await;
            if r.is_ok() {
                self.push_allowed_peer_tsnet_targets().await;
            }
            r
        } else {
            self.tsnet.stop().await;
            Ok(())
        };
        if let Err(ref err) = res {
            host_log!("built-in Tailscale toggle ({enabled}) failed: {err:#}");
        }
        self.tell(Change::Settings);
        res
    }

    pub(in crate::host) async fn tsnet_login(&self, req: TailscaleLoginRequest, fallback_listen: bool) -> Result<()> {
        let _guard = self.tsnet_ops.lock().await;
        let (cfg, auth_key) = icebow_link::apply_tsnet_login_config(self.shared.home(), &req)?;
        let listen = self.should_tsnet_listen(fallback_listen);
        let res = self.tsnet.start(cfg, auth_key, listen).await;
        if res.is_ok() {
            self.push_allowed_peer_tsnet_targets().await;
        } else if let Err(ref err) = res {
            host_log!("built-in Tailscale login failed: {err:#}");
        }
        self.tell(Change::Settings);
        res
    }

    pub(in crate::host) async fn tsnet_logout(&self) -> Result<()> {
        let _guard = self.tsnet_ops.lock().await;
        icebow_link::clear_tsnet_config_on_logout(self.shared.home())?;
        let res = self.tsnet.logout().await;
        if let Err(ref err) = res {
            host_log!("built-in Tailscale logout failed: {err:#}");
        }
        self.tell(Change::Settings);
        res
    }

    pub(in crate::host) fn on_proxy_changed(self: &Arc<Self>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let this = self.clone();
            handle.spawn(async move {
                let _guard = this.tsnet_ops.lock().await;
                if let Err(err) = this.tsnet.restart_for_proxy().await {
                    host_log!("built-in Tailscale proxy restart failed: {err:#}");
                }
            });
        }
    }

    pub(in crate::host) fn sync_tsnet_listener(self: &Arc<Self>, relays: &icebow_link::Relays) {
        let listen = *relays == icebow_link::Relays::Tailscale;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let this = self.clone();
            handle.spawn(async move {
                let _guard = this.tsnet_ops.lock().await;
                if let Err(err) = this.tsnet.set_listening(listen).await {
                    host_log!("built-in Tailscale listener sync ({listen}) failed: {err:#}");
                }
                this.push_allowed_peer_tsnet_targets().await;
            });
        }
    }

    pub(in crate::host) fn tsnet_supervisor(&self) -> Arc<icebow_link::TsnetSupervisor> {
        self.tsnet.clone()
    }

    pub(in crate::host) fn set_extra_tsnet_targets(&self, provider: Arc<dyn Fn() -> Vec<String> + Send + Sync>) {
        *self.extra_tsnet_targets.lock().unwrap_or_else(|e| e.into_inner()) = Some(provider);
        self.spawn_push_allowed_targets();
    }

    pub(in crate::host) fn sync_allowed_tsnet_targets(&self) {
        self.spawn_push_allowed_targets();
    }

    fn spawn_push_allowed_targets(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let targets = self.collect_peer_tsnet_targets();
        let tsnet = self.tsnet.clone();
        handle.spawn(async move {
            tsnet.set_allowed_targets(targets).await;
        });
    }

    fn collect_peer_tsnet_targets(&self) -> Vec<String> {
        let mut targets = Vec::new();
        for computer in self.computers() {
            for place in computer.reach {
                if let Some(rest) = place.strip_prefix("tsnet:")
                    && is_valid_peer_tsnet_target(rest)
                    && !targets.iter().any(|t| t == rest)
                {
                    targets.push(rest.to_owned());
                }
            }
        }
        let extra_provider = self.extra_tsnet_targets.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(provider) = extra_provider {
            for target in provider() {
                if !targets.iter().any(|t| t == &target) {
                    targets.push(target);
                }
            }
        }
        targets
    }

    async fn push_allowed_peer_tsnet_targets(&self) {
        let targets = self.collect_peer_tsnet_targets();
        self.tsnet.set_allowed_targets(targets).await;
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    pub(in crate::host) fn linked_ref(&self) -> Option<icebow_link::Linked> {
        self.linked.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(in crate::host) fn linked(self: &Arc<Self>, linked: icebow_link::Linked) {
        let (cached_ips, cached_dns) = {
            let cache = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
            tailscale_advert_for_relays(&cache.status, linked.relays())
        };
        let tsnet_entries = tsnet_entries_from_embedded(&self.tsnet.status());
        let _ = linked.set_tailscale_with_tsnet(cached_ips, cached_dns, tsnet_entries);
        *self.linked.write().unwrap_or_else(|e| e.into_inner()) = Some(linked);
        self.tell(Change::Settings);
        self.refresh_tailscale(true, TAILSCALE_TTL);
        self.vouch_later();
        self.maintain_peer_links();
        self.peer_notify.notify_one();
    }

    /// Drops the host's handle to the closing [`icebow_link::Linked`] so its underlying UDP socket
    /// is released before the supervisor rebinds `host.port`.
    pub(in crate::host) fn unlinked(&self) {
        *self.linked.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(in crate::host) fn relays_changed(&self) -> Arc<tokio::sync::Notify> {
        self.relays_changed.clone()
    }

    pub(in crate::host) fn notify_relays_changed(&self) {
        self.relays_changed.notify_one();
    }

    pub(in crate::host) fn watch_reach(&self) -> Option<tokio::sync::watch::Receiver<Vec<String>>> {
        self.linked_ref().map(|linked| linked.watch_reach())
    }

    pub(in crate::host) fn network_change(&self) {
        let Some(linked) = self.linked_ref() else { return };
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let mut last = self.last_network_change.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|at| at.elapsed() < NETWORK_CHANGE_COOLDOWN) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        // Only nudge iroh here: desktop `icebow-tsnet` watches OS network changes natively via
        // Tailscale's `netmon`. Calling `tsnet.network_change()` from `Host::in_front()` (which
        // runs on every `Call::Subscribe` / `Call::InFront`) invokes `magicsock.Rebind()`, closing
        // UDP sockets and dropping active DERP tunnels — especially behind a local HTTP/SOCKS
        // proxy where `LocalAddr()` is `127.0.0.1` — which immediately severs newly connected
        // remote Tailscale clients.
        handle.spawn(async move {
            linked.network_change().await;
        });
    }

    fn refresh_tailscale(self: &Arc<Self>, force: bool, min_ttl: Duration) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let endpoint_ips = self.linked_ref().map(|l| l.tailnet()).unwrap_or_default();
        {
            let mut cache = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
            if cache.probing {
                return;
            }
            if !force && cache.checked_at.is_some_and(|at| at.elapsed() < min_ttl) {
                return;
            }
            cache.probing = true;
        }
        let this = self.clone();
        handle.spawn(async move {
            let detected = tokio::task::spawn_blocking(move || icebow_link::detect_tailscale(&endpoint_ips))
                .await
                .unwrap_or_default();
            let (changed, routing_changed) = {
                let mut cache = this.tailscale.lock().unwrap_or_else(|e| e.into_inner());
                let changed = cache.status != detected;
                let routing_changed =
                    cache.initialized && (cache.status.running != detected.running || cache.status.ips != detected.ips);
                cache.status = detected.clone();
                cache.checked_at = Some(Instant::now());
                cache.probing = false;
                cache.initialized = true;
                (changed, routing_changed)
            };
            let mut reach_changed = false;
            if let Some(linked) = this.linked_ref() {
                let (ips, dns) = tailscale_advert_for_relays(&detected, linked.relays());
                reach_changed = linked.set_tailscale(ips, dns);
                if routing_changed {
                    linked.network_change().await;
                }
            }
            if reach_changed {
                this.sync_reach_to_peers();
            }
            if routing_changed {
                this.reach_sync_notify.notify_one();
            }
            if routing_changed || reach_changed {
                this.peer_notify.notify_one();
            }
            if changed {
                this.tell(Change::Settings);
            }
        });
    }

    pub(in crate::host) async fn tailscale_for_switch(self: &Arc<Self>) -> (Vec<IpAddr>, Option<String>, Vec<String>) {
        let endpoint_ips = self.linked_ref().map(|l| l.tailnet()).unwrap_or_default();
        let cached = {
            let cache = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
            can_reuse_switch_tailscale_cache(&cache)
                .then(|| icebow_link::merge_tailscale_ips(cache.status.clone(), &endpoint_ips))
        };
        let status = match cached {
            Some(status) => status,
            None => {
                let detected = tokio::task::spawn_blocking(move || icebow_link::detect_tailscale(&endpoint_ips))
                    .await
                    .unwrap_or_default();
                let mut cache = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
                cache.status = detected.clone();
                cache.checked_at = Some(Instant::now());
                cache.initialized = true;
                detected
            }
        };
        let (ips, dns) = tailscale_advert_for_relays(&status, &icebow_link::Relays::Tailscale);
        let tsnet_entries = tsnet_entries_from_embedded(&self.tsnet.status());
        (ips, dns, tsnet_entries)
    }

    pub(in crate::host) fn poll_tailscale(self: &Arc<Self>) {
        let in_tailscale_mode = self.linked_ref().is_some_and(|l| matches!(l.relays(), icebow_link::Relays::Tailscale));
        let running = self.tailscale.lock().unwrap_or_else(|e| e.into_inner()).status.running;
        let ttl = if in_tailscale_mode || running { TAILSCALE_BG_ACTIVE_TTL } else { TAILSCALE_BG_IDLE_TTL };
        self.refresh_tailscale(false, ttl);
    }

    pub(in crate::host) fn tailscale(self: &Arc<Self>) -> TailscaleStatus {
        let endpoint_ips = self.linked_ref().map(|l| l.tailnet()).unwrap_or_default();
        let mut status = {
            let cache = self.tailscale.lock().unwrap_or_else(|e| e.into_inner());
            icebow_link::merge_tailscale_ips(cache.status.clone(), &endpoint_ips)
        };
        status.embedded = Some(self.tsnet.status());
        self.refresh_tailscale(false, TAILSCALE_TTL);
        status
    }

    pub(in crate::host) fn tailnet(&self) -> Vec<String> {
        let linked = self.linked_ref().map(|l| l.tailnet()).unwrap_or_default();
        linked.iter().map(ToString::to_string).collect()
    }

    pub(in crate::host) fn computers(&self) -> Vec<Computer> {
        let computer = |folder: std::path::PathBuf| {
            let id = icebow_link::host_of(&folder)?;
            let name = icebow_link::host_name(&folder).unwrap_or_else(|| "Another computer".to_owned());
            let (unasked, moves_unasked) = (self.unasked(&id), self.moves_unasked(&id));
            Some(Computer { unasked, moves_unasked, reach: icebow_link::reach_of(&folder), id, name })
        };
        icebow_link::others(self.shared.home()).into_iter().filter_map(computer).collect()
    }

    pub(in crate::host) fn unasked(&self, computer: &HostId) -> bool {
        self.is_let(UNASKED, computer)
    }

    pub(in crate::host) fn set_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        self.lets(UNASKED, computer, unasked)
    }

    /// Whether leads here move teammates to `computer` without asking the person: allowed apart from
    /// starting sessions there.
    pub(in crate::host) fn moves_unasked(&self, computer: &HostId) -> bool {
        self.is_let(MOVES_UNASKED, computer)
    }

    pub(in crate::host) fn set_moves_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        self.lets(MOVES_UNASKED, computer, unasked)
    }

    fn is_let(&self, what: &str, computer: &HostId) -> bool {
        Settings::read(&self.shared, |s| s.get(&format!("{what}{}", computer.0))).ok().flatten().is_some()
    }

    fn lets(&self, what: &str, computer: &HostId, unasked: bool) -> Result<()> {
        let key = format!("{what}{}", computer.0);
        Settings::write(&self.shared, |s| if unasked { s.set(&key, "yes") } else { s.unset(&key) })
    }

    pub(in crate::host) fn remember_peer_info(
        &self,
        computer: &HostId,
        system: &str,
        machine: &MachineInfo,
        last_seen_ms: u64,
    ) {
        let cached = CachedPeerInfo { system: system.to_owned(), machine: machine.clone(), last_seen_ms };
        if let Ok(encoded) = serde_json::to_string(&cached) {
            let key = format!("{PEER_INFO}{}", computer.0);
            let _ = Settings::write(&self.shared, |s| s.set(&key, &encoded));
        }
    }

    pub(in crate::host) fn cached_peer_info(&self, computer: &HostId) -> Option<CachedPeerInfo> {
        let key = format!("{PEER_INFO}{}", computer.0);
        let raw = Settings::read(&self.shared, |s| s.get(&key)).ok().flatten()?;
        serde_json::from_str(&raw).ok()
    }

    pub(in crate::host) async fn reach(&self) -> Result<Value> {
        let Some(linked) = self.linked_ref() else { bail!("This host does not take other devices.") };
        Ok(json!({ "host": linked.host, "reach": linked.reach().await, "name": Settings::host_name(&self.shared) }))
    }

    pub(in crate::host) fn whereabouts(&self) -> Option<impl Future<Output = Option<Vec<String>>> + Send + 'static> {
        let linked = self.linked_ref()?;
        Some(async move { linked.whereabouts().await })
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) fn join(
        &self,
        asking: &DeviceId,
        host: &HostId,
        reach: &[String],
        name: &str,
        allowed_screen: Option<&DeviceId>,
        proof: Option<&str>,
        proof_ts_ms: Option<u64>,
    ) -> Result<DeviceId> {
        let own_host_id = self
            .linked_ref()
            .map(|linked| linked.host)
            .or_else(|| icebow_link::own_host(self.shared.home()))
            .context("This host does not have an identity key yet.")?;
        if own_host_id == *host {
            bail!("That is this computer itself.")
        }
        if !icebow_link::valid_host(host) {
            bail!("That is not a valid computer address.")
        }
        if Settings::read(&self.shared, |s| s.get(&format!("{VOUCHED_MOBILE}{}", asking.0)))?.is_some() {
            bail!("A vouched mobile device cannot register as a computer.")
        }
        let now_ms =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        let (Some(sig_hex), Some(ts_ms)) = (proof, proof_ts_ms) else {
            bail!("Missing cryptographic proof of host identity for `hosts.join`.")
        };
        if now_ms.abs_diff(ts_ms) > JOIN_PROOF_MAX_SKEW_MS {
            bail!("The computer pairing proof has expired; check both computers' clocks and try again.")
        }
        if !icebow_link::verify_host_join_proof(&own_host_id, asking, allowed_screen, host, reach, name, ts_ms, sig_hex)
        {
            bail!("Invalid cryptographic proof of host identity for `hosts.join`.")
        }
        let folder = icebow_link::other(self.shared.home(), host);
        let existing_screen = icebow_link::screen_of(&folder);
        let same_computer = icebow_link::paired(&folder)
            && (existing_screen.as_ref() == Some(asking) || (existing_screen.is_some() && asking.0 == host.0));
        if icebow_link::paired(&folder) && !same_computer && existing_screen.is_some() {
            bail!("That computer is already paired with this host.")
        }
        if vouch::computer_screened_by(self.shared.home(), asking).is_some_and(|other| other != *host) {
            bail!("This device already belongs to another computer.")
        }
        let fresh = self
            .trusted
            .all()?
            .into_iter()
            .find(|device| device.id == *asking)
            .is_some_and(|device| now_ms.saturating_sub(device.added_ms) <= 60_000);
        if !same_computer && (!icebow_link::paired(&folder) || existing_screen.is_none()) && !fresh {
            bail!("A computer can only be joined right after it is paired.")
        }
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        let screen = if same_computer {
            icebow_link::keep_reach(&folder, host, reach);
            icebow_link::keep_host_name(&folder, name.trim());
            icebow_link::device_of(&folder)?
        } else {
            let screen = icebow_link::pair_with(&folder, host, reach, name.trim())?;
            icebow_link::keep_screen(&folder, asking);
            screen
        };
        self.tell_devices();
        self.spawn_push_allowed_targets();
        self.peer_notify.notify_one();
        Ok(screen)
    }

    pub(in crate::host) fn trust_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        self.trusted.trust(device, name.trim())?;
        self.tell_devices();
        self.peer_notify.notify_one();
        Ok(())
    }

    pub(in crate::host) async fn invite(&self) -> Result<Value> {
        let Some(linked) = self.linked_ref() else { bail!("This host does not take other devices.") };
        let invitation = linked.invite().await;
        Ok(json!({ "code": invitation.code.digits(), "long": invitation.long.to_text() }))
    }

    /// Spends the code last given by [`Self::invite`] on who typed it, or tells how many tries are left.
    pub(super) fn take_code(&self, typed: &str) -> Result<(), u8> {
        self.linked_ref().map_or(Err(0), |linked| linked.take_code(typed))
    }

    fn trusts_paired_host(&self, device: &DeviceId) -> bool {
        let host_id = HostId(device.0.clone());
        if !icebow_link::valid_host(&host_id) {
            return false;
        }
        let folder = icebow_link::other(self.shared.home(), &host_id);
        if icebow_link::awaiting_vouch(&folder) || icebow_link::host_of(&folder).as_ref() != Some(&host_id) {
            return false;
        }
        let Some(screen) = icebow_link::screen_of(&folder) else {
            return false;
        };
        self.trusted.trusts(&screen)
    }

    pub(in crate::host) fn trusts(&self, device: &DeviceId) -> bool {
        self.trusted.trusts(device) || self.trusts_paired_host(device)
    }

    pub(in crate::host) fn devices(&self) -> Result<Vec<Device>> {
        let here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut devices = self.trusted.all()?;
        for device in &mut devices {
            let host_here = vouch::computer_screened_by(self.shared.home(), &device.id)
                .is_some_and(|computer| here.contains_key(&DeviceId(computer.0)));
            device.here = here.contains_key(&device.id) || host_here;
        }
        Ok(devices)
    }

    fn tell_devices(&self) {
        if let (Ok(devices), Ok(seq)) = (self.devices(), self.shared.store().place()) {
            self.tell(Change::Shell(Event::Devices { seq, devices }));
        }
    }

    pub(in crate::host) fn present(self: &Arc<Self>, device: &DeviceId, came: bool) {
        let mut here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let connections = here.entry(device.clone()).or_default();
        *connections = if came { *connections + 1 } else { connections.saturating_sub(1) };
        if *connections == 0 {
            here.remove(device);
        }
        drop(here);
        self.tell_devices();
        if came && vouch::computer_screened_by(self.shared.home(), device).is_some() {
            self.vouch_notify.notify_one();
            self.vouch_later();
            self.disown_later();
            self.reach_sync_notify.notify_one();
        }
    }

    pub(in crate::host) fn name_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        let name = name.trim();
        if name.chars().count() > DEVICE_NAME {
            bail!("That name is too long: a device's name is {DEVICE_NAME} characters at most.")
        }
        if !self.trusted.rename(device, Some(name).filter(|name| !name.is_empty()))? {
            bail!("That device is not paired with this host.")
        }
        self.tell_devices();
        Ok(())
    }

    pub(in crate::host) fn remove_device(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        Settings::write(&self.shared, |s| {
            let vouched = s.get(&format!("{VOUCHED}{}", device.0))?;
            if let Some((computer, of)) = vouched.as_deref().and_then(|vouched| vouched.split_once(' ')) {
                s.set(&format!("{REFUSED}{computer}:{of}"), "")?;
            }
            Ok(())
        })?;
        self.untrust(device)
    }

    fn untrust(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        if !self.trusted.untrust(device)? {
            bail!("That device is not paired with this host.")
        }
        if let Some(linked) = self.linked_ref() {
            linked.disconnect(device);
        }
        self.forget_vouched(device)?;
        if let Some(computer) = vouch::computer_screened_by(self.shared.home(), device) {
            if let Some(linked) = self.linked_ref() {
                linked.disconnect(&DeviceId(computer.0.clone()));
            }
            let folder = icebow_link::other(self.shared.home(), &computer);
            let _ = std::fs::remove_dir_all(&folder);
            let vouched: Vec<DeviceId> = Settings::read(&self.shared, |s| s.under(VOUCHED))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(key, value)| {
                    let (by, _) = value.split_once(' ')?;
                    (by == computer.0).then_some(key.strip_prefix(VOUCHED)?).map(|id| DeviceId(id.to_owned()))
                })
                .collect();
            for other in vouched {
                let _ = self.untrust(&other);
            }
        }
        self.tell_devices();
        self.spawn_push_allowed_targets();
        let computers = self.computers();
        if !computers.is_empty() {
            Settings::write(&self.shared, |s| {
                for computer in &computers {
                    let _ = s.unset(&format!("{PENDING_VOUCH}{}:{}", computer.id.0, device.0));
                    s.set(&format!("{DISOWN}{}:{}", computer.id.0, device.0), "")?;
                }
                Ok(())
            })?;
        }
        self.disown_later();
        Ok(())
    }

    fn forget_vouched(&self, device: &DeviceId) -> Result<()> {
        Settings::write(&self.shared, |s| {
            let _ = s.unset(&format!("{VOUCHED_MOBILE}{}", device.0));
            if let Some(vouched) = s.get(&format!("{VOUCHED}{}", device.0))? {
                let (computer, of) = vouched.split_once(' ').unwrap_or_default();
                let key = format!("{VOUCHED_FOR}{computer}:{of}");
                let mut kept = Self::vouched_list(s.get(&key)?.as_deref());
                kept.retain(|id| id != &device.0);
                if kept.is_empty() {
                    s.unset(&key)?;
                } else {
                    s.set(&key, &serde_json::to_string(&kept)?)?;
                }
                s.unset(&format!("{VOUCHED}{}", device.0))?;
            }
            Ok(())
        })
    }

    fn vouched_list(raw: Option<&str>) -> Vec<String> {
        let Some(raw) = raw.filter(|raw| !raw.is_empty()) else { return Vec::new() };
        serde_json::from_str::<Vec<String>>(raw).unwrap_or_else(|_| vec![raw.to_owned()])
    }

    pub(in crate::host) async fn introduce(
        self: &Arc<Self>,
        of: &DeviceId,
        computer: &HostId,
        device: &DeviceId,
        name: &str,
    ) -> Result<(bool, Vec<String>)> {
        let Some(there) = self.computers().into_iter().find(|known| known.id == *computer) else {
            bail!("This computer is not paired with that one.")
        };
        if !icebow_link::valid_host(&HostId(device.0.clone())) {
            bail!("That is not a valid device key.")
        }
        let cleaned_name = name.trim().to_owned();
        let mobile_only = vouch::computer_screened_by(self.shared.home(), of).is_none();
        let vouch = Call::Vouch { device: device.clone(), name: cleaned_name.clone(), of: of.clone(), mobile_only };
        let host_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let pending_key = format!("{PENDING_VOUCH}{}:{}", computer.0, of.0);
        let delivered = vouch::deliver(self.shared.home(), computer, host_name, vouch).await?;
        let fresh_reach = icebow_link::reach_of(&icebow_link::other(self.shared.home(), computer));
        match delivered {
            icebow_client::Delivered::Taken(_) => {
                let _ = Settings::write(&self.shared, |s| s.unset(&pending_key));
                crate::host_log!("vouched {cleaned_name} to {}", there.name);
                Ok((false, fresh_reach))
            }
            icebow_client::Delivered::Refused(why) => {
                crate::host_log!("{} refused vouch for {cleaned_name}: {why}", there.name);
                bail!("{} did not take this device: {why}", there.name)
            }
            icebow_client::Delivered::Unreached(why) => {
                crate::host_log!("queued pending vouch for {cleaned_name} to {} ({why})", there.name);
                let payload =
                    serde_json::to_string(&PendingVouch { device: device.clone(), name: cleaned_name, mobile_only })?;
                Settings::write(&self.shared, |s| s.set(&pending_key, &payload))?;
                self.vouch_notify.notify_one();
                self.vouch_later();
                self.peer_notify.notify_one();
                Ok((true, fresh_reach))
            }
        }
    }

    pub(in crate::host) fn vouch_later(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let has_pending = Settings::read(&self.shared, |s| s.under(PENDING_VOUCH)).is_ok_and(|p| !p.is_empty());
        if !has_pending || self.vouching.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        handle.spawn(async move {
            loop {
                let kept = Settings::read(&host.shared, |s| s.under(PENDING_VOUCH)).unwrap_or_default();
                let known: Vec<HostId> = host.computers().into_iter().map(|computer| computer.id).collect();
                let host_name = Settings::host_name(&host.shared).unwrap_or_else(|| "Another computer".to_owned());
                for (key, raw) in &kept {
                    let (computer, of) = key[PENDING_VOUCH.len()..].split_once(':').unwrap_or_default();
                    let computer = HostId(computer.to_owned());
                    let of_id = DeviceId(of.to_owned());
                    let Ok(pending) = serde_json::from_str::<PendingVouch>(raw) else {
                        let _ = Settings::write(&host.shared, |s| s.unset(key));
                        continue;
                    };
                    if !known.contains(&computer) || !host.trusts(&of_id) {
                        let _ = Settings::write(&host.shared, |s| s.unset(key));
                        continue;
                    }
                    let target_name = pending.name.clone();
                    let mobile_only =
                        pending.mobile_only || vouch::computer_screened_by(host.shared.home(), &of_id).is_none();
                    let call = Call::Vouch { device: pending.device, name: pending.name, of: of_id, mobile_only };
                    let settled = match vouch::deliver(host.shared.home(), &computer, host_name.clone(), call).await {
                        Ok(icebow_client::Delivered::Taken(_)) => {
                            crate::host_log!("delivered queued vouch for {target_name} to {}", computer.0);
                            true
                        }
                        Ok(icebow_client::Delivered::Refused(why)) => {
                            crate::host_log!("queued vouch for {target_name} to {} refused: {why}", computer.0);
                            true
                        }
                        Ok(icebow_client::Delivered::Unreached(_)) | Err(_) => false,
                    };
                    if settled {
                        let _ = Settings::write(&host.shared, |s| s.unset(key));
                    }
                }
                let left = |host: &Pairing| {
                    Settings::read(&host.shared, |s| s.under(PENDING_VOUCH)).is_ok_and(|left| !left.is_empty())
                };
                if !left(&host) {
                    host.vouching.store(false, Ordering::Release);
                    if !left(&host) || host.vouching.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                tokio::select! {
                    _ = tokio::time::sleep(VOUCH_AGAIN) => {}
                    _ = host.vouch_notify.notified() => {}
                }
            }
        });
    }

    pub(in crate::host) fn vouch(
        &self,
        by: &DeviceId,
        device: &DeviceId,
        name: &str,
        of: &DeviceId,
        mobile_only: bool,
    ) -> Result<()> {
        let Some(computer) = vouch::computer_screened_by(self.shared.home(), by) else {
            bail!("Only a computer this host is paired with can vouch for a device.")
        };
        if !icebow_link::valid_host(&HostId(device.0.clone())) {
            bail!("That is not a valid device key.")
        }
        if Settings::read(&self.shared, |s| s.get(&format!("{REFUSED}{}:{}", computer.0, of.0)))?.is_some() {
            let here = Settings::host_name(&self.shared).unwrap_or_else(|| "this computer".to_owned());
            bail!("That device was removed on {here}. It can be paired there again with a code.")
        }
        self.trusted.trust(device, name.trim())?;
        Settings::write(&self.shared, |s| {
            s.set(&format!("{VOUCHED}{}", device.0), &format!("{} {}", computer.0, of.0))?;
            let mobile_key = format!("{VOUCHED_MOBILE}{}", device.0);
            if mobile_only {
                s.set(&mobile_key, "yes")?;
            } else {
                s.unset(&mobile_key)?;
            }
            let key = format!("{VOUCHED_FOR}{}:{}", computer.0, of.0);
            let mut kept = Self::vouched_list(s.get(&key)?.as_deref());
            if !kept.contains(&device.0) {
                kept.push(device.0.clone());
            }
            s.set(&key, &serde_json::to_string(&kept)?)
        })?;
        self.tell_devices();
        Ok(())
    }

    pub(in crate::host) fn disown(self: &Arc<Self>, by: &DeviceId, of: &DeviceId) -> Result<()> {
        let Some(computer) = vouch::computer_screened_by(self.shared.home(), by) else {
            bail!("Only a computer this host is paired with can take back a device.")
        };
        let raw = Settings::write(&self.shared, |s| {
            s.unset(&format!("{REFUSED}{}:{}", computer.0, of.0))?;
            s.get(&format!("{VOUCHED_FOR}{}:{}", computer.0, of.0))
        })?;
        for device in Self::vouched_list(raw.as_deref()) {
            let _ = self.untrust(&DeviceId(device));
        }
        Ok(())
    }

    pub(in crate::host) fn disown_later(self: &Arc<Self>) {
        if self.disowning.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        tokio::spawn(async move {
            loop {
                let kept = Settings::read(&host.shared, |s| s.under(DISOWN)).unwrap_or_default();
                let known: Vec<HostId> = host.computers().into_iter().map(|computer| computer.id).collect();
                let name = Settings::host_name(&host.shared).unwrap_or_else(|| "Another computer".to_owned());
                for (key, _) in &kept {
                    let (computer, of) = key[DISOWN.len()..].split_once(':').unwrap_or_default();
                    let computer = HostId(computer.to_owned());
                    let told = !known.contains(&computer)
                        || vouch::ask(
                            host.shared.home(),
                            &computer,
                            name.clone(),
                            Call::Disown { of: DeviceId(of.to_owned()) },
                        )
                        .await
                        .is_ok();
                    if told {
                        let _ = Settings::write(&host.shared, |s| s.unset(key));
                    }
                }
                let left = |host: &Pairing| {
                    Settings::read(&host.shared, |s| s.under(DISOWN)).is_ok_and(|left| !left.is_empty())
                };
                if !left(&host) {
                    host.disowning.store(false, Ordering::Release);
                    if !left(&host) || host.disowning.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                tokio::time::sleep(DISOWN_AGAIN).await;
            }
        });
    }

    /// Pushes this host's updated reach list to all paired peer computers via `Call::Join`
    /// (retrying offline peers in the background) so paired computers and any devices connected
    /// through them pick up reachability mode changes automatically.
    pub(in crate::host) fn sync_reach_to_peers(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        let generation = self.reach_sync_gen.fetch_add(1, Ordering::AcqRel) + 1;
        let targets: Vec<HostId> = self
            .computers()
            .into_iter()
            .filter(|computer| !icebow_link::awaiting_vouch(&icebow_link::other(self.shared.home(), &computer.id)))
            .map(|computer| computer.id)
            .collect();
        if targets.is_empty() {
            return;
        }
        {
            let mut pending = self.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner());
            for id in targets {
                pending.insert(id, generation);
            }
        }
        self.reach_sync_notify.notify_one();
        if self.reach_syncing.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        handle.spawn(async move {
            loop {
                let batch: Vec<(HostId, u64)> = {
                    let pending = host.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner());
                    pending.iter().map(|(id, &g)| (id.clone(), g)).collect()
                };
                if batch.is_empty() {
                    host.reach_syncing.store(false, Ordering::Release);
                    let still_empty = host.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
                    if still_empty || host.reach_syncing.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                if let Some(linked) = host.linked_ref() {
                    let own_reach = linked.reach().await;
                    if !own_reach.is_empty() {
                        let known: HashMap<HostId, String> =
                            host.computers().into_iter().map(|c| (c.id, c.name)).collect();
                        let own_name =
                            Settings::host_name(&host.shared).unwrap_or_else(|| "Another computer".to_owned());
                        for (computer, queued_gen) in batch {
                            let Some(peer_name) = known.get(&computer) else {
                                let mut pending = host.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner());
                                if pending.get(&computer).is_some_and(|&g| g <= queued_gen) {
                                    pending.remove(&computer);
                                }
                                continue;
                            };
                            let peer_folder = icebow_link::other(host.shared.home(), &computer);
                            let allowed_screen = icebow_link::device_of(&peer_folder)
                                .unwrap_or_else(|_| DeviceId(linked.host.0.clone()));
                            let Ok((proof, proof_ts_ms)) = icebow_link::sign_host_join_proof(
                                host.shared.home(),
                                &computer,
                                &allowed_screen,
                                &linked.host,
                                &own_reach,
                                &own_name,
                            ) else {
                                continue;
                            };
                            let call = Call::Join {
                                host: linked.host.clone(),
                                reach: own_reach.clone(),
                                name: own_name.clone(),
                                screen: Some(allowed_screen),
                                proof: Some(proof),
                                proof_ts_ms: Some(proof_ts_ms),
                            };
                            let settled =
                                match vouch::deliver(host.shared.home(), &computer, own_name.clone(), call).await {
                                    Ok(icebow_client::Delivered::Taken(_)) => {
                                        crate::host_log!("updated reach on {peer_name}");
                                        true
                                    }
                                    Ok(icebow_client::Delivered::Refused(why)) => {
                                        crate::host_log!("{peer_name} refused reach update: {why}");
                                        true
                                    }
                                    Ok(icebow_client::Delivered::Unreached(_)) | Err(_) => false,
                                };
                            if settled {
                                let mut pending = host.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner());
                                if pending.get(&computer).is_some_and(|&g| g <= queued_gen) {
                                    pending.remove(&computer);
                                }
                            }
                        }
                    }
                }
                let has_more = !host.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
                if !has_more {
                    host.reach_syncing.store(false, Ordering::Release);
                    let still_empty = host.pending_reach_sync.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
                    if still_empty || host.reach_syncing.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                tokio::select! {
                    _ = tokio::time::sleep(REACH_SYNC_AGAIN) => {}
                    _ = host.reach_sync_notify.notified() => {}
                }
            }
        });
    }

    /// Maintains Syncthing-style bidirectional peer connections (`Open::Reverse`) to paired
    /// computers so whichever side can dial out (`PC -> Mac` or `Mac -> PC`) makes both computers
    /// reachable in both directions without needing two independent inbound relays/holes.
    fn maintain_peer_links(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else { return };
        if self.peer_linking.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        handle.spawn(async move {
            // Last outcome per computer, so host.log records each change and not every attempt.
            let mut linked_last: HashMap<HostId, &'static str> = HashMap::new();
            // Per-peer exponential backoff (`next_try`, `delay`) so offline peers don't wake the
            // network stack every 15 seconds forever; cleared immediately on `peer_notify`.
            let mut peer_backoff: HashMap<HostId, (Instant, Duration)> = HashMap::new();
            let mut nudged = true;
            loop {
                let now = Instant::now();
                if nudged {
                    peer_backoff.clear();
                    nudged = false;
                }
                let mut eligible_peers = 0usize;
                if let Some(linked) = host.linked_ref() {
                    let computers = host.computers();
                    peer_backoff.retain(|id, _| computers.iter().any(|c| c.id == *id));
                    let mut attempts = tokio::task::JoinSet::new();
                    for computer in computers {
                        let folder = icebow_link::other(host.shared.home(), &computer.id);
                        if icebow_link::awaiting_vouch(&folder) {
                            continue;
                        }
                        if !host.trusts(&DeviceId(computer.id.0.clone())) {
                            if linked_last.insert(computer.id.clone(), "untrusted") != Some("untrusted") {
                                crate::host_log!(
                                    "peer link to {} skipped: this host does not trust that computer's key",
                                    computer.name
                                );
                            }
                            continue;
                        }
                        eligible_peers += 1;
                        if let Some((next_try, _)) = peer_backoff.get(&computer.id)
                            && now < *next_try
                        {
                            continue;
                        }
                        let linked = linked.clone();
                        attempts.spawn(async move {
                            let up = linked.ensure_peer_link(&computer.id, &computer.reach).await;
                            (computer, up)
                        });
                    }
                    while let Some(attempt) = attempts.join_next().await {
                        let Ok((computer, up)) = attempt else { continue };
                        let status = if up { "up" } else { "down" };
                        if up {
                            peer_backoff.remove(&computer.id);
                        } else {
                            let prev = peer_backoff.get(&computer.id).map_or(PEER_LINK_EVERY, |(_, d)| *d);
                            let next_delay = (prev * 2).min(PEER_LINK_MAX_BACKOFF);
                            peer_backoff.insert(computer.id.clone(), (Instant::now() + prev, next_delay));
                        }
                        if linked_last.insert(computer.id.clone(), status) != Some(status) {
                            crate::host_log!("peer link to {} is {status}", computer.name);
                        }
                    }
                }
                let sleep_for = next_peer_link_sleep(eligible_peers, &peer_backoff, Instant::now());
                tokio::select! {
                    _ = tokio::time::sleep(sleep_for) => {}
                    _ = host.peer_notify.notified() => {
                        nudged = true;
                    }
                }
            }
        });
    }
}

fn is_valid_peer_tsnet_target(rest: &str) -> bool {
    let trimmed = rest.trim();
    if trimmed.is_empty() || trimmed != rest {
        return false;
    }
    let (host_part, port_str) = if let Some(after_open) = trimmed.strip_prefix('[') {
        let Some((v6, port_part)) = after_open.split_once("]:") else {
            return false;
        };
        if v6.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        (v6, port_part)
    } else {
        let Some((host, port_part)) = trimmed.rsplit_once(':') else {
            return false;
        };
        if host.is_empty()
            || host.contains(':')
            || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return false;
        }
        (host, port_part)
    };
    !host_part.is_empty() && port_str.parse::<u16>().ok() == Some(icebow_link::ICEBOW_TSNET_PORT)
}

/// Computes the next peer-link maintenance sleep duration.
/// Whenever at least one eligible peer is not in backoff (healthy or newly added), caps sleep at
/// [`PEER_LINK_EVERY`] so an offline peer never delays repairing a healthy peer's dropped link.
fn next_peer_link_sleep(
    eligible_peers: usize,
    peer_backoff: &HashMap<HostId, (Instant, Duration)>,
    now: Instant,
) -> Duration {
    if eligible_peers == 0 || peer_backoff.is_empty() || peer_backoff.len() < eligible_peers {
        return PEER_LINK_EVERY;
    }
    peer_backoff
        .values()
        .map(|(at, _)| at.saturating_duration_since(now))
        .min()
        .unwrap_or(PEER_LINK_EVERY)
        .clamp(PEER_LINK_EVERY, PEER_LINK_MAX_BACKOFF)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use icebow_proto::TailscaleStatus;

    use icebow_proto::DeviceId;

    use super::{
        Devices, Shared, TAILSCALE_TTL, TailscaleCache, active_magic_dns, can_reuse_switch_tailscale_cache,
        tailscale_advert_for_relays,
    };

    #[test]
    fn a_device_is_known_as_trusted_without_waiting_for_the_store() {
        let home = std::env::temp_dir().join(format!("icebow-trusted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let shared = Shared::open(&home).unwrap();
        let devices = Devices::new(shared.clone());
        let (phone, other) = (DeviceId("phone".into()), DeviceId("other".into()));
        assert!(!devices.trusts(&phone));
        devices.trust(&phone, "Phone").unwrap();
        assert!(devices.trusts(&phone), "from the moment it is let in");
        {
            let _busy = shared.store();
            assert!(devices.trusts(&phone) && !devices.trusts(&other));
        }
        assert!(devices.untrust(&phone).unwrap());
        assert!(!devices.trusts(&phone), "and no longer once it is removed");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn stopped_tailscale_never_advertises_cached_magic_dns() {
        let stopped = TailscaleStatus {
            installed: true,
            running: false,
            ips: vec!["100.77.132.90".into()],
            dns_name: Some("rockymac.taild4099.ts.net".into()),
            tailnet_name: Some("taild4099.ts.net".into()),
            embedded: None,
        };
        assert_eq!(active_magic_dns(&stopped), None);

        let running = TailscaleStatus { running: true, ..stopped };
        assert_eq!(active_magic_dns(&running).as_deref(), Some("rockymac.taild4099.ts.net"));
    }

    #[test]
    fn tailscale_advert_keeps_known_node_identity_only_in_tailscale_mode() {
        let stopped = TailscaleStatus {
            installed: true,
            running: false,
            ips: vec!["100.81.118.3".into(), "fd7a:115c:a1e0::9839:7604".into()],
            dns_name: Some("rockymac.taild4099.ts.net".into()),
            tailnet_name: Some("rockxnz@gmail.com".into()),
            embedded: None,
        };
        assert_eq!(tailscale_advert_for_relays(&stopped, &icebow_link::Relays::Public), (Vec::new(), None));
        assert_eq!(tailscale_advert_for_relays(&stopped, &icebow_link::Relays::Off), (Vec::new(), None));
        let (ts_ips, ts_dns) = tailscale_advert_for_relays(&stopped, &icebow_link::Relays::Tailscale);
        assert_eq!(
            ts_ips,
            vec![
                "100.81.118.3".parse::<std::net::IpAddr>().unwrap(),
                "fd7a:115c:a1e0::9839:7604".parse::<std::net::IpAddr>().unwrap(),
            ]
        );
        assert_eq!(ts_dns.as_deref(), Some("rockymac.taild4099.ts.net"));

        let uninstalled = TailscaleStatus { installed: false, ..stopped };
        assert_eq!(tailscale_advert_for_relays(&uninstalled, &icebow_link::Relays::Tailscale), (Vec::new(), None));
    }

    #[test]
    fn switch_tailscale_cache_never_reuses_stopped_or_expired_entries() {
        let stopped = TailscaleCache {
            status: TailscaleStatus { installed: true, running: false, ..TailscaleStatus::default() },
            checked_at: Some(Instant::now()),
            probing: false,
            initialized: true,
        };
        assert!(
            !can_reuse_switch_tailscale_cache(&stopped),
            "mode switch must re-probe instead of trusting a recently cached stopped status"
        );

        let fresh_running = TailscaleCache {
            status: TailscaleStatus { installed: true, running: true, ..TailscaleStatus::default() },
            checked_at: Some(Instant::now()),
            probing: false,
            initialized: true,
        };
        assert!(can_reuse_switch_tailscale_cache(&fresh_running));

        let expired_running = TailscaleCache {
            checked_at: Instant::now().checked_sub(TAILSCALE_TTL + Duration::from_secs(1)),
            ..fresh_running
        };
        assert!(!can_reuse_switch_tailscale_cache(&expired_running));
    }

    #[test]
    fn peer_link_sleep_stays_short_when_any_peer_is_healthy_and_backs_off_only_when_all_offline() {
        use std::collections::HashMap;

        use icebow_proto::HostId;

        use super::{PEER_LINK_EVERY, PEER_LINK_MAX_BACKOFF, next_peer_link_sleep};

        let now = Instant::now();
        let mut backoff = HashMap::new();
        backoff.insert(HostId("offline-1".into()), (now + Duration::from_secs(120), Duration::from_secs(240)));

        // 2 eligible peers, 1 offline in backoff + 1 healthy: must keep 15s cadence for the healthy peer.
        assert_eq!(next_peer_link_sleep(2, &backoff, now), PEER_LINK_EVERY);

        // 1 eligible peer and it is offline in backoff: sleeps up to its backoff deadline.
        let one_offline = next_peer_link_sleep(1, &backoff, now);
        assert!(
            one_offline >= Duration::from_secs(119) && one_offline <= Duration::from_secs(120),
            "expected ~120s backoff when all peers offline, got {one_offline:?}"
        );

        // 2 eligible peers, both offline: sleeps until the earliest backoff deadline.
        backoff.insert(HostId("offline-2".into()), (now + Duration::from_secs(45), Duration::from_secs(90)));
        let both_offline = next_peer_link_sleep(2, &backoff, now);
        assert!(
            both_offline >= Duration::from_secs(44) && both_offline <= Duration::from_secs(45),
            "expected ~45s earliest backoff, got {both_offline:?}"
        );

        // Caps at PEER_LINK_MAX_BACKOFF.
        backoff.clear();
        backoff.insert(HostId("offline-1".into()), (now + Duration::from_secs(900), PEER_LINK_MAX_BACKOFF));
        assert_eq!(next_peer_link_sleep(1, &backoff, now), PEER_LINK_MAX_BACKOFF);
    }

    #[test]
    fn peer_tsnet_targets_only_allow_icebow_port_44330() {
        use super::is_valid_peer_tsnet_target;

        assert!(is_valid_peer_tsnet_target("100.81.118.3:44330"));
        assert!(is_valid_peer_tsnet_target("[fd7a:115c:a1e0::9839:7604]:44330"));
        assert!(is_valid_peer_tsnet_target("rockymac.taild4099.ts.net:44330"));

        assert!(!is_valid_peer_tsnet_target("100.81.118.3:6379"));
        assert!(!is_valid_peer_tsnet_target("100.81.118.3:22"));
        assert!(!is_valid_peer_tsnet_target("[fd7a:115c:a1e0::1]:5432"));
        assert!(!is_valid_peer_tsnet_target("rockymac.taild4099.ts.net:443"));
        assert!(!is_valid_peer_tsnet_target("http://100.81.118.3:44330"));
        assert!(!is_valid_peer_tsnet_target("100.81.118.3"));
    }
}
