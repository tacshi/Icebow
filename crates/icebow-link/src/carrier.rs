use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    pin::Pin,
    str::FromStr,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use icebow_proto::HostId;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl, SecretKey, TransportAddr,
    address_lookup::{DnsAddressLookup, PkarrPublisher, PkarrResolver},
    endpoint::{
        Connection, LocalTransportAddr, presets,
        transports::{Addr, AddrKind, PathSelection, PathSelectionContext, PathSelectionData, PathSelector},
    },
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{
    RelayProbe, Transport, proxy,
    relays::{PUBLIC_RELAY_HINT, Relays, is_public_relay_url, relay, relays_of},
    tailscale::{self, is_fake_tun_ip, on_tailnet},
};

const MAGIC_DNS_RESOLVE_WAIT: Duration = Duration::from_millis(1500);
const IPV6_RTT_ADVANTAGE: Duration = Duration::from_millis(3);
const RTT_SWITCHING_MIN: Duration = Duration::from_millis(5);
const ENDPOINT_NUDGE_TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("icebow-link")
            .enable_all()
            .build()
            .expect("a runtime for the link");
        #[cfg(any(target_os = "android", target_os = "ios"))]
        tailscale::ensure_sigchld_on_altstack(rt.handle());
        rt
    })
}

pub(crate) const ALPN: &[u8] = b"icebow/link/1";

const HEADER: usize = 4096;

pub(crate) const PROBE_CLOSED: u8 = 0;
pub(crate) const PROBE_OPEN: u8 = 1;
pub(crate) const PROBE_DENIED: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "snake_case")]
pub(crate) enum Open {
    Control {},
    Reverse {},
    Pair {
        name: String,
        #[serde(default)]
        far: bool,
    },
    Tcp {
        port: u16,
    },
    Probe {
        port: u16,
    },
}

pub(crate) async fn send_open<W: AsyncWrite + Unpin>(send: &mut W, open: &Open) -> Result<()> {
    let body = serde_json::to_vec(open)?;
    send.write_u16(u16::try_from(body.len())?).await?;
    send.write_all(&body).await?;
    Ok(())
}

pub(crate) async fn recv_open<R: AsyncRead + Unpin>(recv: &mut R) -> Result<Open> {
    let len = recv.read_u16().await? as usize;
    anyhow::ensure!(len <= HEADER, "a stream's header is too long");
    let mut body = vec![0; len];
    recv.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

pub fn valid_host(host: &HostId) -> bool {
    EndpointId::from_str(&host.0).is_ok()
}

#[cfg(windows)]
fn current_user_sid() -> Option<&'static str> {
    static SID: OnceLock<Option<String>> = OnceLock::new();
    SID.get_or_init(|| {
        use std::ptr;
        use windows_sys::Win32::{
            Foundation::{CloseHandle, HANDLE, LocalFree},
            Security::{
                Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
            },
            System::Threading::{GetCurrentProcess, OpenProcessToken},
        };

        let mut token: HANDLE = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            unsafe { CloseHandle(token) };
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed) };
        unsafe { CloseHandle(token) };
        if ok == 0 {
            return None;
        }
        let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
        let mut wide_sid: *mut u16 = ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut wide_sid) } == 0 || wide_sid.is_null() {
            return None;
        }
        let mut len = 0usize;
        while len < 256 && unsafe { *wide_sid.add(len) } != 0 {
            len += 1;
        }
        let user_sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide_sid, len) });
        unsafe { LocalFree(wide_sid.cast()) };
        Some(user_sid)
    })
    .as_deref()
}

/// Applies a protected user-only DACL directly to `path` via `SetKernelObjectSecurity` in O(1).
///
/// Unlike `SetNamedSecurityInfoW`, this updates only `path`'s own security descriptor and never
/// recursively traverses child trees (such as `<ICEBOW_HOME>\worktrees`). Directories keep `OICI`
/// ACEs so newly created children still inherit the protected DACL.
#[cfg(windows)]
fn harden_windows_private(path: &Path, is_dir: bool) {
    use std::{
        ffi::OsStr,
        fs::OpenOptions,
        os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, DACL_SECURITY_INFORMATION,
            SetKernelObjectSecurity,
        },
        Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, WRITE_DAC,
        },
    };

    let Some(user_sid) = current_user_sid() else {
        return;
    };
    let sddl = if is_dir {
        format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})")
    } else {
        format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{user_sid})")
    };
    let wide_sddl: Vec<u16> = OsStr::new(&sddl).encode_wide().chain(std::iter::once(0)).collect();
    let mut sd: *mut std::ffi::c_void = ptr::null_mut();
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(wide_sddl.as_ptr(), 1, &mut sd, ptr::null_mut()) }
        == 0
        || sd.is_null()
    {
        return;
    }
    let mut flags = FILE_FLAG_OPEN_REPARSE_POINT;
    if is_dir {
        flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    if let Ok(file) = OpenOptions::new()
        .access_mode(WRITE_DAC)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(flags)
        .open(path)
    {
        unsafe {
            SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION, sd);
        }
    }
    unsafe { LocalFree(sd) };
}

