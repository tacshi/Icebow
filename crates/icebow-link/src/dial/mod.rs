use std::{
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant},
};

use icebow_proto::HostId;

use tokio::io::AsyncReadExt;

use crate::{
    DialError, bridge,
    carrier::{
        ALPN, Open, address, allows_ip_for_relays, allows_public_fallback, alternate_relay_urls,
        cached_client_endpoint, default_public_relay_urls, identity, recover_client_endpoint, resolve_address, runtime,
        send_open,
    },
    conn::{LinkConn, LinkRecv, LinkSend},
    doors::Way,
    kept,
    nearby::{self, lan},
    relays::{Relays, relays_of},
    tailscale,
};

mod line;

pub use line::Line;
pub(crate) use line::line_from_streams;

const PRIMARY_HEAD_START: Duration = Duration::from_secs(3);
const DISCOVERY_HEAD_START: Duration = Duration::from_millis(1500);
const FALLBACK_PATIENCE: Duration = Duration::from_secs(14);

/// Cooperative cancellation token for an in-flight [`dial_until`] call (e.g. when the OS switches
/// network routes or the client closes while waiting on stale sockets).
#[derive(Clone, Default)]
pub struct DialCancel {
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    notify: std::sync::Arc<tokio::sync::Notify>,
}

impl DialCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::Release);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

async fn wait_cancelled(cancel: Option<&DialCancel>) {
    match cancel {
        Some(c) => c.cancelled().await,
        None => std::future::pending().await,
    }
}

struct Dialed {
    ep_index: Option<usize>,
    connection: LinkConn,
    send: LinkSend,
    recv: LinkRecv,
    taken: bool,
    discovered_reach: Vec<String>,
}

async fn open_control_stream(connection: &LinkConn) -> anyhow::Result<(LinkSend, LinkRecv, bool)> {
    let (mut send, mut recv) = connection.open_bi().await?;
    send_open(&mut send, &Open::Control {}).await?;
    let mut taken = [0];
    recv.read_exact(&mut taken).await?;
    Ok((send, recv, taken[0] == 1))
}

async fn connect_candidate(
    endpoint: iroh::Endpoint,
    ep_index: usize,
    to: iroh::EndpointAddr,
    discovered_reach: Vec<String>,
) -> anyhow::Result<Dialed> {
    let quic = endpoint.connect(to, ALPN).await?;
    let connection = LinkConn::Quic(quic);
    let (send, recv, taken) = open_control_stream(&connection).await?;
    Ok(Dialed { ep_index: Some(ep_index), connection, send, recv, taken, discovered_reach })
}

