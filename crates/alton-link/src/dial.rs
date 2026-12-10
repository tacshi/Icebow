use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use alton_proto::{DeviceId, HostId};
use serde::{Deserialize, Serialize};

use crate::{
    carrier::{
        ALPN, Open, address, allows_ip_for_relays, allows_public_fallback, alternate_relay_urls,
        cached_client_endpoint, default_public_relay_urls, id_of, identity, recover_client_endpoint, resolve_address,
        runtime, send_open,
    },
    doors::Way,
    local::reach_peer_via_local_daemon,
    nearby,
    relays::{Relays, relays_of},
    tailscale,
};

const PRIMARY_HEAD_START: Duration = Duration::from_secs(3);
const DISCOVERY_HEAD_START: Duration = Duration::from_millis(1500);
const FALLBACK_PATIENCE: Duration = Duration::from_secs(14);
/// Grace window for reverse-paired hosts created via `pair_with` (`Call::Join`), where the remote
/// computer may not have finished calling `Call::Trust` on its own host yet.
const JOIN_GRACE: Duration = Duration::from_secs(30);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialError {
    Unpaired,
    Unreachable,
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Paired {
    host: HostId,
    reach: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    joining_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    awaiting_vouch: bool,
}

fn kept(home: &Path) -> std::path::PathBuf {
    home.join("host.json")
}

pub fn paired(home: &Path) -> bool {
    kept(home).is_file()
}

pub fn awaiting_vouch(home: &Path) -> bool {
    let Ok(kept) = std::fs::read(kept(home)) else { return false };
    serde_json::from_slice::<Paired>(&kept).is_ok_and(|paired| paired.awaiting_vouch)
}

pub fn host_of(home: &Path) -> Option<HostId> {
    let kept = std::fs::read(kept(home)).ok()?;
    serde_json::from_slice::<Paired>(&kept).ok().map(|paired| paired.host)
}

pub fn own_host(home: &Path) -> Option<HostId> {
    let key = home.join("host.key");
    key.is_file().then(|| id_of(&key).ok().map(HostId)).flatten()
}

pub fn reach_of(home: &Path) -> Vec<String> {
    let Ok(kept) = std::fs::read(kept(home)) else { return Vec::new() };
    serde_json::from_slice::<Paired>(&kept).map(|paired| paired.reach).unwrap_or_default()
}

pub fn device_of(home: &Path) -> anyhow::Result<DeviceId> {
    Ok(DeviceId(id_of(&home.join("device.key"))?))
}

fn named(home: &Path) -> std::path::PathBuf {
    home.join("host.name")
}

pub fn host_name(home: &Path) -> Option<String> {
    let name = std::fs::read_to_string(named(home)).ok()?;
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

pub fn keep_host_name(home: &Path, name: &str) {
    let _ = std::fs::write(named(home), name.trim());
}

fn keep_paired(
    home: &Path,
    host: &HostId,
    reach: &[String],
    joining_until_ms: Option<u64>,
    awaiting_vouch: bool,
) -> anyhow::Result<()> {
    let paired = Paired { host: host.clone(), reach: reach.to_vec(), joining_until_ms, awaiting_vouch };
    crate::carrier::write_private(&kept(home), &serde_json::to_vec(&paired)?)?;
    Ok(())
}

pub(crate) fn keep(home: &Path, host: &HostId, reach: &[String]) -> anyhow::Result<()> {
    keep_paired(home, host, reach, None, false)
}

pub fn keep_reach(home: &Path, host: &HostId, reach: &[String]) {
    let Ok(kept_host) = std::fs::read(kept(home)) else { return };
    let Ok(paired) = serde_json::from_slice::<Paired>(&kept_host) else { return };
    if paired.host == *host && !reach.is_empty() && paired.reach != reach {
        let _ = keep_paired(home, host, reach, paired.joining_until_ms, paired.awaiting_vouch);
    }
}

pub fn pair_with(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    let grace_until = now_ms().saturating_add(JOIN_GRACE.as_millis() as u64);
    keep_paired(home, host, reach, Some(grace_until), false)?;
    keep_host_name(home, name);
    Ok(device)
}

/// Saves a paired computer whose voucher queued `Call::Vouch` while that computer was offline.
/// Preserves `host.json` across untrusted dial attempts until the peer comes online and accepts it.
pub fn keep_pending_vouch(home: &Path, host: &HostId, reach: &[String], name: &str) -> anyhow::Result<DeviceId> {
    let device = device_of(home)?;
    keep_paired(home, host, reach, None, true)?;
    keep_host_name(home, name);
    Ok(device)
}

fn screen(home: &Path) -> std::path::PathBuf {
    home.join("screen")
}

pub fn keep_screen(home: &Path, device: &DeviceId) {
    let _ = std::fs::write(screen(home), &device.0);
}

pub fn screen_of(home: &Path) -> Option<DeviceId> {
    let kept = std::fs::read_to_string(screen(home)).ok()?;
    Some(DeviceId(kept.trim().to_owned())).filter(|device| !device.0.is_empty())
}

pub fn unpair(home: &Path) {
    let _ = std::fs::remove_file(kept(home));
    let _ = std::fs::remove_file(named(home));
}

pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    pub way: Option<Way>,
}

struct FromHost {
    heard: tokio::sync::mpsc::Receiver<Vec<u8>>,
    rest: Vec<u8>,
    cursor: usize,
    connection_to_close: Option<iroh::endpoint::Connection>,
}

impl Drop for FromHost {
    fn drop(&mut self) {
        if let Some(conn) = &self.connection_to_close {
            conn.close(0u32.into(), b"bye");
        }
    }
}

impl Read for FromHost {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.cursor >= self.rest.len() {
            let Some(heard) = self.heard.blocking_recv() else { return Ok(0) };
            self.rest = heard;
            self.cursor = 0;
        }
        let avail = &self.rest[self.cursor..];
        let taken = into.len().min(avail.len());
        into[..taken].copy_from_slice(&avail[..taken]);
        self.cursor += taken;
        if self.cursor >= self.rest.len() {
            self.rest.clear();
            self.cursor = 0;
        }
        Ok(taken)
    }
}