#[cfg(windows)]
fn harden_windows_private_once(path: &Path, is_dir: bool) {
    use std::{collections::HashSet, path::PathBuf, sync::Mutex};

    static HARDENED: OnceLock<Mutex<HashSet<(PathBuf, bool)>>> = OnceLock::new();
    let seen = HARDENED.get_or_init(|| Mutex::new(HashSet::new()));
    let key = (path.to_path_buf(), is_dir);
    if let Ok(guard) = seen.lock()
        && guard.contains(&key)
    {
        return;
    }
    harden_windows_private(path, is_dir);
    if let Ok(mut guard) = seen.lock() {
        if guard.len() >= 512 {
            guard.clear();
        }
        guard.insert(key);
    }
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    if let Some(folder) = path.parent() {
        if !folder.exists() {
            std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        }
        #[cfg(unix)]
        if let Ok(meta) = std::fs::metadata(folder) {
            use std::os::unix::fs::PermissionsExt;
            let tightened = meta.permissions().mode() & 0o700;
            if (meta.permissions().mode() & 0o777) != tightened {
                let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(tightened));
            }
        }
        #[cfg(windows)]
        harden_windows_private(folder, true);
    }
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    #[cfg(unix)]
    {
        use std::{
            io::Write,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        if let Err(why) = file.write_all(bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(why).with_context(|| format!("could not write {}", path.display()));
        }
        drop(file);
    }
    #[cfg(not(unix))]
    {
        if let Err(why) = std::fs::write(&tmp, bytes) {
            let _ = std::fs::remove_file(&tmp);
            return Err(why).with_context(|| format!("could not write {}", path.display()));
        }
        #[cfg(windows)]
        harden_windows_private(&tmp, false);
    }
    for attempt in 0..10 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => {
                #[cfg(windows)]
                harden_windows_private(path, false);
                return Ok(());
            }
            Err(why) if attempt < 9 && why.kind() == std::io::ErrorKind::PermissionDenied => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(why) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(why).with_context(|| format!("could not write {}", path.display()));
            }
        }
    }
    Ok(())
}

pub(crate) fn identity(path: &Path) -> Result<SecretKey> {
    if let Ok(kept) = std::fs::read_to_string(path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(folder) = path.parent()
                && let Ok(meta) = std::fs::metadata(folder)
            {
                let tightened = meta.permissions().mode() & 0o700;
                if (meta.permissions().mode() & 0o777) != tightened {
                    let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(tightened));
                }
            }
            if let Ok(meta) = std::fs::metadata(path) {
                let tightened = meta.permissions().mode() & 0o600;
                if (meta.permissions().mode() & 0o777) != tightened {
                    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(tightened));
                }
            }
        }
        #[cfg(windows)]
        {
            if let Some(folder) = path.parent() {
                harden_windows_private_once(folder, true);
            }
            harden_windows_private_once(path, false);
        }
        return SecretKey::from_str(kept.trim()).ok().with_context(|| format!("{} is not a key", path.display()));
    }
    let key = SecretKey::generate();
    let hex: String = key.to_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    write_private(path, hex.as_bytes())?;
    Ok(key)
}

