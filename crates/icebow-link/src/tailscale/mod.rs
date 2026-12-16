//! Tailscale integration: system Tailscale CLI detection (`cli`) and built-in `tsnet`
//! transport (`sidecar`, `wire`, and OS tailnet TCP fallback for Phase 1 mobile clients).

mod cli;
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) mod ffi;
pub(crate) mod nudge;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) mod sidecar;
pub(crate) mod wire;

use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use iroh::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;

pub use cli::{ICEBOW_TSNET_PORT, default_tsnet_hostname, detect, merge_endpoint_ips};
pub(crate) use cli::{
    format_host_port, is_fake_tun_ip, magic_dns_entry, on_tailnet, parse_magic_dns, parse_tsnet_entry, tsnet_entry,
};
#[cfg(any(target_os = "ios", target_os = "android"))]
pub use ffi::{AsyncByteStream, BoxStream, TsnetSupervisor, find_tsnet_binary};
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use ffi::{dial_via_sidecar, nudge_on_dial_failure, tsnet_dir};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use sidecar::{AsyncByteStream, BoxStream, TsnetSupervisor, find_tsnet_binary};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) use sidecar::{dial_via_sidecar, nudge_on_dial_failure, tsnet_dir};
use wire::{TsnetConn, connect_mtls_yamux};

/// Whether built-in Tailscale (`icebow-tsnet` sidecar on desktop, or `libicebow_tsnet.a` on mobile)
/// is available in this build.
pub fn is_tsnet_available() -> bool {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        ffi::is_embedded_linked()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        find_tsnet_binary().is_some()
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn random_hex_32() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| anyhow::anyhow!("OS CSPRNG failed: {err}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);

    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
        }
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_file_name(format!(
        ".{}.tmp.{}.{seq}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        f.write_all(bytes)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).with_context(|| format!("could not write {}", path.display()))?;
    Ok(())
}

const OS_TAILNET_DIAL_TIMEOUT: Duration = Duration::from_secs(8);

/// Persisted built-in Tailscale configuration stored at `<ICEBOW_HOME>/tsnet/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsnetConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
}

pub fn config_path(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("config.json")
}

pub fn load_config(root_home: &Path) -> TsnetConfig {
    std::fs::read(config_path(root_home)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save_config(root_home: &Path, cfg: &TsnetConfig) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(cfg)?;
    write_private_file(&config_path(root_home), &bytes)
}

/// Validates an optional Headscale / custom Tailscale control URL.
/// Empty input returns `Ok(None)`; otherwise requires `http://` or `https://` with a non-empty
/// host and no embedded userinfo credentials or whitespace/control characters.
pub fn validate_control_url(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("control URL must not contain whitespace or control characters");
    }
    let parsed = url::Url::parse(trimmed).context("control URL must be a valid http:// or https:// URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("control URL must start with http:// or https://");
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        bail!("control URL must include a host name");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("control URL must not embed credentials");
    }
    Ok(Some(trimmed.to_owned()))
}

/// Validates an optional Tailscale node hostname (single DNS label, <= 63 chars).
pub fn validate_hostname(raw: &str) -> Result<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 63
        || trimmed.starts_with('-')
        || trimmed.ends_with('-')
        || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        bail!("hostname must be 1-63 letters, digits, or hyphens (not starting or ending with a hyphen)");
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
}

/// Applies a [`icebow_proto::TailscaleLoginRequest`] to `<root_home>/tsnet/config.json`, validating
/// `control_url` and `hostname` (treating `Some("")` as an explicit clear to default), persisting
/// the updated config without ever writing `auth_key` to disk, and returning `(cfg, auth_key)`.
pub fn apply_login_config(
    root_home: &Path,
    req: &icebow_proto::TailscaleLoginRequest,
) -> Result<(TsnetConfig, Option<String>)> {
    let mut cfg = load_config(root_home);
    cfg.enabled = true;
    if let Some(url) = req.control_url.as_deref() {
        cfg.control_url = validate_control_url(url)?;
    }
    if let Some(host) = req.hostname.as_deref() {
        cfg.hostname = validate_hostname(host)?;
    }
    save_config(root_home, &cfg)?;
    let auth_key = req.auth_key.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
    Ok((cfg, auth_key))
}

