//! Dialing a computer on a tailnet: through built-in Tailscale, and the way the system goes, which is
//! through the Tailscale app where that runs.

use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use iroh::{EndpointId, SecretKey};
use tokio::net::TcpStream;

use super::{
    cli::{format_host_port, is_fake_tun_ip, on_tailnet},
    dial_via_sidecar,
    stream::BoxStream,
    wire::{TsnetConn, connect_mtls_yamux},
};
use crate::kept;

const OS_TAILNET_DIAL_TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) struct TsnetDialError {
    pub(crate) error: anyhow::Error,
    /// `true` when the built-in `tsnet` transport failed with an error that could stem from a
    /// stale local mobile socket/route (e.g. timeout or transport I/O error), as opposed to the
    /// node not being started, the target not being in the tailnet, or active TCP refusal.
    pub(crate) embedded_nudgeable: bool,
}

impl std::fmt::Display for TsnetDialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.error)
    }
}

impl std::fmt::Debug for TsnetDialError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TsnetDialError")
            .field("error", &self.error)
            .field("embedded_nudgeable", &self.embedded_nudgeable)
            .finish()
    }
}

impl std::error::Error for TsnetDialError {}

/// Connects to a `tsnet:<host>:<port>` endpoint over either the local built-in `icebow-tsnet`
/// sidecar (when active) OR plain OS TCP through system Tailscale (so Phase 1 mobile/desktop
/// clients running the Tailscale app can reach built-in-Tailscale hosts).
pub(crate) async fn dial_tsnet_target(
    home: &Path,
    local_key: &SecretKey,
    expected_host: EndpointId,
    target_host: &str,
    port: u16,
) -> std::result::Result<TsnetConn, TsnetDialError> {
    #[cfg(test)]
    if let Some(stream) = test_mock::dial(target_host, port).await {
        return connect_mtls_yamux(stream, local_key, expected_host)
            .await
            .map_err(|error| TsnetDialError { error, embedded_nudgeable: false });
    }

    let built_in = async {
        let root = kept::root_of(home).unwrap_or(home);
        let stream = dial_via_sidecar(root, target_host, port)
            .await
            .map_err(|error| TsnetDialError { embedded_nudgeable: is_nudgeable_embedded_dial_error(&error), error })?;
        // TCP through embedded `tsnet` already succeeded; a subsequent mTLS failure is not a
        // stale local socket/route problem.
        let linked = connect_mtls_yamux(stream, local_key, expected_host).await;
        linked.map_err(|error| TsnetDialError { error, embedded_nudgeable: false })
    };
    let system = async {
        let stream = dial_os_tailnet_tcp(target_host, port).await?;
        connect_mtls_yamux(stream, local_key, expected_host).await
    };
    tokio::pin!(built_in, system);

    // Whichever gets there first; the one that fails leaves it to the other.
    let (built_in, system) = tokio::select! {
        linked = &mut built_in => match linked {
            Ok(linked) => return Ok(linked),
            Err(why) => (why, system.await),
        },
        linked = &mut system => match linked {
            Ok(linked) => return Ok(linked),
            Err(why) => match built_in.await {
                Ok(linked) => return Ok(linked),
                Err(built_in) => (built_in, Err(why)),
            },
        },
    };
    system.map_err(|system| TsnetDialError {
        error: anyhow::anyhow!(
            "tsnet dial to {} failed (built-in: {:#}; system: {system:#})",
            format_host_port(target_host, port),
            built_in.error
        ),
        embedded_nudgeable: built_in.embedded_nudgeable,
    })
}

/// Returns `true` when an embedded `tsnet` dial error could plausibly be caused by a stale local
/// mobile socket, DERP route, or stalled startup (`Starting`/`NoState`), and `false` when the
/// error proves either that the node isn't started/logged in, the target isn't in the tailnet, or
/// the remote peer actively replied over the tailnet.
fn is_nudgeable_embedded_dial_error(err: &anyhow::Error) -> bool {
    let msg = format!("{err:#}").to_ascii_lowercase();
    if msg.contains("built-in tailscale is not running") {
        return msg.contains("(state: starting)") || msg.contains("(state: nostate)");
    }
    !(msg.contains("tsnet node is not started")
        || msg.contains("is not linked into this mobile build")
        || msg.contains("is not a peer in this tailnet")
        || msg.contains("is not a tailnet address")
        || msg.contains("zoned ip addresses are not permitted")
        || msg.contains("connection refused"))
}