pub(crate) fn secret() -> String {
    SecretKey::generate().to_bytes()[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn id_of(path: &Path) -> Result<String> {
    Ok(name_of(identity(path)?.public()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PathTier {
    Primary,
    /// Through Tailscale, which takes its own share of the time a path with no tunnel does not.
    Tailnet,
    Backup,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum CandidatePathKind {
    Ip { remote: IpAddr, local: Option<IpAddr>, ipv6: bool },
    Relay,
    Other,
}

pub(crate) fn path_sort_key(kind: CandidatePathKind, rtt: Duration, allow_tailnet: bool) -> Option<(PathTier, i128)> {
    match kind {
        CandidatePathKind::Ip { remote, local, ipv6 } => {
            if !allows_ip_on_path(remote, allow_tailnet)
                || local.is_some_and(|ip| !allows_local_ip_on_path(ip, allow_tailnet))
            {
                return None;
            }
            let bias = if ipv6 { -(IPV6_RTT_ADVANTAGE.as_nanos() as i128) } else { 0 };
            let tier = if on_tailnet(remote) { PathTier::Tailnet } else { PathTier::Primary };
            Some((tier, (rtt.as_nanos() as i128).saturating_add(bias)))
        }
        CandidatePathKind::Relay => Some((PathTier::Backup, rtt.as_nanos() as i128)),
        CandidatePathKind::Other => Some((PathTier::Primary, rtt.as_nanos() as i128)),
    }
}

fn should_switch_path(current_key: Option<(PathTier, i128)>, best_key: (PathTier, i128)) -> bool {
    let Some((current_tier, current_biased)) = current_key else {
        return true;
    };
    if current_tier != best_key.0 { true } else { best_key.1 + RTT_SWITCHING_MIN.as_nanos() as i128 <= current_biased }
}

/// Custom [`PathSelector`] matching `iroh`'s `BiasedRttPathSelector` while isolating Tailscale
/// (`100.64.0.0/10`, `fd7a:115c:a1e0::/48`) to `Relays::Tailscale` and rejecting Fake-IP TUN
/// (`198.18.0.0/15`) routes in every mode.
#[derive(Debug, Clone)]
pub(crate) struct IcebowPathSelector {
    allow_tailnet: bool,
}

impl IcebowPathSelector {
    pub(crate) const fn new(allow_tailnet: bool) -> Self {
        Self { allow_tailnet }
    }
}

impl PathSelector for IcebowPathSelector {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        let current = ctx.current();
        let mut best: Option<(PathSelectionData<'_>, (PathTier, i128))> = None;
        let mut current_key: Option<(PathTier, i128)> = None;

        for psd in ctx.paths() {
            let Some(stats) = psd.stats() else { continue };
            let network_path = psd.network_path();
            let kind = match network_path.remote() {
                Addr::Ip(sock) => {
                    let local = match network_path.local() {
                        LocalTransportAddr::Ip(ip) => ip,
                        _ => None,
                    };
                    CandidatePathKind::Ip { remote: sock.ip(), local, ipv6: network_path.addr_kind() == AddrKind::IpV6 }
                }
                Addr::Relay(..) => CandidatePathKind::Relay,
                Addr::Custom(..) => CandidatePathKind::Other,
            };
            let Some(key) = path_sort_key(kind, stats.rtt, self.allow_tailnet) else {
                continue;
            };
            if Some(network_path) == current && current_key.is_none_or(|c| key < c) {
                current_key = Some(key);
            }
            if best.as_ref().is_none_or(|(_, b)| key < *b) {
                best = Some((psd, key));
            }
        }

        let mut selection = PathSelection::none();
        if let Some((best_psd, best_key)) = best
            && should_switch_path(current_key, best_key)
        {
            selection.set(&best_psd);
        }
        selection
    }
}

pub(crate) async fn endpoint(key: SecretKey, accepts: bool, relays: &Relays, port: Option<u16>) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let allow_tailnet = *relays == Relays::Tailscale;
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(relays.mode())
        .path_selector(Arc::new(IcebowPathSelector::new(allow_tailnet)));
    if let Some(proxy_url) = proxy::iroh_proxy_url(&proxy::proxy(), relays) {
        builder = builder.proxy_url(proxy_url);
    }
    if *relays == Relays::Public {
        if accepts {
            builder = builder.address_lookup(PkarrPublisher::n0_dns());
        }
        builder = builder.address_lookup(PkarrResolver::n0_dns()).address_lookup(DnsAddressLookup::n0_dns());
    }
    if let Some(port) = port {
        builder = builder.bind_addr((Ipv4Addr::UNSPECIFIED, port)).ok().context("that is not a port to listen on")?;
    }
    if accepts {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder.bind().await?)
}

/// Binds a client-only public-relay [`Endpoint`] with Pkarr/DNS discovery when `with_lookup` is set.
pub(crate) async fn public_client_endpoint(key: SecretKey, with_lookup: bool) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(RelayMode::Default)
        .path_selector(Arc::new(IcebowPathSelector::new(false)));
    if let Some(proxy_url) = proxy::iroh_proxy_url(&proxy::proxy(), &Relays::Public) {
        builder = builder.proxy_url(proxy_url);
    }
    if with_lookup {
        builder = builder.address_lookup(PkarrResolver::n0_dns()).address_lookup(DnsAddressLookup::n0_dns());
    }
    Ok(builder.bind().await?)
}

/// Binds a throwaway relay-only [`Endpoint`] with a fresh key, for checking whether a host is
/// reachable through its relay the way a remote computer would reach it.
pub(crate) async fn relay_probe_endpoint(relays: &Relays) -> Result<Endpoint> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .relay_mode(relays.mode())
        .clear_ip_transports();
    if let Some(proxy_url) = proxy::iroh_proxy_url(&proxy::proxy(), relays) {
        builder = builder.proxy_url(proxy_url);
    }
    Ok(builder.bind().await?)
}

const RELAY_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Probes a custom relay address (`https://<token>@relay.example.com`) using a throwaway
/// relay-only iroh endpoint, verifying transport reachability, TLS, and token authentication.
pub fn probe_relay(address: &str) -> std::result::Result<RelayProbe, String> {
    runtime().block_on(probe_relay_async(address))
}

/// Async variant of [`probe_relay`].
pub async fn probe_relay_async(address: &str) -> std::result::Result<RelayProbe, String> {
    probe_relay_with_timeout(address, RELAY_PROBE_TIMEOUT).await
}

async fn probe_relay_with_timeout(address: &str, timeout: Duration) -> std::result::Result<RelayProbe, String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Enter a relay address first (https://<token>@relay.example.com).".to_owned());
    }
    let Some((url, token)) = relay(trimmed) else {
        return Err("Relay address must look like https://<token>@relay.example.com.".to_owned());
    };
    let host = url.host_str().unwrap_or("relay").to_owned();
    let relays = Relays::Own(trimmed.to_owned());
    let started = Instant::now();
    let endpoint = relay_probe_endpoint(&relays).await.map_err(|err| format!("Could not start relay test: {err}"))?;
    let connected = tokio::time::timeout(timeout, endpoint.online()).await.is_ok() && has_connected_relay(&endpoint);
    let latency_ms = started.elapsed().as_millis().max(1) as u64;
    endpoint.close().await;
    if connected {
        return Ok(RelayProbe { url: url.to_string(), latency_ms });
    }
    if token.is_some() {
        Err(format!(
            "Could not connect to {host}. Check that icebow-relay is running, HTTPS is reachable, and the token matches."
        ))
    } else {
        Err(format!(
            "Could not connect to {host}. Check that icebow-relay is running, HTTPS is reachable, and include its token \
             if required."
        ))
    }
}

type ClientEndpointPool = std::sync::Mutex<std::collections::HashMap<([u8; 32], String), Endpoint>>;

fn client_endpoint_pool() -> &'static ClientEndpointPool {
    static POOL: OnceLock<ClientEndpointPool> = OnceLock::new();
    POOL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Evicts and closes all cached client [`Endpoint`]s so subsequent dials bind fresh endpoints with
/// updated network/proxy settings.
pub(crate) fn clear_client_endpoints() {
    let drained: Vec<Endpoint> = {
        let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        pool.drain().map(|(_, ep)| ep).collect()
    };
    if drained.is_empty() {
        return;
    }
    runtime().spawn(async move {
        for ep in drained {
            ep.close().await;
        }
    });
}

/// Returns a shared, long-lived client [`Endpoint`] for `(key, relays)` so repeated or concurrent
/// dials reuse an already-online relay session and never trigger `Status::SameEndpointIdConnected`
/// self-eviction on `iroh-relay`.
pub(crate) async fn cached_client_endpoint(key: SecretKey, relays: &Relays) -> Result<Endpoint> {
    let cache_key = (key.to_bytes(), relays.name().to_owned());
    {
        let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = pool.get(&cache_key) {
            if !existing.is_closed() {
                return Ok(existing.clone());
            }
            pool.remove(&cache_key);
        }
    }
    let fresh = if *relays == Relays::Public {
        public_client_endpoint(key, true).await?
    } else {
        endpoint(key, false, relays, None).await?
    };
    let raced = {
        let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = pool.get(&cache_key).filter(|ep| !ep.is_closed()).cloned() {
            Some(existing)
        } else {
            pool.insert(cache_key, fresh.clone());
            None
        }
    };
    if let Some(raced) = raced {
        fresh.close().await;
        return Ok(raced);
    }
    Ok(fresh)
}

async fn close_endpoint_bounded(dead: Endpoint) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        dead.close().await;
        let _ = tx.send(());
    });
    let _ = tokio::time::timeout(ENDPOINT_NUDGE_TIMEOUT, rx).await;
}