struct ToHost(tokio::sync::mpsc::Sender<Vec<u8>>);

impl Write for ToHost {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.blocking_send(bytes.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct Dialed {
    ep_index: usize,
    connection: iroh::endpoint::Connection,
    send: iroh::endpoint::SendStream,
    recv: iroh::endpoint::RecvStream,
    taken: bool,
    discovered_reach: Vec<String>,
}

pub(crate) fn line_from_quic_streams(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    dedicated_connection: Option<iroh::endpoint::Connection>,
    way_connection: Option<iroh::endpoint::Connection>,
    ephemeral_ep_to_close: Option<iroh::Endpoint>,
) -> Line {
    let (heard, from_host) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let (to_host, mut said) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let mut chunk = vec![0; 8192];
        loop {
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                res = recv.read(&mut chunk) => match res {
                    Ok(Some(read)) => {
                        if heard.send(chunk[..read].to_vec()).await.is_err() {
                            break;
                        }
                    }
                    _ => break,
                },
            }
        }
        let _ = recv.stop(0u32.into());
        if let Some(ep) = ephemeral_ep_to_close {
            ep.close().await;
        }
    });
    let mut stop_send = stop_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = stop_send.changed() => {
                    if changed.is_err() || *stop_send.borrow() {
                        break;
                    }
                }
                next = said.recv() => match next {
                    Some(bytes) => {
                        if send.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
            }
        }
        let _ = send.finish();
    });
    let way = way_connection.or_else(|| dedicated_connection.clone()).map(Way::quic);
    let for_hangup = dedicated_connection.clone();
    let hang_up = move || {
        let _ = stop_tx.send(true);
        if let Some(conn) = &for_hangup {
            conn.close(0u32.into(), b"bye");
        }
    };
    Line {
        read: Box::new(FromHost {
            heard: from_host,
            rest: Vec::new(),
            cursor: 0,
            connection_to_close: dedicated_connection,
        }),
        write: Box::new(ToHost(to_host)),
        hang_up: Box::new(hang_up),
        way,
    }
}

async fn connect_control(
    endpoint: &iroh::Endpoint,
    to: iroh::EndpointAddr,
) -> anyhow::Result<(iroh::endpoint::Connection, iroh::endpoint::SendStream, iroh::endpoint::RecvStream, bool)> {
    let connection = endpoint.connect(to, ALPN).await?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send_open(&mut send, &Open::Control {}).await?;
    let mut taken = [0];
    recv.read_exact(&mut taken).await?;
    Ok((connection, send, recv, taken[0] == 1))
}

async fn connect_candidate(
    endpoint: iroh::Endpoint,
    ep_index: usize,
    to: iroh::EndpointAddr,
    discovered_reach: Vec<String>,
) -> anyhow::Result<Dialed> {
    let (connection, send, recv, taken) = connect_control(&endpoint, to).await?;
    Ok(Dialed { ep_index, connection, send, recv, taken, discovered_reach })
}

fn keep_reach_entry_for_relays(entry: &str, relays: &Relays) -> bool {
    if entry.is_empty() {
        return false;
    }
    if tailscale::parse_magic_dns(entry).is_some() {
        return *relays == Relays::Tailscale;
    }
    if let Ok(sock) = entry.parse::<SocketAddr>() {
        return allows_ip_for_relays(sock.ip(), relays);
    }
    true
}

fn healed_reach(
    before: &[String],
    relays: &Relays,
    discovered: &[String],
    connection: &iroh::endpoint::Connection,
) -> Vec<String> {
    let mut next = Vec::new();
    let mut push_unique = |entry: String| {
        if keep_reach_entry_for_relays(&entry, relays) && !next.contains(&entry) {
            next.push(entry);
        }
    };
    for place in discovered {
        push_unique(place.clone());
    }
    let paths = connection.paths();
    let selected = paths.iter().find(|p| p.is_selected()).or_else(|| paths.iter().next());
    if let Some(iroh::TransportAddr::Ip(sock)) = selected.as_ref().map(|p| p.remote_addr())
        && (!sock.ip().is_loopback() || before.iter().all(|p| p.starts_with("127.0.0.1:")))
    {
        push_unique(sock.to_string());
    }
    if allows_public_fallback(relays)
        && let Some(iroh::TransportAddr::Relay(url)) = selected.as_ref().map(|p| p.remote_addr())
    {
        push_unique(url.to_string());
    }
    for place in before {
        push_unique(place.clone());
    }
    next
}