/// Selects candidate socket addresses from an OS MagicDNS lookup for a `tsnet:` target.
///
/// Prefers direct tailnet IPs (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`) and also accepts RFC 2544
/// Fake-IP TUN addresses (`198.18.0.0/15`, used by Shadowrocket/Surge/Clash when routing `*.ts.net`
/// through an embedded Tailscale outbound). Public, LAN, and loopback IPs remain rejected; every
/// dialed peer is still strictly authenticated by mTLS 1.3 pinned to the expected Ed25519 `EndpointId`.
fn filter_os_tailnet_magic_dns_addrs(found: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut tailnet = Vec::new();
    let mut fake_tun = Vec::new();
    for addr in found {
        let canonical = addr.ip().to_canonical();
        let sock = SocketAddr::new(canonical, addr.port());
        if on_tailnet(canonical) {
            if !tailnet.contains(&sock) {
                tailnet.push(sock);
            }
        } else if is_fake_tun_ip(canonical) && !fake_tun.contains(&sock) {
            fake_tun.push(sock);
        }
    }
    tailnet.extend(fake_tun);
    tailnet
}

async fn dial_os_tailnet_tcp(host: &str, port: u16) -> Result<BoxStream> {
    let addrs: Vec<SocketAddr> = if let Ok(ip) = host.parse::<IpAddr>() {
        let canonical = ip.to_canonical();
        if !on_tailnet(canonical) {
            bail!("{host} is not a tailnet IP");
        }
        vec![SocketAddr::new(canonical, port)]
    } else {
        let found = tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host((host, port)))
            .await
            .context("MagicDNS lookup timed out")??;
        let tailnet = filter_os_tailnet_magic_dns_addrs(found);
        if tailnet.is_empty() {
            bail!("MagicDNS {host} resolved to no tailnet IPs");
        }
        tailnet
    };

    connect_first_tcp(addrs, OS_TAILNET_DIAL_TIMEOUT).await
}

async fn connect_first_tcp(addrs: Vec<SocketAddr>, timeout: Duration) -> Result<BoxStream> {
    let mut race = tokio::task::JoinSet::new();
    for addr in addrs {
        race.spawn(async move {
            let stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
                .await
                .map_err(|_| anyhow::anyhow!("OS tailnet TCP connect to {addr} timed out"))??;
            let _ = stream.set_nodelay(true);
            Ok::<BoxStream, anyhow::Error>(Box::new(stream))
        });
    }
    let mut last = anyhow::anyhow!("no tailnet addresses to dial");
    while let Some(joined) = race.join_next().await {
        match joined.map_err(anyhow::Error::from).flatten() {
            Ok(stream) => return Ok(stream),
            Err(why) => last = why,
        }
    }
    Err(last)
}

/// Pure-Rust loopback mock registry so unit and integration tests can exercise full `tsnet:`
/// dialing, mTLS 1.3 + yamux, `Door::stream`, `Line`, `Doors`, and `Open::Pair` without Go.
#[cfg(test)]
pub(crate) mod test_mock {
    use std::{
        collections::HashMap,
        net::{IpAddr, SocketAddr},
        sync::{Mutex, OnceLock},
        time::Duration,
    };

    use tokio::net::TcpStream;

    use super::BoxStream;

    type Routes = Mutex<HashMap<(String, u16), SocketAddr>>;

    fn routes() -> &'static Routes {
        static ROUTES: OnceLock<Routes> = OnceLock::new();
        ROUTES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(crate) struct RouteGuard {
        key: (String, u16),
    }

    impl Drop for RouteGuard {
        fn drop(&mut self) {
            routes().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
        }
    }