/// Nudges all cached client [`Endpoint`]s after an OS network route transition (e.g., Wi-Fi <-> 5G),
/// closing any public/custom-relay endpoint whose relay connection dropped so subsequent dials bind
/// cleanly on the new route. Each operation is bounded so a wedged post-suspension socket can never
/// stall mobile foreground recovery.
pub(crate) async fn nudge_client_endpoints() {
    let entries: Vec<(([u8; 32], String), Endpoint)> = {
        let pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
        pool.iter().map(|(k, ep)| (k.clone(), ep.clone())).collect()
    };
    for (cache_key, ep) in entries {
        if ep.is_closed() {
            let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
            pool.remove(&cache_key);
            continue;
        }
        let uses_relay = cache_key.1 != "off" && cache_key.1 != "tailscale";
        if uses_relay && !has_connected_relay(&ep) {
            let removed = {
                let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
                pool.remove(&cache_key)
            };
            if let Some(dead) = removed {
                close_endpoint_bounded(dead).await;
            }
        } else {
            let _ = tokio::time::timeout(ENDPOINT_NUDGE_TIMEOUT, ep.network_change()).await;
        }
    }
}

/// Nudges a cached client [`Endpoint`] after a failed dial; if its configured relay is disconnected,
/// evicts and closes it (bounded so a stuck socket cannot hang dial retries) before the next attempt.
pub(crate) async fn recover_client_endpoint(key: &SecretKey, relays: &Relays, ep: &Endpoint) {
    if matches!(relays, Relays::Public | Relays::Own(_)) && !has_connected_relay(ep) {
        let cache_key = (key.to_bytes(), relays.name().to_owned());
        let removed = {
            let mut pool = client_endpoint_pool().lock().unwrap_or_else(|e| e.into_inner());
            if pool.get(&cache_key).is_some_and(|cached| !cached.is_closed()) { pool.remove(&cache_key) } else { None }
        };
        if let Some(dead) = removed {
            close_endpoint_bounded(dead).await;
        }
    } else {
        let _ = tokio::time::timeout(ENDPOINT_NUDGE_TIMEOUT, ep.network_change()).await;
    }
}

pub(crate) fn connected_relay_urls(endpoint: &Endpoint) -> Vec<RelayUrl> {
    use iroh::Watcher as _;
    endpoint
        .home_relay_status()
        .get()
        .into_iter()
        .filter(iroh::endpoint::RelayStatus::is_connected)
        .map(|status| status.url().clone())
        .collect()
}

pub(crate) fn has_connected_relay(endpoint: &Endpoint) -> bool {
    !connected_relay_urls(endpoint).is_empty()
}

pub(crate) fn port_of(endpoint: &Endpoint) -> Option<u16> {
    endpoint.bound_sockets().iter().find(|bound| bound.is_ipv4()).map(SocketAddr::port)
}

pub(crate) fn ipv6_port_of(endpoint: &Endpoint) -> Option<u16> {
    endpoint.bound_sockets().iter().find(|bound| bound.is_ipv6()).map(SocketAddr::port)
}

fn port_for_ip(endpoint: &Endpoint, ip: IpAddr) -> Option<u16> {
    match ip.to_canonical() {
        IpAddr::V4(_) => port_of(endpoint),
        IpAddr::V6(_) => ipv6_port_of(endpoint),
    }
}

pub(crate) fn name_of(id: EndpointId) -> String {
    id.to_string()
}

pub(crate) fn allows_ip_on_path(ip: IpAddr, allow_tailnet: bool) -> bool {
    !is_fake_tun_ip(ip) && (allow_tailnet || !on_tailnet(ip))
}

/// Local source IPs on a validated QUIC path may exit a local Fake-IP TUN default gateway
/// (`198.18.0.0/15`, e.g. Clash/Surge/Shadowrocket `utun`) to reach a real public `remote`,
/// while Tailscale `utun` interfaces remain isolated to `Relays::Tailscale`.
pub(crate) fn allows_local_ip_on_path(ip: IpAddr, allow_tailnet: bool) -> bool {
    allow_tailnet || !on_tailnet(ip)
}

pub(crate) fn allows_ip_for_relays(ip: IpAddr, relays: &Relays) -> bool {
    allows_ip_on_path(ip, *relays == Relays::Tailscale)
}

pub(crate) fn collect_near_addrs(
    port: u16,
    outward: Option<IpAddr>,
    bound: impl IntoIterator<Item = IpAddr>,
) -> Vec<String> {
    let mut near = Vec::new();
    let mut push_unique = |addr: SocketAddr| {
        let text = addr.to_string();
        if !near.contains(&text) {
            near.push(text);
        }
    };
    if let Some(ip) = outward
        && !ip.is_loopback()
        && !ip.is_unspecified()
        && !on_tailnet(ip)
        && !is_fake_tun_ip(ip)
    {
        push_unique(SocketAddr::new(ip, port));
    }
    for ip in bound {
        if let IpAddr::V4(v4) = ip.to_canonical()
            && !v4.is_loopback()
            && !v4.is_unspecified()
            && !on_tailnet(IpAddr::V4(v4))
            && !is_fake_tun_ip(IpAddr::V4(v4))
        {
            push_unique(SocketAddr::from((v4, port)));
        }
    }
    push_unique(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    near
}

pub(crate) fn near(endpoint: &Endpoint) -> Vec<String> {
    let Some(port) = port_of(endpoint) else { return Vec::new() };
    let outward = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .and_then(|socket| socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).and_then(|()| socket.local_addr()))
        .ok()
        .map(|addr| addr.ip());
    collect_near_addrs(port, outward, endpoint.addr().ip_addrs().map(SocketAddr::ip))
}