/// Resets persisted built-in Tailscale config on logout so stale custom `control_url`/`hostname`
/// values do not linger across fresh sign-ins.
pub fn clear_config_on_logout(root_home: &Path) -> Result<()> {
    save_config(root_home, &TsnetConfig::default())
}

/// Resolves the root `ICEBOW_HOME` from either a root home or a `<root>/hosts/<peer>` folder.
pub(crate) fn root_home_for(home: &Path) -> &Path {
    if let Some(hosts_dir) = home.parent()
        && hosts_dir.file_name().and_then(|n| n.to_str()) == Some("hosts")
        && let Some(root) = hosts_dir.parent()
    {
        return root;
    }
    home
}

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
    let root = root_home_for(home);
    let label = format_host_port(target_host, port);

    #[cfg(test)]
    if let Some(stream) = test_mock::dial(target_host, port).await {
        return connect_mtls_yamux(stream, local_key, expected_host, Some(label))
            .await
            .map_err(|error| TsnetDialError { error, embedded_nudgeable: false });
    }

    let sidecar_label = label.clone();
    let sidecar_fut = async {
        let stream = match dial_via_sidecar(root, target_host, port).await {
            Ok(stream) => stream,
            Err(err) => {
                let embedded_nudgeable = nudge::is_nudgeable_embedded_dial_error(&err);
                return Err((err, embedded_nudgeable));
            }
        };
        // TCP through embedded `tsnet` already succeeded; a subsequent mTLS failure is not a
        // stale local socket/route problem.
        connect_mtls_yamux(stream, local_key, expected_host, Some(sidecar_label)).await.map_err(|err| (err, false))
    };
    let os_label = label.clone();
    let os_fut = async {
        let stream = dial_os_tailnet_tcp(target_host, port).await?;
        connect_mtls_yamux(stream, local_key, expected_host, Some(os_label)).await
    };

    tokio::pin!(sidecar_fut);
    tokio::pin!(os_fut);

    tokio::select! {
        res = &mut sidecar_fut => match res {
            Ok(conn) => Ok(conn),
            Err((sidecar_err, embedded_nudgeable)) => match os_fut.await {
                Ok(conn) => Ok(conn),
                Err(os_err) => Err(TsnetDialError {
                    error: anyhow::anyhow!(
                        "tsnet dial to {label} failed (built-in: {sidecar_err:#}; system: {os_err:#})"
                    ),
                    embedded_nudgeable,
                }),
            },
        },
        res = &mut os_fut => match res {
            Ok(conn) => Ok(conn),
            Err(os_err) => match sidecar_fut.await {
                Ok(conn) => Ok(conn),
                Err((sidecar_err, embedded_nudgeable)) => Err(TsnetDialError {
                    error: anyhow::anyhow!(
                        "tsnet dial to {label} failed (system: {os_err:#}; built-in: {sidecar_err:#})"
                    ),
                    embedded_nudgeable,
                }),
            },
        },
    }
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
    if addrs.is_empty() {
        bail!("no tailnet addresses to dial");
    }
    if addrs.len() == 1 {
        let addr = addrs[0];
        let stream = tokio::time::timeout(timeout, TcpStream::connect(addr))
            .await
            .map_err(|_| anyhow::anyhow!("OS tailnet TCP connect to {addr} timed out"))??;
        let _ = stream.set_nodelay(true);
        return Ok(Box::new(stream));
    }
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
    let mut last_err = None;
    while let Some(joined) = race.join_next().await {
        match joined {
            Ok(Ok(stream)) => {
                race.abort_all();
                return Ok(stream);
            }
            Ok(Err(err)) => last_err = Some(err),
            Err(err) => last_err = Some(anyhow::Error::from(err)),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no tailnet addresses to dial")))
}

/// Pure-Rust loopback mock registry so unit and integration tests can exercise full `tsnet:`
/// dialing, mTLS 1.3 + yamux, `Door::stream`, `Line`, `Doors`, and `Open::Pair` without Go.
#[cfg(test)]
pub(crate) mod test_mock {
    use std::{
        collections::HashMap,
        net::SocketAddr,
        sync::{Mutex, OnceLock},
    };

    use tokio::net::TcpStream;

    use crate::tailscale::sidecar::BoxStream;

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
    use std::{
        future::Future,
        io::{Read, Write},
        net::{Ipv4Addr, TcpListener as StdTcpListener},
        pin::Pin,
        sync::{Arc, Mutex},
    };

    use icebow_proto::DeviceId;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::{
        Doors, Gate, Given, Hears, PortProbe, Relays, Says, Ticket, Transport, carrier::runtime, dial,
        listen_with_tsnet, pair, pair_with,
    };

    struct TestGate {
        trusted: Mutex<Vec<DeviceId>>,
    }

    impl Gate for TestGate {
        fn trusts(&self, device: &DeviceId) -> bool {
            self.trusted.lock().unwrap().contains(device)
        }

        fn trust(&self, device: &DeviceId, _name: &str) -> bool {
            let mut list = self.trusted.lock().unwrap();
            if !list.contains(device) {
                list.push(device.clone());
            }
            true
        }

        fn speak(
            &self,
            _device: DeviceId,
            mut hears: Hears,
            mut says: Says,
        ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(async move {
                let mut buf = [0u8; 64];
                while let Ok(n) = hears.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    if says.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            })
        }

        fn opens(&self, device: &DeviceId, port: u16) -> bool {
            self.trusts(device) && port >= 1024
        }
    }

    #[test]
    fn end_to_end_pair_dial_and_doors_over_tsnet_mock_transport() {
        let dir = std::env::temp_dir().join(format!("icebow-tsnet-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let host_dir = dir.join("host");
        let client_root = dir.join("client");
        std::fs::create_dir_all(&host_dir).unwrap();
        std::fs::create_dir_all(&client_root).unwrap();

        let gate = Arc::new(TestGate { trusted: Mutex::new(Vec::new()) });
        let supervisor = TsnetSupervisor::new(host_dir.clone());
        let listening = runtime()
            .block_on(listen_with_tsnet(
                &host_dir.join("host.key"),
                gate.clone(),
                &Relays::Tailscale,
                Some(supervisor.clone()),
            ))
            .unwrap();
        let linked = listening.linked();

        // Bind a local mock TCP listener and feed accepted connections directly into the
        // supervisor's attached `InboundHandler`, simulating `icebow-tsnet` forwarding.
        let (mock_addr, accept_task) = runtime().block_on(async {
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let sup = supervisor.clone();
            let task = tokio::spawn(async move {
                while let Ok((stream, peer)) = listener.accept().await {
                    let _ = stream.set_nodelay(true);
                    sup.inject_test_inbound(Box::new(stream), peer.to_string());
                }
            });
            (addr, task)
        });

        let virtual_ip = "100.99.42.7";
        let tsnet_reach = format!("tsnet:{virtual_ip}:44330");
        let _route = test_mock::register(virtual_ip, 44330, mock_addr);

        assert!(linked.set_tailscale_with_tsnet(Vec::new(), None, vec![tsnet_reach.clone()]));
        let invitation = runtime().block_on(linked.invite());
        assert!(
            invitation.long.reach.contains(&tsnet_reach),
            "invite must include tsnet reach: {:?}",
            invitation.long.reach
        );

        // Pair strictly over the tsnet: reach entry (strip LAN addresses to force tsnet path).
        let tsnet_only_ticket = Ticket {
            host: invitation.long.host.clone(),
            reach: vec![tsnet_reach.clone()],
            secret: invitation.long.secret.clone(),
        };
        let paired_dir = pair(&Given::Far(tsnet_only_ticket), "TestClient", |host| {
            let folder = crate::other(&client_root, host);
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            Ok(folder)
        })
        .expect("pairing over tsnet: must succeed");

        // Rewrite host.json to tsnet:-only so `dial` must use LinkConn::Tsnet.
        pair_with(&paired_dir, &linked.host, std::slice::from_ref(&tsnet_reach), "TsnetHost").unwrap();
        let mut line = dial(&paired_dir).expect("dial over tsnet: must succeed");
        assert_eq!(line.way.as_ref().and_then(|w| w.transport()), Some(Transport::Tailscale));

        // Verify control stream echo over mTLS 1.3 + yamux.
        line.write.write_all(b"ping-tsnet").unwrap();
        let mut buf = [0u8; 10];
        line.read.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping-tsnet");

        // Verify Doors::probe works over LinkConn::Tsnet.
        let doors = Doors::default();
        doors.go(line.way.take().unwrap());
        let local_srv = StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = local_srv.local_addr().unwrap().port();
        assert_eq!(doors.probe(port), PortProbe::Open);
        drop(local_srv);
        assert_eq!(doors.probe(port), PortProbe::Closed);

        (line.hang_up)();
        accept_task.abort();
        runtime().block_on(listening.close());
        let _ = std::fs::remove_dir_all(&dir);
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
    fn offline_first_host_does_not_disrupt_online_second_host_over_tsnet() {
        let dir = std::env::temp_dir().join(format!("icebow-tsnet-multi-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let online_host_dir = dir.join("online_host");
        let client_root = dir.join("client");
        std::fs::create_dir_all(&online_host_dir).unwrap();
        std::fs::create_dir_all(&client_root).unwrap();

        let gate = Arc::new(TestGate { trusted: Mutex::new(Vec::new()) });
        let supervisor = TsnetSupervisor::new(online_host_dir.clone());
        let listening = runtime()
            .block_on(listen_with_tsnet(
                &online_host_dir.join("host.key"),
                gate.clone(),
                &Relays::Tailscale,
                Some(supervisor.clone()),
            ))
            .unwrap();
        let linked = listening.linked();

        let (mock_addr, accept_task) = runtime().block_on(async {
            let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let addr = listener.local_addr().unwrap();
            let sup = supervisor.clone();
            let task = tokio::spawn(async move {
                while let Ok((stream, peer)) = listener.accept().await {
                    let _ = stream.set_nodelay(true);
                    sup.inject_test_inbound(Box::new(stream), peer.to_string());
                }
            });
            (addr, task)
        });

        // Pair host 0 (client_root) to an offline tsnet target, and host 1 (client_root/hosts/<id>)
        // to the running mock tsnet host.
        let offline_key = SecretKey::generate();
        let offline_host_id = icebow_proto::HostId(offline_key.public().to_string());
        pair_with(&client_root, &offline_host_id, &["tsnet:100.99.42.99:44330".to_owned()], "OfflineMac").unwrap();

        let virtual_ip = "100.99.42.8";
        let tsnet_reach = format!("tsnet:{virtual_ip}:44330");
        let _route = test_mock::register(virtual_ip, 44330, mock_addr);
        assert!(linked.set_tailscale_with_tsnet(Vec::new(), None, vec![tsnet_reach.clone()]));

        let online_client_dir = crate::other(&client_root, &linked.host);
        std::fs::create_dir_all(&online_client_dir).unwrap();
        let device = crate::device_of(&online_client_dir).unwrap();
        gate.trust(&device, "Phone");
        pair_with(&online_client_dir, &linked.host, std::slice::from_ref(&tsnet_reach), "OnlinePC").unwrap();

        let mut online_line = dial(&online_client_dir).expect("second host over tsnet: must connect");
        assert_eq!(online_line.way.as_ref().and_then(|w| w.transport()), Some(Transport::Tailscale));

        // Repeatedly fail dialing host 0 while host 1 exchanges traffic.
        let cancel = crate::DialCancel::new();
        let cancel_soon = cancel.clone();
        let fail_thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            cancel_soon.cancel();
        });
        assert!(crate::dial_until(&client_root, &cancel).is_err());
        fail_thread.join().unwrap();

        online_line.write.write_all(b"still-live").unwrap();
        let mut buf = [0u8; 10];
        online_line.read.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"still-live");

        (online_line.hang_up)();
        accept_task.abort();
        runtime().block_on(listening.close());
        let _ = std::fs::remove_dir_all(&dir);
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