struct DialOptions {
    head_start: Duration,
    discovery_head_start: Duration,
    fallback_patience: Duration,
    allow_public_upgrade: bool,
    relay_pool: Vec<iroh::RelayUrl>,
    #[cfg(test)]
    test_relay_map: Option<iroh::RelayMap>,
    #[cfg(test)]
    test_lookup: Option<iroh::address_lookup::memory::MemoryLookup>,
    #[cfg(test)]
    relay_only: bool,
}

impl DialOptions {
    fn production() -> Self {
        Self {
            head_start: PRIMARY_HEAD_START,
            discovery_head_start: DISCOVERY_HEAD_START,
            fallback_patience: FALLBACK_PATIENCE,
            allow_public_upgrade: !cfg!(test),
            relay_pool: default_public_relay_urls(),
            #[cfg(test)]
            test_relay_map: None,
            #[cfg(test)]
            test_lookup: None,
            #[cfg(test)]
            relay_only: false,
        }
    }
    fn uses_custom_test_endpoint(&self) -> bool {
        #[cfg(test)]
        {
            self.test_relay_map.is_some() || self.test_lookup.is_some() || self.relay_only
        }
        #[cfg(not(test))]
        {
            false
        }
    }
}

async fn open_client_endpoint(
    key: iroh::SecretKey,
    relays: &Relays,
    with_lookup: bool,
    options: &DialOptions,
) -> anyhow::Result<iroh::Endpoint> {
    #[cfg(test)]
    if options.uses_custom_test_endpoint() {
        use std::sync::Arc;
        let _ = rustls::crypto::ring::default_provider().install_default();
        let allow_tailnet = *relays == Relays::Tailscale;
        let relay_mode = match (&options.test_relay_map, relays) {
            (Some(map), Relays::Public) => iroh::RelayMode::Custom(map.clone()),
            _ => relays.mode(),
        };
        let mut builder = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .secret_key(key)
            .relay_mode(relay_mode)
            .path_selector(Arc::new(crate::carrier::AltonPathSelector::new(allow_tailnet)));
        if options.relay_only {
            builder = builder.clear_ip_transports();
        }
        if with_lookup && let Some(lookup) = &options.test_lookup {
            builder = builder.address_lookup(lookup.clone());
        }
        return Ok(builder.bind().await?);
    }
    let _ = (with_lookup, options);
    cached_client_endpoint(key, relays).await
}

async fn await_race_winner(
    race: &mut tokio::task::JoinSet<anyhow::Result<Dialed>>,
    budget: Duration,
) -> Option<Dialed> {
    let deadline = Instant::now() + budget;
    while !race.is_empty() {
        let Ok(joined) = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), race.join_next()).await
        else {
            return None;
        };
        match joined {
            Some(Ok(Ok(dialed))) => return Some(dialed),
            Some(_) => {}
            None => return None,
        }
    }
    None
}

fn detach_close_all_except(endpoints: Vec<(usize, iroh::Endpoint)>, keep: Option<usize>) -> Option<iroh::Endpoint> {
    let mut active = None;
    for (idx, ep) in endpoints {
        if keep == Some(idx) {
            active = Some(ep);
        } else {
            tokio::spawn(async move {
                ep.close().await;
            });
        }
    }
    active
}

pub fn dial(home: &Path) -> Result<Line, DialError> {
    dial_with_options(home, DialOptions::production(), nearby::look_host)
}

#[cfg(test)]
fn dial_with<F>(
    home: &Path,
    head_start: Duration,
    fallback_patience: Duration,
    allow_public_upgrade: bool,
    discover_lan: F,
) -> Result<Line, DialError>
where
    F: FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static,
{
    let mut options = DialOptions::production();
    options.head_start = head_start;
    options.discovery_head_start = fallback_patience.min(DISCOVERY_HEAD_START);
    options.fallback_patience = fallback_patience;
    options.allow_public_upgrade = allow_public_upgrade;
    dial_with_options(home, options, discover_lan)
}