pub(crate) fn is_local_ip(ip: IpAddr) -> bool {
    if on_tailnet(ip) {
        return false;
    }
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

pub(crate) fn classify_addr(addr: &TransportAddr) -> Transport {
    match addr {
        TransportAddr::Relay(_) => Transport::Relay,
        TransportAddr::Ip(socket) => {
            let ip = socket.ip();
            if on_tailnet(ip) {
                Transport::Tailscale
            } else if is_local_ip(ip) {
                Transport::Local
            } else {
                Transport::Direct
            }
        }
        _ => Transport::Direct,
    }
}

pub(crate) fn classify_connection(connection: &Connection) -> Option<Transport> {
    let paths = connection.paths();
    let path = paths.iter().find(|path| path.is_selected()).or_else(|| paths.iter().next())?;
    Some(classify_addr(path.remote_addr()))
}

/// Tells the transport of `connection`, now and each time it changes, until it closes.
pub(crate) async fn follow(connection: &Connection, mut tell: impl FnMut(Transport)) {
    let mut last = classify_connection(connection);
    if let Some(transport) = last {
        tell(transport);
    }
    let mut paths = connection.paths_stream();
    while let Some(path) =
        paths.wait_any(|path| path.is_selected() && Some(classify_addr(path.remote_addr())) != last).await
    {
        let next = classify_addr(path.remote_addr());
        last = Some(next);
        tell(next);
    }
}

pub(crate) fn tailnet(endpoint: &Endpoint) -> Vec<SocketAddr> {
    endpoint.addr().ip_addrs().copied().filter(|at| on_tailnet(at.ip())).collect()
}

fn build_reach(
    endpoint: &Endpoint,
    relays: &Relays,
    same_endpoint_relays: bool,
    extra_tailnet_ips: &[IpAddr],
    magic_dns: Option<&str>,
    tsnet_entries: &[String],
) -> Vec<String> {
    let mut reach = near(endpoint);
    if *relays == Relays::Tailscale {
        for entry in tsnet_entries {
            if tailscale::parse_tsnet_entry(entry).is_some() && !reach.contains(entry) {
                reach.push(entry.clone());
            }
        }
        for at in tailnet(endpoint).iter().map(ToString::to_string) {
            if !reach.contains(&at) {
                reach.push(at);
            }
        }
        for &ip in extra_tailnet_ips {
            let canonical = ip.to_canonical();
            if on_tailnet(canonical)
                && let Some(port) = port_for_ip(endpoint, canonical)
            {
                let at = SocketAddr::new(canonical, port).to_string();
                if !reach.contains(&at) {
                    reach.push(at);
                }
            }
        }
        if let (Some(port), Some(dns)) = (port_of(endpoint), magic_dns)
            && let Some(entry) = tailscale::magic_dns_entry(dns, port)
            && !reach.contains(&entry)
        {
            reach.push(entry);
        }
    }
    match relays {
        Relays::Public => {
            let mut added_relay = false;
            if same_endpoint_relays {
                for connected in connected_relay_urls(endpoint) {
                    if is_public_relay_url(&connected) {
                        let text = connected.to_string();
                        if !reach.contains(&text) {
                            reach.push(text);
                        }
                        added_relay = true;
                    }
                }
            }
            if !added_relay {
                reach.push(PUBLIC_RELAY_HINT.to_owned());
            }
        }
        Relays::Own(own) => {
            let configured = relay(own).map(|(url, _)| url);
            let mut added_relay = false;
            if same_endpoint_relays {
                for connected in connected_relay_urls(endpoint) {
                    let text = match &configured {
                        Some(url) if *url == connected => own.clone(),
                        _ => connected.to_string(),
                    };
                    if !reach.contains(&text) {
                        reach.push(text);
                    }
                    added_relay = true;
                }
            }
            if !added_relay && configured.is_some() && !reach.contains(own) {
                reach.push(own.clone());
            }
        }
        Relays::Tailscale | Relays::Off => {}
    }
    reach
}

pub(crate) fn reach_with_tailnet(
    endpoint: &Endpoint,
    relays: &Relays,
    extra_tailnet_ips: &[IpAddr],
    magic_dns: Option<&str>,
    tsnet_entries: &[String],
) -> Vec<String> {
    build_reach(endpoint, relays, true, extra_tailnet_ips, magic_dns, tsnet_entries)
}

/// Computes the reach list that a host will advertise immediately after switching from `endpoint`'s
/// current reachability mode to `next_relays` on the same bound port.
pub(crate) fn preview_reach(
    endpoint: &Endpoint,
    next_relays: &Relays,
    extra_tailnet_ips: &[IpAddr],
    magic_dns: Option<&str>,
    tsnet_entries: &[String],
) -> Vec<String> {
    build_reach(endpoint, next_relays, false, extra_tailnet_ips, magic_dns, tsnet_entries)
}

pub(crate) fn address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    let id = EndpointId::from_str(&host.0).ok().context("that is not a host's key")?;
    let relays = relays_of(reach);
    let has_non_loopback = reach.iter().any(|place| {
        place == PUBLIC_RELAY_HINT
            || relay(place).is_some()
            || tailscale::parse_magic_dns(place).is_some()
            || tailscale::parse_tsnet_entry(place).is_some()
            || place
                .parse::<SocketAddr>()
                .is_ok_and(|sock| !sock.ip().is_loopback() && allows_ip_for_relays(sock.ip(), &relays))
    });
    let mut address = EndpointAddr::new(id);
    for place in reach {
        if let Ok(place) = place.parse::<SocketAddr>() {
            if allows_ip_for_relays(place.ip(), &relays) && (!has_non_loopback || !place.ip().is_loopback()) {
                address = address.with_ip_addr(place);
            }
        } else if let Some((relay, _)) = relay(place) {
            address = address.with_relay_url(relay);
        }
    }
    Ok(address)
}