async fn connect_tsnet_candidate(
    home: std::path::PathBuf,
    key: iroh::SecretKey,
    target_id: iroh::EndpointId,
    entry: String,
    host: String,
    port: u16,
    non_nudgeable_failures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> anyhow::Result<Dialed> {
    let conn = match tailscale::dial_tsnet_target(&home, &key, target_id, &host, port).await {
        Ok(conn) => conn,
        Err(err) => {
            if !err.embedded_nudgeable {
                non_nudgeable_failures.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            }
            return Err(err.error);
        }
    };
    let connection = LinkConn::from(conn);
    let (send, recv, taken) = match open_control_stream(&connection).await {
        Ok(streams) => streams,
        Err(err) => {
            // `dial_tsnet_target` already completed TCP + mTLS + yamux; a subsequent control
            // stream failure (e.g. shutting-down daemon) is not a stale local socket/route.
            non_nudgeable_failures.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            return Err(err);
        }
    };
    Ok(Dialed { ep_index: None, connection, send, recv, taken, discovered_reach: vec![entry] })
}

fn keep_reach_entry_for_relays(entry: &str, relays: &Relays) -> bool {
    if entry.is_empty() {
        return false;
    }
    if tailscale::parse_magic_dns(entry).is_some() || tailscale::parse_tsnet_entry(entry).is_some() {
        return *relays == Relays::Tailscale;
    }
    if let Ok(sock) = entry.parse::<SocketAddr>() {
        return allows_ip_for_relays(sock.ip(), relays);
    }
    true
}

fn healed_reach(before: &[String], relays: &Relays, discovered: &[String], connection: &LinkConn) -> Vec<String> {
    let mut next = Vec::new();
    let mut push_unique = |entry: String| {
        if keep_reach_entry_for_relays(&entry, relays) && !next.contains(&entry) {
            next.push(entry);
        }
    };
    for place in discovered {
        push_unique(place.clone());
    }
    if let LinkConn::Quic(quic) = connection {
        let paths = quic.paths();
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
    #[cfg(test)]
    test_nudge_calls: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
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
            #[cfg(test)]
            test_nudge_calls: None,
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
            .path_selector(Arc::new(crate::carrier::IcebowPathSelector::new(allow_tailnet)));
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
    cancel: Option<&DialCancel>,
) -> Option<Dialed> {
    let deadline = tokio::time::Instant::from_std(Instant::now() + budget);
    while !race.is_empty() {
        if cancel.is_some_and(DialCancel::is_cancelled) {
            return None;
        }
        tokio::select! {
            biased;
            () = wait_cancelled(cancel) => return None,
            joined = tokio::time::timeout_at(deadline, race.join_next()) => {
                let Ok(joined) = joined else {
                    return None;
                };
                match joined {
                    Some(Ok(Ok(dialed))) => return Some(dialed),
                    Some(_) => {}
                    None => return None,
                }
            }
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
    dial_with_options(home, DialOptions::production(), nearby::look_host, None)
}

/// Dials a paired host just like [`dial`], but aborts promptly with [`DialError::Unreachable`] if
/// `cancel` is triggered while waiting on stale routes.
pub fn dial_until(home: &Path, cancel: &DialCancel) -> Result<Line, DialError> {
    dial_with_options(home, DialOptions::production(), nearby::look_host, Some(cancel.clone()))
}

fn dial_with_options<F>(
    home: &Path,
    options: DialOptions,
    discover_lan: F,
    cancel: Option<DialCancel>,
) -> Result<Line, DialError>
where
    F: FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static,
{
    if cancel.as_ref().is_some_and(DialCancel::is_cancelled) {
        return Err(DialError::Unreachable);
    }
    let paired = kept::paired_host(home).ok_or(DialError::Unpaired)?;
    let (host, reach) = (paired.host.clone(), paired.reach.clone());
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
        let static_to = crate::carrier::address(&host, &reach).map_err(|_| DialError::Unpaired)?;
        let target_id = static_to.id;
        let primary_ep = open_client_endpoint(key.clone(), &relays, true, &options)
            .await
            .map_err(|why| DialError::Device(format!("it could not open its end of the link: {why:#}")))?;

        let endpoints = Arc::new(Mutex::new(vec![(0usize, primary_ep.clone())]));
        let next_slot = Arc::new(AtomicUsize::new(1));
        let mut race: tokio::task::JoinSet<anyhow::Result<Dialed>> = tokio::task::JoinSet::new();
        let tsnet_targets: Vec<(String, String, u16)> = if relays == Relays::Tailscale {
            reach
                .iter()
                .filter_map(|entry| tailscale::parse_tsnet_entry(entry).map(|(h, p)| (entry.clone(), h, p)))
                .collect()
        } else {
            Vec::new()
        };
        let began = tokio::time::Instant::now();
        // Start `tsnet:` dials immediately without waiting on OS MagicDNS resolution.
        let tsnet_non_nudgeable = Arc::new(AtomicUsize::new(0));
        for (entry, target_host, port) in &tsnet_targets {
            let dialing = connect_tsnet_candidate(
                home_owned.clone(),
                key.clone(),
                target_id,
                entry.clone(),
                target_host.clone(),
                *port,
                Arc::clone(&tsnet_non_nudgeable),
            );
            let reach = reach.clone();
            race.spawn(async move {
                let dialed = dialing.await?;
                lan::head_start(began, &reach).await;
                Ok(dialed)
            });
        }
        let has_tsnet = !tsnet_targets.is_empty();
        let resolve_host = host.clone();
        let resolve_reach = reach.clone();
        let quic_ep = primary_ep.clone();
        race.spawn(async move {
            let resolved = resolve_address(&resolve_host, &resolve_reach).await?;
            if resolved.addrs.is_empty() && has_tsnet {
                anyhow::bail!("no QUIC addresses for Tailscale host");
            }
            connect_candidate(quic_ep, 0, resolved, Vec::new()).await
        });
        let to = static_to;

        // Race the local daemon's already-established peer link concurrently with the direct dial
        // instead of waiting out the full `head_start` when direct reach is blocked or slower.
        let bridge_home = home_owned.clone();
        let bridge_host = host.clone();
        let mut bridge_task =
            tokio::task::spawn_blocking(move || reach_peer_via_local_daemon(&bridge_home, &bridge_host));
        let mut bridge_pending = true;
        let head_deadline = tokio::time::sleep(options.head_start);
        tokio::pin!(head_deadline);
        let mut winner = None;
        loop {
            tokio::select! {
                biased;
                () = wait_cancelled(cancel.as_ref()) => break,
                res = race.join_next(), if !race.is_empty() => {
                    if let Some(Ok(Ok(dialed))) = res {
                        winner = Some(dialed);
                        break;
                    }
                    if !bridge_pending && race.is_empty() {
                        break;
                    }
                }
                res = &mut bridge_task, if bridge_pending => {
                    bridge_pending = false;
                    if let Ok(Some(bridged)) = res {
                        race.abort_all();
                        if ephemeral_eps {
                            let opened = std::mem::take(&mut *endpoints.lock().unwrap_or_else(|e| e.into_inner()));
                            let _ = detach_close_all_except(opened, None);
                        }
                        return Ok(bridged);
                    }
                    if race.is_empty() {
                        break;
                    }
                }
                () = &mut head_deadline => break,
            }
        }

        let mut upgraded_public_ep: Option<(usize, iroh::Endpoint)> = None;
        if winner.is_none() && !cancel.as_ref().is_some_and(DialCancel::is_cancelled) {
            // If the concurrent local daemon peer bridge is still opening (e.g. slow WAN relay),
            // let it finish briefly before launching the full fallback race.
            if bridge_pending {
                let bridged = tokio::select! {
                    biased;
                    () = wait_cancelled(cancel.as_ref()) => None,
                    res = tokio::time::timeout(Duration::from_secs(2), &mut bridge_task) => {
                        res.ok().and_then(Result::ok).flatten()
                    }
                };
                if let Some(bridged) = bridged {
                    race.abort_all();
                    if ephemeral_eps {
                        let opened = std::mem::take(&mut *endpoints.lock().unwrap_or_else(|e| e.into_inner()));
                        let _ = detach_close_all_except(opened, None);
                    }
                    return Ok(bridged);
                }
                if cancel.as_ref().is_some_and(DialCancel::is_cancelled) {
                    race.abort_all();
                    if ephemeral_eps {
                        let opened = std::mem::take(&mut *endpoints.lock().unwrap_or_else(|e| e.into_inner()));
                        let _ = detach_close_all_except(opened, None);
                    }
                    return Err(DialError::Unreachable);
                }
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
                    && std::env::var_os("ICEBOW_DISABLE_PUBLIC_FALLBACK").is_none());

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
            winner = await_race_winner(&mut race, stage_a_budget, cancel.as_ref()).await;

            // Stage B: if Pkarr/DNS is blocked or delayed across networks, inject alternate public
            // relay candidates onto the SAME single public `Endpoint` (`RemoteStateActor` Multipath)
            // so hung relays never serialize setup AND `SameEndpointIdConnected` never evicts our key.
            if winner.is_none()
                && !cancel.as_ref().is_some_and(DialCancel::is_cancelled)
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

            if winner.is_none() && !cancel.as_ref().is_some_and(DialCancel::is_cancelled) {
                let remaining = options.fallback_patience.saturating_sub(fallback_started.elapsed());
                if !remaining.is_zero() {
                    winner = await_race_winner(&mut race, remaining, cancel.as_ref()).await;
                }
            }
        }
        race.abort_all();

        let opened = std::mem::take(&mut *endpoints.lock().unwrap_or_else(|e| e.into_inner()));
        let Some(dialed) = winner else {
            if ephemeral_eps {
                let _ = detach_close_all_except(opened, None);
            } else if !cancel.as_ref().is_some_and(DialCancel::is_cancelled) {
                recover_client_endpoint(&key, &relays, &primary_ep).await;
                if let Some((slot, pub_ep)) = &upgraded_public_ep
                    && *slot != 0
                {
                    recover_client_endpoint(&key, &Relays::Public, pub_ep).await;
                }
                if has_tsnet && tsnet_non_nudgeable.load(Ordering::Acquire) < tsnet_targets.len() {
                    #[cfg(test)]
                    if let Some(counter) = &options.test_nudge_calls {
                        counter.fetch_add(1, Ordering::AcqRel);
                    }
                    tailscale::nudge_on_dial_failure().await;
                }
            }
            if cancel.as_ref().is_some_and(DialCancel::is_cancelled) {
                return Err(DialError::Unreachable);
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

        let active_ep = if ephemeral_eps { detach_close_all_except(opened, dialed.ep_index) } else { None };

        let Dialed { connection, send, recv, taken, discovered_reach, .. } = dialed;
        if !taken {
            connection.close(0, b"bye");
            if let Some(ep) = active_ep {
                tokio::spawn(async move {
                    ep.close().await;
                });
            }
            if paired.may_not_know_us_yet() {
                return Err(DialError::Unreachable);
            }
            kept::forget_host(&home_owned);
            return Err(DialError::Unpaired);
        }
        let healed = healed_reach(&reach_for_clear, &relays, &discovered_reach, &connection);
        if paired.is_provisional() || healed != reach_for_clear {
            let _ = kept::keep(&home_owned, &host_for_clear, &healed);
        }
        connection.seek_lan(host_for_clear, move || {
            // It may have told of other places since.
            let (key, relays, reach) = (key.clone(), relays.clone(), kept::reach_of(&home_owned));
            async move { Some((cached_client_endpoint(key, &relays).await.ok()?, reach)) }
        });
        Ok(line_from_streams(send, recv, Some(connection.clone()), Some(connection), active_ep))
    })
}

/// Opens a control [`Line`] to `target` through this computer's running `icebowd`, which holds a
/// link to it, when `peer_home` is `<icebow_home>/hosts/<peer>`.
pub(crate) fn reach_peer_via_local_daemon(peer_home: &Path, target: &HostId) -> Option<Line> {
    let bridge::Control { read, write, hang_up } = bridge::open_control(peer_home, target)?;
    Some(Line { read, write, hang_up, way: Some(Way::bridged(peer_home.to_path_buf(), target.clone())) })
}

/// Opens a control [`Line`] to the paired computer kept in `peer_home` (`<icebow_home>/hosts/<peer>`)
/// over this computer's running `icebowd`, which holds a link to it.
pub fn dial_via_local_daemon(peer_home: &Path) -> Option<Line> {
    let target = kept::host_of(peer_home)?;
    reach_peer_via_local_daemon(peer_home, &target)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::kept::{device_of, keep};

    fn folder(name: &str) -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("mf-dial-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    #[cfg(unix)]
    fn a_device_that_cannot_keep_its_key_says_so_and_not_that_its_host_is_silent() {
        let home = std::env::temp_dir().join(format!("mf-dial-nokey-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        kept::keep(&home, &HostId("0".repeat(64)), &["127.0.0.1:9".to_owned()]).unwrap();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o555)).unwrap();
        let said = dial(&home).err();
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let Some(DialError::Device(why)) = said else { panic!("it said {said:?}") };
        assert!(why.contains("device.key"), "{why}");
    }

    #[test]
    fn dial_until_aborts_stalled_dial_promptly_when_cancelled() {
        let client_dir = folder("cancel-dial");
        let _ = device_of(&client_dir).unwrap();
        let fake_host = HostId(iroh::SecretKey::generate().public().to_string());
        // RFC 5737 TEST-NET-1 blackhole IP forces dial to wait out head_start + fallback_patience.
        keep(&client_dir, &fake_host, &["192.0.2.1:55399".to_owned()]).unwrap();

        let cancel = DialCancel::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            trigger.cancel();
        });

        let started = Instant::now();
        let res = dial_with_options(
            &client_dir,
            DialOptions {
                head_start: Duration::from_secs(5),
                discovery_head_start: Duration::from_secs(5),
                fallback_patience: Duration::from_secs(10),
                allow_public_upgrade: false,
                relay_pool: Vec::new(),
                test_relay_map: None,
                test_lookup: None,
                relay_only: false,
                test_nudge_calls: None,
            },
            |_| None,
            Some(cancel),
        );
        let elapsed = started.elapsed();
        let _ = std::fs::remove_dir_all(&client_dir);

        assert_eq!(res.err(), Some(DialError::Unreachable));
        assert!(
            elapsed < Duration::from_secs(2),
            "cancelled dial must abort promptly instead of waiting 15s (took {elapsed:?})"
        );
    }

    #[test]
    fn tsnet_dial_failure_gates_nudge_by_failure_kind_on_uncancelled_dials() {
        use std::{
            net::Ipv4Addr,
            sync::{
                Arc,
                atomic::{AtomicUsize, Ordering},
            },
        };

        let host_key = iroh::SecretKey::generate();
        let host_id = HostId(host_key.public().to_string());

        // Case 1: built-in tsnet not running + unreachable MagicDNS -> non-nudgeable; must NOT nudge.
        let dir_not_running = folder("tsnet-nudge-not-running");
        let _ = device_of(&dir_not_running).unwrap();
        keep(&dir_not_running, &host_id, &["tsnet:offline-peer.ts.net:44330".to_owned()]).unwrap();
        let nudges_1 = Arc::new(AtomicUsize::new(0));
        let mut opts_1 = DialOptions::production();
        opts_1.head_start = Duration::from_secs(2);
        opts_1.discovery_head_start = Duration::from_millis(200);
        opts_1.fallback_patience = Duration::from_secs(2);
        opts_1.test_nudge_calls = Some(Arc::clone(&nudges_1));
        assert_eq!(dial_with_options(&dir_not_running, opts_1, |_| None, None).err(), Some(DialError::Unreachable));
        assert_eq!(
            nudges_1.load(Ordering::Acquire),
            0,
            "non-nudgeable tsnet failure (node not started) must not trigger nudge_on_dial_failure"
        );
        let _ = std::fs::remove_dir_all(&dir_not_running);

        // Case 2: TCP + mTLS + yamux succeed, then peer closes before answering Open::Control -> must NOT nudge.
        let dir_post_hs = folder("tsnet-nudge-post-handshake");
        let _ = device_of(&dir_post_hs).unwrap();
        let server_key = host_key.clone();
        let (drop_addr, drop_task) = runtime().block_on(async {
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                if let Ok((stream, _)) = listener.accept().await
                    && let Ok(conn) = crate::tailscale::wire::accept_mtls_yamux(stream, &server_key, None).await
                {
                    conn.close(b"shutting down");
                }
            });
            (addr, task)
        });
        let _drop_route = crate::tailscale::test_mock::register("100.99.42.91", 44330, drop_addr);
        keep(&dir_post_hs, &host_id, &["tsnet:100.99.42.91:44330".to_owned()]).unwrap();
        let nudges_2 = Arc::new(AtomicUsize::new(0));
        let mut opts_2 = DialOptions::production();
        opts_2.head_start = Duration::from_millis(400);
        opts_2.discovery_head_start = Duration::from_millis(100);
        opts_2.fallback_patience = Duration::from_millis(200);
        opts_2.test_nudge_calls = Some(Arc::clone(&nudges_2));
        assert_eq!(dial_with_options(&dir_post_hs, opts_2, |_| None, None).err(), Some(DialError::Unreachable));
        assert_eq!(
            nudges_2.load(Ordering::Acquire),
            0,
            "post-handshake control-stream failure must not trigger nudge_on_dial_failure"
        );
        drop_task.abort();
        let _ = std::fs::remove_dir_all(&dir_post_hs);

        // Case 3: tsnet dial stalls past budget (timeout) -> nudgeable; MUST reach nudge_on_dial_failure.
        let dir_timeout = folder("tsnet-nudge-timeout");
        let _ = device_of(&dir_timeout).unwrap();
        let (stall_addr, stall_task) = runtime().block_on(async {
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((stream, _)) = listener.accept().await {
                    held.push(stream);
                }
            });
            (addr, task)
        });
        let _stall_route = crate::tailscale::test_mock::register("100.99.42.92", 44330, stall_addr);
        keep(&dir_timeout, &host_id, &["tsnet:100.99.42.92:44330".to_owned()]).unwrap();
        let nudges_3 = Arc::new(AtomicUsize::new(0));
        let mut opts_3 = DialOptions::production();
        opts_3.head_start = Duration::from_millis(80);
        opts_3.discovery_head_start = Duration::from_millis(40);
        opts_3.fallback_patience = Duration::from_millis(80);
        opts_3.test_nudge_calls = Some(Arc::clone(&nudges_3));
        assert_eq!(dial_with_options(&dir_timeout, opts_3, |_| None, None).err(), Some(DialError::Unreachable));
        assert_eq!(
            nudges_3.load(Ordering::Acquire),
            1,
            "stalled/timed-out uncancelled tsnet dial must reach nudge_on_dial_failure"
        );
        stall_task.abort();
        let _ = std::fs::remove_dir_all(&dir_timeout);
    }
}