fn dial_with_options<F>(home: &Path, options: DialOptions, discover_lan: F) -> Result<Line, DialError>
where
    F: FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static,
{
    let kept_host = std::fs::read(kept(home)).map_err(|_| DialError::Unpaired)?;
    let Paired { host, reach, joining_until_ms, awaiting_vouch } =
        serde_json::from_slice(&kept_host).map_err(|_| DialError::Unpaired)?;
    let key = identity(&home.join("device.key")).map_err(|why| DialError::Device(format!("{why:#}")))?;
    let relays = relays_of(&reach);
    let home_owned = home.to_path_buf();
    let host_for_clear = host.clone();
    let reach_for_clear = reach.clone();
    runtime().block_on(async move {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        };

        let options = Arc::new(options);
        let ephemeral_eps = options.uses_custom_test_endpoint();
        let to = resolve_address(&host, &reach).await.map_err(|_| DialError::Unpaired)?;
        let primary_ep = open_client_endpoint(key.clone(), &relays, true, &options)
            .await
            .map_err(|why| DialError::Device(format!("it could not open its end of the link: {why:#}")))?;

        let endpoints = Arc::new(Mutex::new(vec![(0usize, primary_ep.clone())]));
        let next_slot = Arc::new(AtomicUsize::new(1));
        let mut race: tokio::task::JoinSet<anyhow::Result<Dialed>> = tokio::task::JoinSet::new();
        race.spawn(connect_candidate(primary_ep.clone(), 0, to.clone(), Vec::new()));

        let mut winner = match tokio::time::timeout(options.head_start, race.join_next()).await {
            Ok(Some(Ok(Ok(dialed)))) => Some(dialed),
            _ => None,
        };

        let mut upgraded_public_ep: Option<(usize, iroh::Endpoint)> = None;
        if winner.is_none() {
            // Syncthing-style bidirectional peer fallback: if the local machine's `altond` already
            // holds a reverse QUIC connection from `host` (e.g. PC -> Mac connected while Mac -> PC
            // inbound relay/firewall is blocked), multiplex directly over that live connection.
            let bridge_home = home_owned.clone();
            let bridge_host = host.clone();
            if let Ok(Some(bridged)) =
                tokio::task::spawn_blocking(move || reach_peer_via_local_daemon(&bridge_home, &bridge_host)).await
            {
                race.abort_all();
                if ephemeral_eps {
                    let opened = std::mem::take(&mut *endpoints.lock().unwrap_or_else(|e| e.into_inner()));
                    let _ = detach_close_all_except(opened, None);
                }
                return Ok(bridged);
            }

            let fallback_started = Instant::now();
            let loopback_only: Vec<String> = reach
                .iter()
                .filter(|p| p.parse::<SocketAddr>().is_ok_and(|sock| sock.ip().is_loopback()))
                .cloned()
                .collect();
            if !loopback_only.is_empty()
                && to.ip_addrs().all(|sock| !sock.ip().is_loopback())
                && let Ok(loop_addr) = address(&host, &loopback_only)
            {
                race.spawn(connect_candidate(primary_ep.clone(), 0, loop_addr, Vec::new()));
            }
            let lan_ep = primary_ep.clone();
            let lan_host = host.clone();
            let lan_host_lookup = host.clone();
            let known_reach = reach.clone();
            race.spawn(async move {
                let found = tokio::task::spawn_blocking(move || discover_lan(&lan_host_lookup))
                    .await
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let fresh: Vec<String> = found.into_iter().filter(|p| !known_reach.contains(p)).collect();
                if fresh.is_empty() {
                    anyhow::bail!("no fresh LAN reach discovered");
                }
                let lan_addr = address(&lan_host, &fresh)?;
                connect_candidate(lan_ep, 0, lan_addr, fresh).await
            });

            let can_use_public_fallback = relays == Relays::Public
                || (options.allow_public_upgrade
                    && allows_public_fallback(&relays)
                    && std::env::var_os("ALTON_DISABLE_PUBLIC_FALLBACK").is_none());

            // Reuse `primary_ep` whenever it is already in `Relays::Public` so we NEVER register two
            // `Endpoint`s with the same `device.key` on any relay (`Status::SameEndpointIdConnected`).
            // Only bind/fetch a single `Relays::Public` endpoint when upgrading from a non-relay mode
            // (`Tailscale` / `Off`, where `primary_ep` uses `RelayMode::Disabled`).
            if can_use_public_fallback {
                if relays == Relays::Public {
                    upgraded_public_ep = Some((0, primary_ep.clone()));
                } else if let Ok(pub_ep) = open_client_endpoint(key.clone(), &Relays::Public, true, &options).await {
                    let slot = next_slot.fetch_add(1, Ordering::Relaxed);
                    endpoints.lock().unwrap_or_else(|e| e.into_inner()).push((slot, pub_ep.clone()));
                    upgraded_public_ep = Some((slot, pub_ep.clone()));
                    let target_id = to.id;
                    race.spawn(async move {
                        connect_candidate(pub_ep, slot, iroh::EndpointAddr::new(target_id), Vec::new()).await
                    });
                }
            }

            let stage_a_budget = options.discovery_head_start.min(options.fallback_patience);
            winner = await_race_winner(&mut race, stage_a_budget).await;

            // Stage B: if Pkarr/DNS is blocked or delayed across networks, inject alternate public
            // relay candidates onto the SAME single public `Endpoint` (`RemoteStateActor` Multipath)
            // so hung relays never serialize setup AND `SameEndpointIdConnected` never evicts our key.
            if winner.is_none()
                && can_use_public_fallback
                && let Some((pub_slot, pub_ep)) = &upgraded_public_ep
            {
                for url in alternate_relay_urls(&to, &options.relay_pool) {
                    let relay_ep = pub_ep.clone();
                    let slot = *pub_slot;
                    let target_id = to.id;
                    race.spawn(async move {
                        let candidate = iroh::EndpointAddr::new(target_id).with_relay_url(url);
                        connect_candidate(relay_ep, slot, candidate, Vec::new()).await
                    });
                }
            }

            if winner.is_none() {
                let remaining = options.fallback_patience.saturating_sub(fallback_started.elapsed());
                if !remaining.is_zero() {
                    winner = await_race_winner(&mut race, remaining).await;
                }
            }
        }
        race.abort_all();

        let opened = std::mem::take(&mut *endpoints.lock().unwrap_or_else(|e| e.into_inner()));
        let Some(dialed) = winner else {
            if ephemeral_eps {
                let _ = detach_close_all_except(opened, None);
            } else {
                recover_client_endpoint(&key, &relays, &primary_ep).await;
                if let Some((slot, pub_ep)) = &upgraded_public_ep
                    && *slot != 0
                {
                    recover_client_endpoint(&key, &Relays::Public, pub_ep).await;
                }
            }
            let bridge_home = home_owned.clone();
            let bridge_host = host_for_clear.clone();
            if let Ok(Some(bridged)) =
                tokio::task::spawn_blocking(move || reach_peer_via_local_daemon(&bridge_home, &bridge_host)).await
            {
                return Ok(bridged);
            }
            return Err(DialError::Unreachable);
        };

        let active_ep = if ephemeral_eps { detach_close_all_except(opened, Some(dialed.ep_index)) } else { None };

        let Dialed { connection, send, recv, taken, discovered_reach, .. } = dialed;
        if !taken {
            connection.close(0u32.into(), b"bye");
            if let Some(ep) = active_ep {
                tokio::spawn(async move {
                    ep.close().await;
                });
            }
            if awaiting_vouch || joining_until_ms.is_some_and(|until| now_ms() < until) {
                return Err(DialError::Unreachable);
            }
            let _ = std::fs::remove_file(kept(&home_owned));
            return Err(DialError::Unpaired);
        }
        let healed = healed_reach(&reach_for_clear, &relays, &discovered_reach, &connection);
        if awaiting_vouch || joining_until_ms.is_some() || healed != reach_for_clear {
            let _ = keep(&home_owned, &host_for_clear, &healed);
        }
        Ok(line_from_quic_streams(send, recv, Some(connection.clone()), Some(connection), active_ep))
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-dial-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn where_a_host_is_now_is_kept_for_that_host_alone() {
        let home = folder("moved");
        let (host, other) = (HostId("a".repeat(64)), HostId("b".repeat(64)));
        let (then, now) = (vec!["192.168.1.20:4433".to_owned()], vec!["100.77.132.90:4433".to_owned()]);
        keep_reach(&home, &host, &now);
        assert!(!paired(&home));
        keep(&home, &host, &then).unwrap();
        keep_reach(&home, &other, &now);
        keep_reach(&home, &host, &[]);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host.clone()), then));
        keep_reach(&home, &host, &now);
        assert_eq!((host_of(&home), reach_of(&home)), (Some(host), now));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    #[cfg(unix)]
    fn a_device_that_cannot_keep_its_key_says_so_and_not_that_its_host_is_silent() {
        let home = std::env::temp_dir().join(format!("mf-dial-nokey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let paired = Paired {
            host: HostId("0".repeat(64)),
            reach: vec!["127.0.0.1:9".to_owned()],
            joining_until_ms: None,
            awaiting_vouch: false,
        };
        std::fs::write(kept(&home), serde_json::to_vec(&paired).unwrap()).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
        let said = dial(&home).err();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let Some(DialError::Device(why)) = said else { panic!("it said {said:?}") };
        assert!(why.contains("device.key"), "{why}");
    }

    #[test]
    fn pair_with_grace_window_survives_early_untrusted_dial_and_clears_after_connect() {
        use std::{
            pin::Pin,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
        };

        use tokio::io::AsyncWriteExt;

        struct ToggleGate {
            trusted: Arc<AtomicBool>,
            payload: Arc<Vec<u8>>,
        }

        impl crate::Gate for ToggleGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                self.trusted.load(Ordering::SeqCst)
            }

            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                self.trusted.store(true, Ordering::SeqCst);
                true
            }

            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                let payload = self.payload.clone();
                Box::pin(async move {
                    let _ = says.write_all(&payload).await;
                    let _ = says.shutdown().await;
                })
            }

            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        let host_dir = folder("grace-host");
        let client_dir = folder("grace-client");
        let trusted = Arc::new(AtomicBool::new(false));
        // >1 MiB exceeds the 64-chunk (512 KiB) dial channel to exercise async backpressure.
        let payload = Arc::new(vec![0x5Au8; 1024 * 1024 + 137]);
        let gate = ToggleGate { trusted: trusted.clone(), payload: payload.clone() };
        let listening = runtime()
            .block_on(crate::listen(&host_dir.join("host.key"), Arc::new(gate), &crate::Relays::Off))
            .expect("listen on loopback");
        let reach = runtime().block_on(listening.linked().reach());
        let host_id = listening.linked().host.clone();

        pair_with(&client_dir, &host_id, &reach, "Peer").unwrap();

        // 1. Peer has not yet committed Call::Trust -> must NOT delete host.json or report Unpaired.
        assert_eq!(dial(&client_dir).err(), Some(DialError::Unreachable));
        assert!(paired(&client_dir), "host.json must survive an early untrusted dial during join grace");

        // Also verify keep_pending_vouch survives untrusted dials without a 20s expiry, then clears once trusted.
        keep_pending_vouch(&client_dir, &host_id, &reach, "Peer").unwrap();
        assert_eq!(dial(&client_dir).err(), Some(DialError::Unreachable));
        assert!(paired(&client_dir), "host.json must survive untrusted dials while awaiting queued vouch");

        // 2. Peer commits Call::Trust -> dial succeeds, streams >1 MiB cleanly, and clears grace.
        trusted.store(true, Ordering::SeqCst);
        let mut line = dial(&client_dir).expect("trusted dial succeeds");
        let mut received = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut received).unwrap();
        assert_eq!(received.len(), payload.len());
        assert_eq!(received, *payload);
        drop(line);

        // 3. After first trusted connection, revoking trust immediately reports Unpaired and unpairs.
        trusted.store(false, Ordering::SeqCst);
        assert_eq!(dial(&client_dir).err(), Some(DialError::Unpaired));
        assert!(!paired(&client_dir), "revoked device must unpair immediately after grace cleared");

        drop(listening);
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn stale_host_reach_reconnects_via_discovered_fallback_and_heals_host_json() {
        use std::{pin::Pin, sync::Arc};
        use tokio::io::AsyncWriteExt;

        struct TrustAllGate;
        impl crate::Gate for TrustAllGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                true
            }
            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                true
            }
            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async move {
                    let _ = says.write_all(b"reconnected").await;
                    let _ = says.shutdown().await;
                })
            }
            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        let host_dir = folder("stale-host");
        let client_dir = folder("stale-client");
        let listening = runtime()
            .block_on(crate::listen(&host_dir.join("host.key"), Arc::new(TrustAllGate), &crate::Relays::Off))
            .expect("listen on loopback");
        let live_reach = runtime().block_on(listening.linked().reach());
        let live_loopback = live_reach.iter().find(|p| p.starts_with("127.0.0.1:")).expect("loopback in reach").clone();
        let host_id = listening.linked().host.clone();

        // Ensure client device.key exists, then write a stale unreachable socket into host.json.
        let _ = device_of(&client_dir).unwrap();
        let stale = vec!["127.0.0.1:9".to_owned()];
        keep(&client_dir, &host_id, &stale).unwrap();

        // Without fallback discovery, dialing the dead port fails fast.
        let failed = dial_with(&client_dir, Duration::from_millis(80), Duration::from_millis(120), false, |_| None);
        assert_eq!(failed.err(), Some(DialError::Unreachable));

        // With fallback discovery supplying the host's live socket, dial succeeds and heals host.json.
        let expected_id = host_id.clone();
        let discovered = live_loopback.clone();
        let mut line = dial_with(&client_dir, Duration::from_millis(80), Duration::from_secs(3), false, move |asked| {
            (*asked == expected_id).then(|| vec![discovered])
        })
        .expect("fallback discovery reconnects");
        let mut received = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut received).unwrap();
        assert_eq!(received, b"reconnected");
        drop(line);

        let healed = reach_of(&client_dir);
        assert_eq!(
            healed.first(),
            Some(&live_loopback),
            "live discovered socket should be persisted first: {healed:?}"
        );

        drop(listening);
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn cross_network_stale_relay_recovers_via_clean_discovery_and_relay_sweep() {
        use iroh::{EndpointAddr, EndpointId, RelayMap, RelayUrl, address_lookup::memory::MemoryLookup};
        use iroh_relay::server::{RelayConfig, Server, ServerConfig};
        use std::{pin::Pin, str::FromStr, sync::Arc};
        use tokio::io::AsyncWriteExt;

        struct CrossOceanGate;
        impl crate::Gate for CrossOceanGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                true
            }
            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                true
            }
            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async move {
                    let _ = says.write_all(b"across-ocean").await;
                    let _ = says.shutdown().await;
                })
            }
            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        let spawn_plain_relay = || {
            runtime().block_on(async {
                let _ = rustls::crypto::ring::default_provider().install_default();
                let mut cfg = ServerConfig::default();
                cfg.relay = Some(RelayConfig::new("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
                let server = Server::spawn(cfg).await.expect("spawn local iroh relay");
                let url = RelayUrl::from_str(&format!("http://{}", server.http_addr().unwrap())).unwrap();
                (server, url)
            })
        };

        let (stale_server, stale_url) = spawn_plain_relay();
        let (live_server, live_url) = spawn_plain_relay();

        let host_dir = folder("cross-net-host");
        let client_dir = folder("cross-net-client");
        let listening = runtime()
            .block_on(crate::listen(
                &host_dir.join("host.key"),
                Arc::new(CrossOceanGate),
                &crate::Relays::Own(live_url.to_string()),
            ))
            .expect("host listens on live relay");
        let _ = runtime().block_on(listening.linked().reach());
        let host_id = listening.linked().host.clone();
        let host_ep_id = EndpointId::from_str(&host_id.0).unwrap();

        let _ = device_of(&client_dir).unwrap();
        let polluted_stale_reach = vec![
            "192.0.2.1:55399".to_owned(),
            "198.18.0.1:55399".to_owned(),
            "100.77.132.90:55399".to_owned(),
            "ts:rockypc.tail1234.ts.net:55399".to_owned(),
            stale_url.to_string(),
            crate::relays::PUBLIC_RELAY_HINT.to_owned(),
        ];
        let relay_map = RelayMap::from_iter([stale_url.clone(), live_url.clone()]);

        // Case A: Pkarr/DNS lookup resolves the host's new live relay even though primary_ep's
        // RemoteStateActor already has stale cached paths.
        keep(&client_dir, &host_id, &polluted_stale_reach).unwrap();
        let lookup = MemoryLookup::new();
        lookup.add_endpoint_info(EndpointAddr::new(host_ep_id).with_relay_url(live_url.clone()));
        let mut line = dial_with_options(
            &client_dir,
            DialOptions {
                head_start: Duration::from_millis(80),
                discovery_head_start: Duration::from_secs(4),
                fallback_patience: Duration::from_secs(5),
                allow_public_upgrade: true,
                relay_pool: Vec::new(),
                test_relay_map: Some(relay_map.clone()),
                test_lookup: Some(lookup),
                relay_only: true,
            },
            |_| None,
        )
        .expect("fresh discovery endpoint resolves live relay across networks");
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut buf).unwrap();
        assert_eq!(buf, b"across-ocean");
        drop(line);

        let healed = reach_of(&client_dir);
        assert!(healed.contains(&live_url.to_string()), "live relay must be persisted into host.json: {healed:?}");
        assert!(
            !healed.iter().any(|e| e.starts_with("198.18.") || e.starts_with("100.77.") || e.starts_with("ts:")),
            "Fake-IP TUN and Tailscale entries must be purged when healing a Public-relay host: {healed:?}"
        );

        // Case B: Pkarr/DNS lookup itself is blocked/empty, so per-relay sweep on isolated
        // endpoints discovers live_url from the relay pool.
        keep(&client_dir, &host_id, &polluted_stale_reach).unwrap();
        let mut line = dial_with_options(
            &client_dir,
            DialOptions {
                head_start: Duration::from_millis(80),
                discovery_head_start: Duration::from_millis(100),
                fallback_patience: Duration::from_secs(5),
                allow_public_upgrade: true,
                relay_pool: vec![stale_url.clone(), live_url.clone()],
                test_relay_map: Some(relay_map),
                test_lookup: Some(MemoryLookup::new()),
                relay_only: true,
            },
            |_| None,
        )
        .expect("per-relay sweep recovers when Pkarr/DNS is blocked");
        buf.clear();
        std::io::Read::read_to_end(&mut line.read, &mut buf).unwrap();
        assert_eq!(buf, b"across-ocean");
        drop(line);

        runtime().block_on(async {
            listening.close().await;
            let _ = stale_server.shutdown().await;
            let _ = live_server.shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn stage_b_dials_relays_in_parallel_and_returns_without_blocking_on_losing_endpoint_close() {
        use iroh::{RelayMap, RelayUrl, address_lookup::memory::MemoryLookup};
        use iroh_relay::server::{RelayConfig, Server, ServerConfig};
        use std::{net::TcpListener, pin::Pin, str::FromStr, sync::Arc};
        use tokio::io::AsyncWriteExt;

        struct FastGate;
        impl crate::Gate for FastGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                true
            }
            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                true
            }
            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async move {
                    let _ = says.write_all(b"fast-relay").await;
                    let _ = says.shutdown().await;
                })
            }
            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        // Spawn 3 blackhole TCP listeners that accept connections and hold them open silently.
        let mut blackhole_urls = Vec::new();
        let mut held_listeners = Vec::new();
        for _ in 0..3 {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            blackhole_urls.push(RelayUrl::from_str(&format!("http://{addr}")).unwrap());
            held_listeners.push(listener);
        }

        let (live_server, live_url) = runtime().block_on(async {
            let _ = rustls::crypto::ring::default_provider().install_default();
            let mut cfg = ServerConfig::default();
            cfg.relay = Some(RelayConfig::new("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
            let server = Server::spawn(cfg).await.expect("spawn live relay");
            let url = RelayUrl::from_str(&format!("http://{}", server.http_addr().unwrap())).unwrap();
            (server, url)
        });

        let host_dir = folder("parallel-relay-host");
        let client_dir = folder("parallel-relay-client");
        let listening = runtime()
            .block_on(crate::listen(
                &host_dir.join("host.key"),
                Arc::new(FastGate),
                &crate::Relays::Own(live_url.to_string()),
            ))
            .expect("host listens on live relay");
        let _ = runtime().block_on(listening.linked().reach());
        let host_id = listening.linked().host.clone();

        let _ = device_of(&client_dir).unwrap();
        keep(&client_dir, &host_id, &[blackhole_urls[0].to_string(), crate::relays::PUBLIC_RELAY_HINT.to_owned()])
            .unwrap();

        let mut all_relays = blackhole_urls.clone();
        all_relays.push(live_url.clone());
        let relay_map = RelayMap::from_iter(all_relays.clone());

        let started = Instant::now();
        let mut line = dial_with_options(
            &client_dir,
            DialOptions {
                head_start: Duration::from_millis(40),
                discovery_head_start: Duration::from_millis(40),
                fallback_patience: Duration::from_secs(3),
                allow_public_upgrade: true,
                relay_pool: all_relays,
                test_relay_map: Some(relay_map),
                test_lookup: Some(MemoryLookup::new()),
                relay_only: true,
            },
            |_| None,
        )
        .expect("live relay wins despite hung relays ahead of it");
        let dial_elapsed = started.elapsed();
        let mut got = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut got).unwrap();
        assert_eq!(got, b"fast-relay");
        drop(line);
        assert!(
            dial_elapsed < Duration::from_millis(1500),
            "dial should return immediately once live relay connects, took {dial_elapsed:?}"
        );

        drop(held_listeners);
        runtime().block_on(async {
            listening.close().await;
            let _ = live_server.shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }

    #[test]
    fn updating_host_json_is_atomic_so_concurrent_readers_never_see_empty_or_partial_json() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };

        let home = folder("atomic-host-json");
        let host = HostId("a".repeat(64));
        let first = vec!["192.168.1.20:4433".to_owned()];
        let second = vec!["192.168.1.21:4433".to_owned(), "https://aps1-1.relay.n0.iroh.link./".to_owned()];
        keep(&home, &host, &first).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let missed = Arc::new(AtomicBool::new(false));
        let reader_home = home.clone();
        let reader_host = host.clone();
        let reader_stop = stop.clone();
        let reader_missed = missed.clone();
        let reader = std::thread::spawn(move || {
            while !reader_stop.load(Ordering::Relaxed) {
                if host_of(&reader_home).as_ref() != Some(&reader_host) {
                    reader_missed.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });

        for i in 0..80 {
            let reach = if i % 2 == 0 { &second } else { &first };
            keep_reach(&home, &host, reach);
        }
        stop.store(true, Ordering::Relaxed);
        reader.join().unwrap();
        let _ = std::fs::remove_dir_all(&home);
        assert!(!missed.load(Ordering::SeqCst), "concurrent reader observed missing or partial host.json");
    }

    #[test]
    fn slow_relay_handshake_beyond_head_starts_completes_without_duplicate_same_key_relay_eviction() {
        use iroh::{RelayMap, RelayUrl, address_lookup::memory::MemoryLookup};
        use iroh_relay::server::{RelayConfig, Server, ServerConfig};
        use std::{pin::Pin, str::FromStr, sync::Arc};
        use tokio::io::AsyncWriteExt;

        struct SlowControlGate;
        impl crate::Gate for SlowControlGate {
            fn trusts(&self, _device: &DeviceId) -> bool {
                std::thread::sleep(Duration::from_millis(90));
                true
            }
            fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
                true
            }
            fn speak(
                &self,
                _device: DeviceId,
                _hears: crate::Hears,
                mut says: crate::Says,
            ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
                Box::pin(async move {
                    let _ = says.write_all(b"no-eviction").await;
                    let _ = says.shutdown().await;
                })
            }
            fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
                false
            }
        }

        let spawn_relay = || {
            runtime().block_on(async {
                let _ = rustls::crypto::ring::default_provider().install_default();
                let mut cfg = ServerConfig::default();
                cfg.relay = Some(RelayConfig::new("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
                let server = Server::spawn(cfg).await.expect("spawn local relay");
                let url = RelayUrl::from_str(&format!("http://{}", server.http_addr().unwrap())).unwrap();
                (server, url)
            })
        };

        let (home_server, home_url) = spawn_relay();
        let (other_server, other_url) = spawn_relay();

        let host_dir = folder("slow-relay-host");
        let client_dir = folder("slow-relay-client");
        let listening = runtime()
            .block_on(crate::listen(
                &host_dir.join("host.key"),
                Arc::new(SlowControlGate),
                &crate::Relays::Own(home_url.to_string()),
            ))
            .expect("host listens on home_url");
        let _ = runtime().block_on(listening.linked().reach());
        let host_id = listening.linked().host.clone();

        let _ = device_of(&client_dir).unwrap();
        keep(&client_dir, &host_id, &[home_url.to_string(), crate::relays::PUBLIC_RELAY_HINT.to_owned()]).unwrap();

        let relay_map = RelayMap::from_iter([home_url.clone(), other_url.clone()]);
        let mut line = dial_with_options(
            &client_dir,
            DialOptions {
                head_start: Duration::from_millis(20),
                discovery_head_start: Duration::from_millis(20),
                fallback_patience: Duration::from_secs(3),
                allow_public_upgrade: true,
                relay_pool: vec![home_url.clone(), other_url.clone()],
                test_relay_map: Some(relay_map),
                test_lookup: Some(MemoryLookup::new()),
                relay_only: true,
            },
            |_| None,
        )
        .expect("slow relay dial succeeds");
        let mut got = Vec::new();
        std::io::Read::read_to_end(&mut line.read, &mut got).unwrap();
        assert_eq!(got, b"no-eviction");
        drop(line);

        let home_evictions = home_server.metrics().server.clients_inactive_added.get();
        assert_eq!(
            home_evictions, 0,
            "dialing must never register multiple Endpoints with the same device.key on the same relay (got {home_evictions} SameEndpointIdConnected evictions)"
        );

        runtime().block_on(async {
            listening.close().await;
            let _ = home_server.shutdown().await;
            let _ = other_server.shutdown().await;
        });
        let _ = std::fs::remove_dir_all(&host_dir);
        let _ = std::fs::remove_dir_all(&client_dir);
    }
}