/// Builds an [`EndpointAddr`] from `reach`, also resolving any `ts:<magic-dns>:<port>` entries
/// within a brief timeout when `Relays::Tailscale` is in use.
pub(crate) async fn resolve_address(host: &HostId, reach: &[String]) -> Result<EndpointAddr> {
    Ok(with_names(address(host, reach)?, names(reach)).await)
}

/// The MagicDNS names in `reach`, each with its port, where `Relays::Tailscale` is in use.
fn names(reach: &[String]) -> Vec<(String, u16)> {
    if relays_of(reach) != Relays::Tailscale {
        return Vec::new();
    }
    let named = reach.iter().filter_map(|place| tailscale::parse_magic_dns(place));
    named.map(|(host, port)| (host.to_owned(), port)).collect()
}

/// `known`, and where `names` lead, as far as that is heard within a brief timeout.
async fn with_names(mut known: EndpointAddr, names: Vec<(String, u16)>) -> EndpointAddr {
    if names.is_empty() {
        return known;
    }
    let lookup = async {
        let mut addrs = Vec::new();
        for (name, port) in names {
            #[cfg(test)]
            if let Some(found) = tailscale::test_mock::look_up(&name, port).await {
                addrs.extend(found);
                continue;
            }
            if let Ok(found) = tokio::net::lookup_host((name.as_str(), port)).await {
                addrs.extend(found);
            }
        }
        addrs
    };
    if let Ok(addrs) = tokio::time::timeout(MAGIC_DNS_RESOLVE_WAIT, lookup).await {
        let has_direct_ipv6_tailnet =
            known.ip_addrs().any(|sock| sock.ip().to_canonical().is_ipv6() && on_tailnet(sock.ip()));
        for addr in addrs {
            let ip = addr.ip().to_canonical();
            if ip.is_ipv6() && has_direct_ipv6_tailnet {
                continue;
            }
            if allows_ip_for_relays(ip, &Relays::Tailscale) {
                known = known.with_ip_addr(SocketAddr::new(ip, addr.port()));
            }
        }
    }
    known
}

type Candidate = Pin<Box<dyn Future<Output = Result<EndpointAddr>> + Send>>;

/// What to dial at the same time to reach a host: what is `known` of it from `reach`, at once, and where
/// its names lead, once that is heard. A name takes its time where Tailscale is off, and a host on the
/// local network is not to wait for it. `tsnet` says that it is dialed another way besides, so that it
/// need not be known at all.
pub(crate) fn candidates(known: EndpointAddr, reach: &[String], tsnet: bool) -> Vec<Candidate> {
    let names = names(reach);
    let mut all: Vec<Candidate> = Vec::with_capacity(2);
    if !known.addrs.is_empty() || (names.is_empty() && !tsnet) {
        all.push(Box::pin(std::future::ready(Ok(known.clone()))));
    }
    if !names.is_empty() {
        all.push(Box::pin(async move {
            let named = with_names(known.clone(), names).await;
            anyhow::ensure!(named != known, "its names lead nowhere else");
            Ok(named)
        }));
    }
    all
}

/// Whether dialing a host with cached `relays` should fall back to n0 public relays + Pkarr/DNS
/// when direct/cached addresses do not answer (only when `Relays::Public` is configured, so
/// `Relays::Off`, `Relays::Tailscale`, and `Relays::Own` never contact public infrastructure).
pub(crate) fn allows_public_fallback(relays: &Relays) -> bool {
    matches!(relays, Relays::Public)
}

/// Alternate public relay URLs from `pool` that are not already present in `base`.
pub(crate) fn alternate_relay_urls(base: &EndpointAddr, pool: &[RelayUrl]) -> Vec<RelayUrl> {
    let already: Vec<RelayUrl> = base.relay_urls().cloned().collect();
    pool.iter().filter(|url| !already.iter().any(|existing| existing == *url)).cloned().collect()
}

/// Default n0 public relay URLs for fallback probing.
pub(crate) fn default_public_relay_urls() -> Vec<RelayUrl> {
    iroh::defaults::prod::default_relay_map().urls::<Vec<RelayUrl>>()
}

/// Public discovery and alternate default n0 relay addresses to try when cached addresses fail:
/// includes an empty-addrs [`EndpointAddr`] (so `iroh` awaits `PkarrResolver` + `DnsAddressLookup`
/// instead of short-circuiting on stale cached addresses) plus all other default n0 relays.
/// The two halves of a byte stream as the link hands them around: what a far side says, and where
/// to say things to it.
pub type Hears = Box<dyn tokio::io::AsyncRead + Unpin + Send>;
pub type Says = Box<dyn tokio::io::AsyncWrite + Unpin + Send>;

/// How this computer's local doors (the host's control door and its peer bridge) open: on a Unix
/// socket, or on loopback behind a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Local {
    #[cfg(unix)]
    Socket,
    Loopback,
}

impl Local {
    pub fn of_this_machine() -> Local {
        #[cfg(unix)]
        if std::env::var_os("ICEBOW_LOCAL").is_none_or(|asked| asked != "loopback") {
            return Local::Socket;
        }
        Local::Loopback
    }
}

/// How long a client waits for a local door on loopback to accept it.
pub(crate) const LOCAL_CONNECT_WAIT: Duration = Duration::from_millis(500);
/// How long either side of a loopback door waits for the other to say its part of the handshake.
pub(crate) const SAYS_SECRET: Duration = Duration::from_secs(5);

/// Where a loopback door listens and the secret that opens it: the host's control door and its
/// peer bridge each keep one in a private file beside the host.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Loopback {
    pub(crate) port: u16,
    pub(crate) secret: String,
}

/// Writes where a loopback door listens and its secret, privately and atomically, so a reader never
/// sees a partial file.
pub(crate) fn write_loopback(file: &Path, kept: &Loopback) -> Result<()> {
    write_private(file, &serde_json::to_vec(kept)?)
}