    pub(crate) fn register(virtual_host: &str, virtual_port: u16, local_addr: SocketAddr) -> RouteGuard {
        let key = (virtual_host.to_ascii_lowercase(), virtual_port);
        routes().lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), local_addr);
        RouteGuard { key }
    }

    type Names = Mutex<HashMap<String, (Duration, IpAddr)>>;

    fn names() -> &'static Names {
        static NAMES: OnceLock<Names> = OnceLock::new();
        NAMES.get_or_init(Names::default)
    }

    pub(crate) struct NameGuard(String);

    impl Drop for NameGuard {
        fn drop(&mut self) {
            names().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
        }
    }

    /// Has the MagicDNS name `name` lead to `ip`, which takes `takes` to be heard.
    pub(crate) fn name(name: &str, takes: Duration, ip: IpAddr) -> NameGuard {
        names().lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_owned(), (takes, ip));
        NameGuard(name.to_owned())
    }

    pub(crate) async fn look_up(name: &str, port: u16) -> Option<[SocketAddr; 1]> {
        let (takes, ip) = names().lock().unwrap_or_else(|e| e.into_inner()).get(name).copied()?;
        tokio::time::sleep(takes).await;
        Some([SocketAddr::new(ip, port)])
    }

    pub(crate) async fn dial(host: &str, port: u16) -> Option<BoxStream> {
        let target =
            routes().lock().unwrap_or_else(|e| e.into_inner()).get(&(host.to_ascii_lowercase(), port)).copied()?;
        let stream = TcpStream::connect(target).await.ok()?;
        let _ = stream.set_nodelay(true);
        Some(Box::new(stream))
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::carrier::runtime;

    #[test]
    fn only_what_a_stale_socket_may_explain_has_the_node_nudged() {
        for (why, nudgeable) in [
            ("tsnet node is not started", false),
            ("built-in Tailscale is not running (state: NeedsLogin)", false),
            ("built-in Tailscale is not running (state: Stopped)", false),
            ("built-in Tailscale FFI library is not linked into this mobile build", false),
            ("target IP 100.64.0.9 is not a peer in this tailnet", false),
            ("dial tcp 100.64.0.9:44330: connect: connection refused", false),
            ("built-in Tailscale is not running (state: Starting)", true),
            ("built-in Tailscale is not running (state: NoState)", true),
            ("dial tcp 100.64.0.9:44330: i/o timeout", true),
            ("context deadline exceeded", true),
        ] {
            assert_eq!(is_nudgeable_embedded_dial_error(&anyhow::anyhow!(why)), nudgeable, "{why}");
        }
    }

    #[test]
    fn os_tailnet_magic_dns_filter_prefers_tailnet_allows_fake_tun_and_rejects_other_ips() {
        let candidates: Vec<SocketAddr> = vec![
            "192.168.1.20:44330".parse().unwrap(),
            "127.0.0.1:44330".parse().unwrap(),
            "198.18.0.42:44330".parse().unwrap(),
            "100.113.187.0:44330".parse().unwrap(),
            "8.8.8.8:44330".parse().unwrap(),
            "[fd7a:115c:a1e0::1739:bb02]:44330".parse().unwrap(),
            "198.18.0.42:44330".parse().unwrap(),
        ];
        let kept = filter_os_tailnet_magic_dns_addrs(candidates);
        assert_eq!(
            kept,
            vec![
                "100.113.187.0:44330".parse().unwrap(),
                "[fd7a:115c:a1e0::1739:bb02]:44330".parse().unwrap(),
                "198.18.0.42:44330".parse().unwrap(),
            ]
        );

        let fake_only = filter_os_tailnet_magic_dns_addrs(["198.19.1.7:44330".parse().unwrap()]);
        assert_eq!(fake_only, vec!["198.19.1.7:44330".parse().unwrap()]);

        let rejected = filter_os_tailnet_magic_dns_addrs([
            "192.168.1.5:44330".parse().unwrap(),
            "1.1.1.1:44330".parse().unwrap(),
            "127.0.0.1:44330".parse().unwrap(),
        ]);
        assert!(rejected.is_empty(), "non-tailnet, non-Fake-IP addresses must be rejected: {rejected:?}");
    }

    #[test]
    fn connect_first_tcp_races_multiple_candidates_and_picks_live_socket() {
        runtime().block_on(async {
            let dead = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let dead_addr = dead.local_addr().unwrap();
            drop(dead);

            let live = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let live_addr = live.local_addr().unwrap();

            let accept = tokio::spawn(async move {
                let (mut s, _) = live.accept().await.unwrap();
                s.write_all(b"ok").await.unwrap();
            });

            let mut stream =
                connect_first_tcp(vec![dead_addr, live_addr], Duration::from_secs(2)).await.expect("live wins race");
            let mut buf = [0u8; 2];
            stream.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"ok");
            accept.await.unwrap();
        });
    }
}