pub(crate) fn same(given: &[u8], kept: &[u8]) -> bool {
    crate::constant_time_eq(given, kept)
}

#[cfg(test)]
pub(crate) fn public_fallback_addrs(base: &EndpointAddr) -> Vec<EndpointAddr> {
    let mut addrs = vec![EndpointAddr::new(base.id)];
    addrs.extend(
        alternate_relay_urls(base, &default_public_relay_urls())
            .into_iter()
            .map(|url| EndpointAddr::new(base.id).with_relay_url(url)),
    );
    addrs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_known_address_is_dialed_without_waiting_for_a_name() {
        let host = HostId(SecretKey::generate().public().to_string());
        let slow = Duration::from_millis(200);
        let _named = tailscale::test_mock::name("slow.tide.ts.net", slow, "100.99.42.95".parse().unwrap());
        let reach = |places: &[&str]| places.iter().map(|&place| place.to_owned()).collect::<Vec<_>>();
        let dialed = |places: &[&str], tsnet| {
            let reach = reach(places);
            candidates(address(&host, &reach).unwrap(), &reach, tsnet)
        };
        let ips = |to: &EndpointAddr| to.ip_addrs().map(ToString::to_string).collect::<Vec<_>>();

        let began = Instant::now();
        let mut all = dialed(&["ts:slow.tide.ts.net:44330", "192.168.1.20:44330"], true).into_iter();
        assert_eq!(ips(&all.next().unwrap().await.unwrap()), ["192.168.1.20:44330"]);
        assert!(began.elapsed() < slow);
        assert_eq!(ips(&all.next().unwrap().await.unwrap()), ["100.99.42.95:44330", "192.168.1.20:44330"]);
        assert!(all.next().is_none());

        // What leads nowhere new is not dialed again.
        let known = dialed(&["ts:slow.tide.ts.net:44330", "100.99.42.95:44330"], false);
        assert_eq!(known.len(), 2);
        assert!(known.into_iter().next_back().unwrap().await.is_err());
        assert_eq!(dialed(&["tsnet:slow.tide.ts.net:44330"], true).len(), 0);
        assert_eq!(dialed(&["ts:slow.tide.ts.net:44330"], false).len(), 1);
        assert_eq!(dialed(&["192.168.1.20:44330"], false).len(), 1);
    }

    #[test]
    fn a_path_with_no_tunnel_comes_before_tailscales_and_both_before_a_relay() {
        let ip = |ip: &str| CandidatePathKind::Ip { remote: ip.parse().unwrap(), local: None, ipv6: false };
        let key = |kind, millis| path_sort_key(kind, Duration::from_millis(millis), true).unwrap();
        let (near, tailnet) = (key(ip("192.168.1.20"), 40), key(ip("100.99.42.90"), 2));
        assert!(near < tailnet && tailnet < key(CandidatePathKind::Relay, 1));
        assert!(should_switch_path(Some(tailnet), near));
    }

    #[test]
    fn a_tailnets_addresses_are_tailscales_two_ranges_and_no_others() {
        let on = |ip: &str| on_tailnet(ip.parse().unwrap());
        for tailnet in ["100.64.0.1", "100.77.132.90", "100.127.255.254", "fd7a:115c:a1e0::1", "::ffff:100.100.1.2"] {
            assert!(on(tailnet), "{tailnet} is on a tailnet");
        }
        for other in
            ["100.63.255.255", "100.128.0.1", "192.168.1.20", "10.0.0.1", "127.0.0.1", "fd7a:115c:a1e1::1", "::1"]
        {
            assert!(!on(other), "{other} is not on a tailnet");
        }
    }

    #[test]
    fn a_pairing_codes_places_are_addresses_and_a_relay() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let reach =
            ["10.0.0.5:4433".to_owned(), "192.168.1.20:4433".to_owned(), "https://relay.example.com/".to_owned()];
        let address = address(&host, &reach).unwrap();
        assert_eq!(address.ip_addrs().count(), 2);
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&reach), Relays::Own("https://relay.example.com/".into()));
        assert_eq!(relays_of(&reach[..2]), Relays::Off);
        assert!(super::address(&HostId("not a key".into()), &reach).is_err());
        let asking = ["https://s3cr3t@relay.example.com".to_owned()];
        let address = super::address(&host, &asking).unwrap();
        assert_eq!(address.relay_urls().map(ToString::to_string).collect::<Vec<_>>(), ["https://relay.example.com/"]);
        assert_eq!(relays_of(&asking), Relays::Own(asking[0].clone()));
    }

    #[test]
    fn public_n0_relays_and_tailscale_entries_classify_accurately() {
        let public = vec![
            "192.168.1.240:55399".to_owned(),
            "100.77.132.90:55399".to_owned(),
            "https://aps1-1.relay.n0.iroh.link./".to_owned(),
        ];
        assert_eq!(relays_of(&public), Relays::Public);
        assert_eq!(relays_of(&["192.168.1.240:55399".to_owned(), PUBLIC_RELAY_HINT.to_owned()]), Relays::Public);

        let ts_ip = vec!["192.168.1.240:55399".to_owned(), "100.77.132.90:55399".to_owned()];
        assert_eq!(relays_of(&ts_ip), Relays::Tailscale);

        let ts_dns = vec!["192.168.1.240:55399".to_owned(), "ts:rockypc.tail1234.ts.net:55399".to_owned()];
        assert_eq!(relays_of(&ts_dns), Relays::Tailscale);

        let host = HostId(name_of(SecretKey::generate().public()));
        let addr = address(&host, &public).unwrap();
        let fallbacks = public_fallback_addrs(&addr);
        assert_eq!(fallbacks.len(), 4, "should include an id-only lookup plus the other 3 default n0 relays");
        assert!(
            fallbacks.iter().any(|fb| fb.ip_addrs().next().is_none() && fb.relay_urls().next().is_none()),
            "must include an empty-addrs EndpointAddr so iroh awaits Pkarr/DNS lookup"
        );
        assert!(
            fallbacks
                .iter()
                .filter(|fb| fb.relay_urls().next().is_some())
                .all(|fb| fb.relay_urls().next().is_some_and(|u| !u.to_string().contains("aps1-1")))
        );
    }

    #[test]
    fn transport_classification_distinguishes_local_tailscale_direct_and_relay() {
        let relay: RelayUrl = "https://aps1-1.relay.n0.iroh.link./".parse().unwrap();
        assert_eq!(classify_addr(&TransportAddr::Relay(relay)), Transport::Relay);
        assert_eq!(classify_addr(&TransportAddr::Ip("100.77.132.90:55399".parse().unwrap())), Transport::Tailscale);
        assert_eq!(classify_addr(&TransportAddr::Ip("192.168.1.240:55399".parse().unwrap())), Transport::Local);
        assert_eq!(classify_addr(&TransportAddr::Ip("127.0.0.1:55399".parse().unwrap())), Transport::Local);
        assert_eq!(classify_addr(&TransportAddr::Ip("203.0.113.10:55399".parse().unwrap())), Transport::Direct);
    }

    #[test]
    fn lan_interface_discovery_keeps_outward_and_all_non_tailnet_ipv4s_without_duplicates() {
        let addrs = collect_near_addrs(
            55399,
            Some("172.24.0.1".parse().unwrap()),
            [
                "172.24.0.1".parse().unwrap(),
                "192.168.1.88".parse().unwrap(),
                "100.77.132.90".parse().unwrap(),
                "127.0.0.1".parse().unwrap(),
                "fe80::1".parse().unwrap(),
            ],
        );
        assert_eq!(addrs, vec!["172.24.0.1:55399", "192.168.1.88:55399", "127.0.0.1:55399"]);
        assert!(allows_public_fallback(&Relays::Public));
        assert!(!allows_public_fallback(&Relays::Tailscale));
        assert!(!allows_public_fallback(&Relays::Off));
        assert!(!allows_public_fallback(&Relays::Own("https://relay.example.com".into())));
    }

    #[test]
    fn remote_reach_strips_peer_loopback_while_preserving_pure_loopback_reach() {
        let host = HostId(name_of(SecretKey::generate().public()));
        let remote_reach = vec![
            "192.168.1.240:61880".to_owned(),
            "203.211.106.43:61880".to_owned(),
            "127.0.0.1:61880".to_owned(),
            "https://aps1-1.relay.n0.iroh.link./".to_owned(),
        ];
        let addr = address(&host, &remote_reach).unwrap();
        assert!(
            !addr.ip_addrs().any(|sock| sock.ip().is_loopback()),
            "remote reach with WAN/LAN/relay entries must strip peer 127.0.0.1 so dialer never probes its own loopback: {:?}",
            addr
        );

        let local_only = vec!["127.0.0.1:61880".to_owned()];
        let local_addr = address(&host, &local_only).unwrap();
        assert_eq!(local_addr.ip_addrs().map(ToString::to_string).collect::<Vec<_>>(), vec!["127.0.0.1:61880"]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_hardening_protects_dir_and_files_without_recursing_into_subtrees() {
        use std::{ffi::OsStr, os::windows::ffi::OsStrExt, ptr};
        use windows_sys::Win32::{
            Foundation::{ERROR_SUCCESS, LocalFree},
            Security::{
                Authorization::{
                    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
                },
                DACL_SECURITY_INFORMATION,
            },
        };

        fn dacl_sddl(path: &Path) -> String {
            let wide: Vec<u16> = OsStr::new(path.as_os_str()).encode_wide().chain(std::iter::once(0)).collect();
            let mut sd: *mut std::ffi::c_void = ptr::null_mut();
            let rc = unsafe {
                GetNamedSecurityInfoW(
                    wide.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut sd,
                )
            };
            assert_eq!(rc, ERROR_SUCCESS, "GetNamedSecurityInfoW failed on {}", path.display());
            let mut sddl_ptr: *mut u16 = ptr::null_mut();
            let ok = unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    1,
                    DACL_SECURITY_INFORMATION,
                    &mut sddl_ptr,
                    ptr::null_mut(),
                )
            };
            unsafe { LocalFree(sd) };
            assert_ne!(ok, 0);
            assert!(!sddl_ptr.is_null());
            let mut len = 0usize;
            while unsafe { *sddl_ptr.add(len) } != 0 {
                len += 1;
            }
            let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sddl_ptr, len) });
            unsafe { LocalFree(sddl_ptr.cast()) };
            sddl
        }

        let dir = std::env::temp_dir().join(format!("icebow-link-acl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nested = dir.join("worktrees").join("repo");
        std::fs::create_dir_all(&nested).unwrap();
        let existing_child = nested.join("existing.txt");
        std::fs::write(&existing_child, b"keep").unwrap();
        let before_child_sddl = dacl_sddl(&existing_child);

        let key_path = dir.join("host.key");
        let _ = identity(&key_path).unwrap();
        let _ = id_of(&key_path).unwrap();
        let data_path = dir.join("host.json");
        write_private(&data_path, b"{}").unwrap();

        let dir_sddl = dacl_sddl(&dir);
        let key_sddl = dacl_sddl(&key_path);
        let data_sddl = dacl_sddl(&data_path);
        assert!(dir_sddl.starts_with("D:P("), "dir DACL should be protected: {dir_sddl}");
        assert!(key_sddl.starts_with("D:P("), "key DACL should be protected: {key_sddl}");
        assert!(data_sddl.starts_with("D:P("), "private file DACL should be protected: {data_sddl}");
        assert_eq!(
            dacl_sddl(&existing_child),
            before_child_sddl,
            "hardening the parent folder must not recursively rewrite pre-existing subtree ACLs"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
