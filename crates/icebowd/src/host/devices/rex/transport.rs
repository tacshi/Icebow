//! Multi-transport endpoint parsing and dialing for Rex servers:
//! - Tailscale MagicDNS (`tsnet` + TLS)
//! - Remote SSH tunnels (`ssh://[user@]host[:port][/remote_socket]` -> local Unix socket forward)
//! - Local Unix domain sockets (`unix:///path/to/server.sock` or `/path/to/server.sock`)
//! - Direct HTTPS (`https://host[:port]`) and direct HTTP/TCP (`http://host[:port]`, `ip:port`)

use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_link::TsnetSupervisor;
use icebow_proto::DEFAULT_REX_PORT;
use tokio::net::TcpStream;

use super::{
    client::{
        BlockEventCallback, HostsChangedCallback, ListChangedCallback, PerformHandler, RexClient, SessionCountCallback,
    },
    config::resolve_rex_host,
    stream::{self, BoxedRexStream, RexTerminalStream},
};

const DEFAULT_REX_HTTP_PORT: u16 = 7297;
#[cfg(unix)]
const SSH_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(unix)]
const SSH_TUNNEL_READY_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(unix)]
const SSH_TUNNEL_POLL_INTERVAL: Duration = Duration::from_millis(50);
#[cfg(unix)]
static SSH_SOCK_SEQ: AtomicU64 = AtomicU64::new(1);

/// Parsed Rex server endpoint from `<ICEBOW_HOME>/rex.json` or Rex's `hosts.list` RPC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RexEndpoint {
    /// Tailscale MagicDNS hostname (or short node name on this tailnet) dialed via built-in `tsnet` + TLS.
    Tailscale { host: String, port: u16 },
    /// Remote Rex server reached via an OpenSSH `-L <local.sock>:<remote.sock>` Unix socket tunnel.
    Ssh {
        /// Normalized OpenSSH destination (`ssh://[user@]host[:port]`) with any remote socket path stripped.
        target: String,
        /// Human-readable host portion for default labels/display.
        display_host: String,
        /// Explicit remote Unix socket path if supplied in the URL path component.
        remote_socket: Option<String>,
    },
    /// Local Unix domain socket (`unix:///path` or `/path`).
    Unix { path: PathBuf },
    /// Direct public/LAN HTTPS Rex server dialed over TCP + TLS.
    Https { host: String, port: u16 },
    /// Direct LAN/loopback HTTP Rex server dialed over plain TCP.
    Http { host: String, port: u16 },
}

impl RexEndpoint {
    pub(super) fn requires_tailscale(&self) -> bool {
        matches!(self, Self::Tailscale { .. })
    }

    pub(super) fn tsnet_allowlist_target(&self, magic_dns_suffix: Option<&str>) -> Option<String> {
        match self {
            Self::Tailscale { host, port } => {
                resolve_rex_host(host, magic_dns_suffix).ok().map(|resolved| format!("{resolved}:{port}"))
            }
            _ => None,
        }
    }

    /// True when this endpoint points to a Rex server running on the local machine (`unix://` or
    /// loopback HTTP/HTTPS), meaning `unix://` and loopback endpoints in its `hosts.list` also
    /// refer to this machine.
    pub(super) fn is_local_machine_endpoint(&self) -> bool {
        match self {
            Self::Unix { .. } => true,
            Self::Http { host, .. } | Self::Https { host, .. } => is_loopback_host(host),
            Self::Tailscale { .. } | Self::Ssh { .. } => false,
        }
    }

    /// Rejects Unix socket paths that live inside `<ICEBOW_HOME>` (e.g. `icebowd.sock`, `tsnet.sock`)
    /// so Rex endpoints can never loop back into Icebow's own control sockets.
    pub(super) fn points_into_icebow_home(&self, icebow_home: &Path) -> bool {
        let Self::Unix { path } = self else {
            return false;
        };
        let canon_home = std::fs::canonicalize(icebow_home).unwrap_or_else(|_| icebow_home.to_path_buf());
        let canon_sock = std::fs::canonicalize(path).or_else(|_| {
            path.parent()
                .and_then(|p| std::fs::canonicalize(p).ok().map(|cp| cp.join(path.file_name().unwrap_or_default())))
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no parent"))
        });
        let candidate = canon_sock.as_deref().unwrap_or(path);
        candidate.starts_with(&canon_home) || path.starts_with(icebow_home)
    }

    /// Filters endpoints advertised by a parent Rex server's `hosts.list` RPC:
    /// - Never allows sockets inside `<ICEBOW_HOME>`.
    /// - Remote parent servers cannot advertise local `unix://` paths or loopback/link-local/unspecified
    ///   HTTP/HTTPS targets on the Icebow host machine.
    pub(super) fn is_allowed_for_discovered_child(&self, parent_is_local: bool, icebow_home: &Path) -> bool {
        if self.points_into_icebow_home(icebow_home) {
            return false;
        }
        match self {
            Self::Unix { .. } => parent_is_local,
            Self::Http { host, .. } => {
                if is_link_local_or_unspecified_host(host) {
                    return false;
                }
                if is_loopback_host(host) || is_private_lan_host(host) {
                    return parent_is_local;
                }
                true
            }
            Self::Https { host, .. } => {
                if is_link_local_or_unspecified_host(host) {
                    return false;
                }
                if is_loopback_host(host) {
                    return parent_is_local;
                }
                true
            }
            Self::Tailscale { .. } | Self::Ssh { .. } => true,
        }
    }
}

/// Active transport target used to open or resume `/api/data` terminal streams for a connected host.
#[derive(Clone)]
pub(crate) enum RexDataTarget {
    Tailscale {
        dial_host: String,
        port: u16,
    },
    Https {
        host: String,
        port: u16,
    },
    Http {
        host: String,
        port: u16,
    },
    #[cfg(unix)]
    Unix {
        path: PathBuf,
        _tunnel: Option<Arc<SshTunnelGuard>>,
    },
}

/// Owns a background OpenSSH `-L <local_sock>:<remote_sock>` tunnel subprocess and cleans up both
/// the child process and the local socket file when dropped.
#[cfg(unix)]
pub(crate) struct SshTunnelGuard {
    local_socket: PathBuf,
    child: Mutex<Option<tokio::process::Child>>,
}

#[cfg(unix)]
impl SshTunnelGuard {
    pub(crate) fn local_socket(&self) -> &Path {
        &self.local_socket
    }

    async fn open(target: &str, explicit_remote_socket: Option<&str>) -> Result<Arc<Self>> {
        let remote_socket = match explicit_remote_socket {
            Some(path) if !path.is_empty() => path.to_owned(),
            _ => discover_remote_rex_socket(target).await?,
        };
        if !remote_socket.starts_with('/') || remote_socket.contains(':') || remote_socket.chars().any(char::is_control)
        {
            bail!("Invalid remote Rex socket path `{remote_socket}`");
        }

        let local_socket = make_short_tunnel_socket_path()?;
        match std::fs::remove_file(&local_socket) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => bail!("remove stale SSH tunnel socket {}: {err}", local_socket.display()),
        }
        let forward_spec = format!("{}:{remote_socket}", local_socket.display());

        let mut cmd = tokio::process::Command::new("ssh");
        cmd.args([
            "-N",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ProxyCommand=none",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "PermitLocalCommand=no",
            "-o",
            "GatewayPorts=no",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "StreamLocalBindUnlink=yes",
            "-o",
            "StreamLocalBindMask=0177",
            "-o",
            "ServerAliveInterval=15",
            "-o",
            "ServerAliveCountMax=20",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "ConnectTimeout=10",
            "-L",
            &forward_spec,
            "--",
            target,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

        let mut child = cmd.spawn().with_context(|| format!("spawn ssh tunnel to {target}"))?;
        let mut stderr_pipe = child.stderr.take();

        let deadline = tokio::time::Instant::now() + SSH_TUNNEL_READY_TIMEOUT;
        loop {
            if let Some(status) = child.try_wait().context("poll ssh tunnel process")? {
                let err_msg = read_stderr_snippet(stderr_pipe.take()).await;
                let _ = std::fs::remove_file(&local_socket);
                if err_msg.is_empty() {
                    bail!("SSH tunnel to {target} exited ({status})");
                }
                bail!("SSH tunnel to {target} failed: {err_msg}");
            }
            if std::fs::symlink_metadata(&local_socket)
                .is_ok_and(|m| std::os::unix::fs::FileTypeExt::is_socket(&m.file_type()))
            {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.start_kill();
                let err_msg = read_stderr_snippet(stderr_pipe.take()).await;
                let _ = std::fs::remove_file(&local_socket);
                if err_msg.is_empty() {
                    bail!("Timed out waiting for SSH tunnel to {target}");
                }
                bail!("Timed out waiting for SSH tunnel to {target}: {err_msg}");
            }
            tokio::time::sleep(SSH_TUNNEL_POLL_INTERVAL).await;
        }

        // Drain stderr in the background so a verbose SSH process never blocks on a full pipe.
        if let Some(mut pipe) = stderr_pipe {
            tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let mut sink = [0u8; 512];
                while let Ok(n) = pipe.read(&mut sink).await {
                    if n == 0 {
                        break;
                    }
                }
            });
        }

        Ok(Arc::new(Self { local_socket, child: Mutex::new(Some(child)) }))
    }
}

#[cfg(unix)]
impl Drop for SshTunnelGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = child.start_kill();
        }
        let _ = std::fs::remove_file(&self.local_socket);
    }
}

#[cfg(unix)]
async fn connect_unix_with_retry(path: &Path) -> std::io::Result<tokio::net::UnixStream> {
    let mut last_err = None;
    for _ in 0..10 {
        match tokio::net::UnixStream::connect(path).await {
            Ok(stream) => return Ok(stream),
            Err(err) => {
                last_err = Some(err);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "socket not ready")))
}

#[cfg(unix)]
fn make_short_tunnel_socket_path() -> Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let seq = SSH_SOCK_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let name = format!("p{pid}-{seq}.sock");
    let base = if Path::new("/tmp").is_dir() { PathBuf::from("/tmp") } else { std::env::temp_dir() };
    let uid = unsafe { libc::geteuid() };
    let dir = base.join(format!("icebow-rex-{uid}"));
    match std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err).with_context(|| format!("create SSH tunnel socket dir {}", dir.display())),
    }
    let meta =
        std::fs::symlink_metadata(&dir).with_context(|| format!("inspect SSH tunnel socket dir {}", dir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        bail!("SSH tunnel socket path {} is not a real directory", dir.display());
    }
    if meta.uid() != uid {
        bail!("SSH tunnel socket directory {} is not owned by current user (uid {uid})", dir.display());
    }
    if meta.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", dir.display()))?;
    }
    Ok(dir.join(name))
}

/// Summarizes SSH stderr output while preserving multi-line login/auth messages that contain an
/// `https://` or `http://` URL (e.g. Tailscale SSH check / SSO verification prompts) so the UI can
/// show tappable links and an `Open` button.
#[cfg(any(unix, test))]
pub(super) fn summarize_ssh_stderr(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let has_url = trimmed.to_ascii_lowercase().contains("https://") || trimmed.to_ascii_lowercase().contains("http://");
    if !has_url {
        return trimmed.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_owned();
    }
    let mut kept = Vec::new();
    let mut total_chars = 0_usize;
    for line in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if kept.len() >= 6 || total_chars + line.len() > 600 {
            if line.to_ascii_lowercase().contains("https://") && !kept.iter().any(|k: &&str| k.contains("https://")) {
                kept.push(line);
            }
            continue;
        }
        total_chars += line.len() + 1;
        kept.push(line);
    }
    kept.join("\n")
}

#[cfg(unix)]
async fn read_stderr_snippet(pipe: Option<tokio::process::ChildStderr>) -> String {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else { return String::new() };
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(250), pipe.read_to_end(&mut buf)).await;
    summarize_ssh_stderr(&String::from_utf8_lossy(&buf))
}

/// Discovers the remote Rex server Unix socket over SSH (and starts the personal Rex server if
/// installed and not disabled by `REX_AUTOSTART=0`), matching Rex CLI's `ssh://` behavior.
#[cfg(unix)]
async fn discover_remote_rex_socket(target: &str) -> Result<String> {
    const PROBE_CMD: &str = r#"sh -c 'uid=$(id -u); find_sock() { for s in "${XDG_RUNTIME_DIR:+$XDG_RUNTIME_DIR/rex/server.sock}" "/run/user/$uid/rex/server.sock" "$HOME/Library/Application Support/rex/server.sock" "$HOME/.local/state/rex/run/server.sock" "/run/rex/server.sock"; do [ -n "$s" ] && [ -S "$s" ] && printf "%s\n" "$s" && return 0; done; return 1; }; find_sock && exit 0; PATH="$HOME/.local/bin:/usr/local/bin:/opt/homebrew/bin:$PATH"; if [ "${REX_AUTOSTART:-1}" != "0" ] && command -v rex >/dev/null 2>&1; then rex server start >/dev/null 2>&1 || true; find_sock && exit 0; fi; exit 1'"#;

    let mut cmd = tokio::process::Command::new("ssh");
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ProxyCommand=none",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ConnectTimeout=10",
        "--",
        target,
        PROBE_CMD,
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);

    let mut child = cmd.spawn().with_context(|| format!("run ssh probe against {target}"))?;
    let mut stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut out) = stdout_pipe {
            let _ = tokio::io::AsyncReadExt::read_to_end(out, &mut buf).await;
        }
        buf
    });
    let stderr_buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let stderr_shared = stderr_buf.clone();
    let stderr_task = tokio::spawn(async move {
        if let Some(mut err) = stderr_pipe {
            let mut chunk = [0u8; 1024];
            loop {
                match tokio::io::AsyncReadExt::read(&mut err, &mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut guard = stderr_shared.lock().unwrap_or_else(|e| e.into_inner());
                        let rem = 16 * 1024 - guard.len();
                        if rem > 0 {
                            guard.extend_from_slice(&chunk[..n.min(rem)]);
                        }
                    }
                }
            }
        }
    });

    let status = match tokio::time::timeout(SSH_PROBE_TIMEOUT, child.wait()).await {
        Ok(res) => res.with_context(|| format!("wait for ssh probe against {target}"))?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(200), stderr_task).await;
            stdout_task.abort();
            let raw_stderr = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let snippet = summarize_ssh_stderr(&String::from_utf8_lossy(&raw_stderr));
            if !snippet.is_empty() {
                bail!("Timed out probing remote Rex server over SSH ({target}): {snippet}");
            }
            bail!("Timed out probing remote Rex server over SSH ({target})");
        }
    };
    let stdout = stdout_task.await.unwrap_or_default();
    let _ = stderr_task.await;
    let raw_stderr = stderr_buf.lock().unwrap_or_else(|e| e.into_inner()).clone();

    if !status.success() {
        let stderr = summarize_ssh_stderr(&String::from_utf8_lossy(&raw_stderr));
        if !stderr.is_empty() {
            bail!("SSH probe to {target} failed: {stderr}");
        }
        bail!("No running Rex server socket found on {target}");
    }

    let sock = String::from_utf8_lossy(&stdout).lines().next().unwrap_or("").trim().to_owned();
    if sock.is_empty() || !sock.starts_with('/') {
        bail!("Remote Rex socket probe on {target} returned invalid path `{sock}`");
    }
    Ok(sock)
}

/// Parses a Rex endpoint string (from `rex.json`, UI input, or Rex `hosts.list`) into a typed
/// transport target.
pub(super) fn parse_rex_endpoint(raw: &str, default_port: u16, magic_dns_suffix: Option<&str>) -> Result<RexEndpoint> {
    let s = raw.trim();
    if s.is_empty() {
        bail!("Enter a Rex Tailscale hostname or endpoint (e.g. rex.your-tailnet.ts.net or ssh://user@host).");
    }
    if s.chars().any(char::is_control) {
        bail!("Rex endpoint must not contain control characters.");
    }

    // 1. Local Unix socket (`unix:///path` or `/path`).
    if let Some(rest) = strip_scheme_ci(s, "unix://") {
        let decoded = percent_decode(rest);
        if decoded.is_empty() {
            bail!("Unix Rex endpoint must include a socket path.");
        }
        return Ok(RexEndpoint::Unix { path: PathBuf::from(decoded) });
    }
    if s.starts_with('/') {
        return Ok(RexEndpoint::Unix { path: PathBuf::from(s) });
    }

    // 2. SSH tunnel (`ssh://[user@]host[:port][/remote_socket]`).
    if let Some(rest) = strip_scheme_ci(s, "ssh://") {
        if rest.chars().any(char::is_whitespace) {
            bail!("SSH Rex endpoint must not contain spaces.");
        }
        let (authority, remote_socket) = match rest.find('/') {
            Some(idx) => {
                let path = percent_decode(&rest[idx..]);
                let sock = (!path.is_empty() && path != "/").then_some(path);
                (&rest[..idx], sock)
            }
            None => (rest, None),
        };
        if authority.is_empty() {
            bail!("SSH Rex endpoint must include a hostname.");
        }
        if authority.starts_with('-') {
            bail!("SSH Rex endpoint authority must not start with `-`.");
        }
        let (user_opt, host_port) = match authority.split_once('@') {
            Some((user, hp)) => {
                if hp.contains('@') {
                    bail!("SSH Rex endpoint authority must contain at most one `@`.");
                }
                validate_ssh_user(user)?;
                (Some(user), hp)
            }
            None => (None, authority),
        };
        validate_ssh_host_port(host_port)?;
        if let Some(ref sock) = remote_socket
            && (!sock.starts_with('/') || sock.contains(':') || sock.chars().any(char::is_control))
        {
            bail!("SSH Rex remote socket path `{sock}` is invalid.");
        }
        let normalized_authority = match user_opt {
            Some(user) => format!("{user}@{host_port}"),
            None => host_port.to_owned(),
        };
        return Ok(RexEndpoint::Ssh {
            target: format!("ssh://{normalized_authority}"),
            display_host: normalized_authority,
            remote_socket,
        });
    }

    if s.chars().any(char::is_whitespace) {
        bail!("Rex hostname must not contain spaces.");
    }

    // 3. Explicit HTTP / WS (plain TCP).
    if let Some(rest) = strip_scheme_ci(s, "http://").or_else(|| strip_scheme_ci(s, "ws://")) {
        let (host, port) = split_host_port(rest, DEFAULT_REX_HTTP_PORT)?;
        return Ok(RexEndpoint::Http { host, port });
    }

    // 4. Explicit HTTPS / WSS.
    if let Some(rest) = strip_scheme_ci(s, "https://").or_else(|| strip_scheme_ci(s, "wss://")) {
        let (host, port) = split_host_port(rest, default_port)?;
        if is_tailscale_host(&host, magic_dns_suffix) {
            return Ok(RexEndpoint::Tailscale { host, port });
        }
        return Ok(RexEndpoint::Https { host, port });
    }

    // 5. Bare host[:port] (could be Tailscale MagicDNS, short tailnet name, or raw ip:port).
    if s.contains('@') {
        bail!("Include the `ssh://` scheme for SSH Rex endpoints (e.g. ssh://{s}).");
    }
    let authority = s.split(['/', '?', '#']).next().unwrap_or("");
    let (host, explicit_port) = split_host_port_opt(authority)?;
    if host.parse::<std::net::IpAddr>().is_ok() || is_non_tailscale_local_domain(&host) {
        let port = explicit_port.unwrap_or(DEFAULT_REX_HTTP_PORT);
        return Ok(RexEndpoint::Http { host, port });
    }
    let port = explicit_port.unwrap_or(default_port);
    Ok(RexEndpoint::Tailscale { host, port })
}

/// Validates and normalizes user-supplied host/endpoint input for `add_host`.
pub(in crate::host::devices) fn normalize_rex_endpoint_input(raw: &str) -> Result<(String, Option<u16>)> {
    let s = raw.trim();
    match parse_rex_endpoint(s, DEFAULT_REX_PORT, None)? {
        RexEndpoint::Tailscale { host, port } => {
            validate_dns_name(&host)?;
            let explicit_port = has_explicit_port(s).then_some(port);
            Ok((host, explicit_port))
        }
        RexEndpoint::Ssh { target, remote_socket, .. } => {
            let full = match remote_socket {
                Some(sock) => format!("{target}{sock}"),
                None => target,
            };
            Ok((full, None))
        }
        RexEndpoint::Unix { path } => Ok((format!("unix://{}", path.display()), None)),
        RexEndpoint::Https { host, port } => {
            if port == DEFAULT_REX_PORT {
                Ok((format!("https://{host}"), Some(port)))
            } else {
                Ok((format!("https://{host}:{port}"), Some(port)))
            }
        }
        RexEndpoint::Http { host, port } => Ok((format!("http://{host}:{port}"), Some(port))),
    }
}

/// Derives a clean default display label from a Rex host or endpoint string.
pub(super) fn default_label_for_endpoint(raw: &str) -> String {
    match parse_rex_endpoint(raw, DEFAULT_REX_PORT, None) {
        Ok(RexEndpoint::Ssh { display_host, .. }) => {
            let host_port = display_host.rsplit_once('@').map_or(display_host.as_str(), |(_, h)| h);
            let host = host_port.rsplit_once(':').map_or(host_port, |(h, _)| h);
            if host.parse::<std::net::IpAddr>().is_ok() {
                host.to_owned()
            } else {
                host.split('.').next().unwrap_or(host).to_owned()
            }
        }
        Ok(RexEndpoint::Unix { path }) => {
            path.file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("rex").to_owned()
        }
        Ok(RexEndpoint::Tailscale { host, .. } | RexEndpoint::Https { host, .. } | RexEndpoint::Http { host, .. }) => {
            if host.parse::<std::net::IpAddr>().is_ok() {
                host
            } else {
                host.split('.').next().unwrap_or(&host).to_owned()
            }
        }
        Err(_) => raw.split('.').next().unwrap_or(raw).to_owned(),
    }
}

/// Connects a `rex.control.v1` client over the parsed endpoint, returning the live client, its
/// background I/O task, and the reusable `RexDataTarget` for `/api/data` terminal streams.
#[allow(clippy::too_many_arguments)]
pub(super) async fn dial_control(
    tsnet: &TsnetSupervisor,
    endpoint: &RexEndpoint,
    magic_dns_suffix: Option<&str>,
    preferred_label: &str,
    fallback_label: &str,
    reconnect_token: Option<&str>,
    register_actions: bool,
    on_perform: PerformHandler,
    on_sessions: Option<SessionCountCallback>,
    on_block_event: Option<BlockEventCallback>,
    on_list_changed: Option<ListChangedCallback>,
    on_hosts_changed: Option<HostsChangedCallback>,
) -> Result<(RexClient, tokio::task::JoinHandle<()>, RexDataTarget)> {
    match endpoint {
        RexEndpoint::Tailscale { host, port } => {
            let dial_host = resolve_rex_host(host, magic_dns_suffix)?;
            let stream = tsnet
                .dial_raw(&dial_host, *port)
                .await
                .with_context(|| format!("dial {dial_host}:{port} over built-in Tailscale"))?;
            let (client, task) = RexClient::connect_tls_with_options(
                stream,
                &dial_host,
                *port,
                preferred_label,
                fallback_label,
                reconnect_token,
                register_actions,
                on_perform,
                on_sessions,
                on_block_event,
                on_list_changed,
                on_hosts_changed,
            )
            .await?;
            Ok((client, task, RexDataTarget::Tailscale { dial_host, port: *port }))
        }
        RexEndpoint::Https { host, port } => {
            let stream = TcpStream::connect((host.as_str(), *port))
                .await
                .with_context(|| format!("dial {host}:{port} over TCP"))?;
            let (client, task) = RexClient::connect_tls_with_options(
                stream,
                host,
                *port,
                preferred_label,
                fallback_label,
                reconnect_token,
                register_actions,
                on_perform,
                on_sessions,
                on_block_event,
                on_list_changed,
                on_hosts_changed,
            )
            .await?;
            Ok((client, task, RexDataTarget::Https { host: host.clone(), port: *port }))
        }
        RexEndpoint::Http { host, port } => {
            let stream = TcpStream::connect((host.as_str(), *port))
                .await
                .with_context(|| format!("dial {host}:{port} over TCP"))?;
            let (client, task) = RexClient::connect_plain_with_options(
                stream,
                host,
                *port,
                preferred_label,
                fallback_label,
                reconnect_token,
                register_actions,
                on_perform,
                on_sessions,
                on_block_event,
                on_list_changed,
                on_hosts_changed,
            )
            .await?;
            Ok((client, task, RexDataTarget::Http { host: host.clone(), port: *port }))
        }
        RexEndpoint::Unix { path } => {
            #[cfg(unix)]
            {
                let stream = tokio::net::UnixStream::connect(path)
                    .await
                    .with_context(|| format!("connect Rex unix socket {}", path.display()))?;
                let (client, task) = RexClient::connect_plain_with_options(
                    stream,
                    "rex",
                    80,
                    preferred_label,
                    fallback_label,
                    reconnect_token,
                    register_actions,
                    on_perform,
                    on_sessions,
                    on_block_event,
                    on_list_changed,
                    on_hosts_changed,
                )
                .await?;
                Ok((client, task, RexDataTarget::Unix { path: path.clone(), _tunnel: None }))
            }
            #[cfg(not(unix))]
            {
                let _ = (path, register_actions);
                bail!("Unix socket Rex endpoints are not supported on this platform.");
            }
        }
        RexEndpoint::Ssh { target, remote_socket, .. } => {
            #[cfg(unix)]
            {
                let tunnel = SshTunnelGuard::open(target, remote_socket.as_deref()).await?;
                let sock_path = tunnel.local_socket().to_path_buf();
                let stream = connect_unix_with_retry(&sock_path)
                    .await
                    .with_context(|| format!("connect forwarded Rex SSH socket for {target}"))?;
                let (client, task) = RexClient::connect_plain_with_options(
                    stream,
                    "rex",
                    80,
                    preferred_label,
                    fallback_label,
                    reconnect_token,
                    register_actions,
                    on_perform,
                    on_sessions,
                    on_block_event,
                    on_list_changed,
                    on_hosts_changed,
                )
                .await?;
                Ok((client, task, RexDataTarget::Unix { path: sock_path, _tunnel: Some(tunnel) }))
            }
            #[cfg(not(unix))]
            {
                let _ = (target, remote_socket, register_actions);
                bail!("SSH Rex tunnels are only supported on macOS and Linux.");
            }
        }
    }
}

/// Opens a fresh `rex.data.terminal.v1` stream to `/api/data` using the host's active transport.
pub(super) async fn dial_data_hello(
    tsnet: &TsnetSupervisor,
    target: &RexDataTarget,
    ticket: [u8; 16],
) -> Result<RexTerminalStream<BoxedRexStream>> {
    match target {
        RexDataTarget::Tailscale { dial_host, port } => {
            let raw = tsnet.dial_raw(dial_host, *port).await.context("dial Rex data endpoint")?;
            stream::connect_tls_boxed(raw, dial_host, *port, ticket).await
        }
        RexDataTarget::Https { host, port } => {
            let raw = TcpStream::connect((host.as_str(), *port)).await.context("dial Rex HTTPS data endpoint")?;
            stream::connect_tls_boxed(raw, host, *port, ticket).await
        }
        RexDataTarget::Http { host, port } => {
            let raw = TcpStream::connect((host.as_str(), *port)).await.context("dial Rex HTTP data endpoint")?;
            stream::connect_plain_boxed(raw, host, *port, ticket).await
        }
        #[cfg(unix)]
        RexDataTarget::Unix { path, .. } => {
            let raw = tokio::net::UnixStream::connect(path)
                .await
                .with_context(|| format!("dial Rex Unix data endpoint {}", path.display()))?;
            stream::connect_plain_boxed(raw, "rex", 80, ticket).await
        }
    }
}

/// Resumes a previously dropped `rex.data.terminal.v1` stream using the host's active transport.
pub(super) async fn dial_data_resume(
    tsnet: &TsnetSupervisor,
    target: &RexDataTarget,
    reconnect_token: [u8; 16],
    bytes_received: u64,
) -> Result<RexTerminalStream<BoxedRexStream>> {
    match target {
        RexDataTarget::Tailscale { dial_host, port } => {
            let raw = tsnet.dial_raw(dial_host, *port).await.context("dial Rex data endpoint for resume")?;
            stream::resume_tls_boxed(raw, dial_host, *port, reconnect_token, bytes_received).await
        }
        RexDataTarget::Https { host, port } => {
            let raw =
                TcpStream::connect((host.as_str(), *port)).await.context("dial Rex HTTPS data endpoint for resume")?;
            stream::resume_tls_boxed(raw, host, *port, reconnect_token, bytes_received).await
        }
        RexDataTarget::Http { host, port } => {
            let raw =
                TcpStream::connect((host.as_str(), *port)).await.context("dial Rex HTTP data endpoint for resume")?;
            stream::resume_plain_boxed(raw, host, *port, reconnect_token, bytes_received).await
        }
        #[cfg(unix)]
        RexDataTarget::Unix { path, .. } => {
            let raw = tokio::net::UnixStream::connect(path)
                .await
                .with_context(|| format!("dial Rex Unix data endpoint for resume {}", path.display()))?;
            stream::resume_plain_boxed(raw, "rex", 80, reconnect_token, bytes_received).await
        }
    }
}

fn strip_scheme_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &input[prefix.len()..])
}

fn is_tailscale_host(host: &str, magic_dns_suffix: Option<&str>) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if is_non_tailscale_local_domain(&lower) {
        return false;
    }
    if lower.ends_with(".ts.net") || !lower.contains('.') {
        return true;
    }
    if let Some(suffix) = magic_dns_suffix.map(|s| s.trim_matches('.').to_ascii_lowercase()).filter(|s| !s.is_empty())
        && (lower == suffix || lower.ends_with(&format!(".{suffix}")))
    {
        return true;
    }
    false
}

fn is_non_tailscale_local_domain(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
}

fn is_loopback_host(host: &str) -> bool {
    icebow_proto::is_rex_loopback_host(host)
}

fn is_link_local_or_unspecified_host(host: &str) -> bool {
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast(),
        Ok(std::net::IpAddr::V6(v6)) => v6.is_unspecified() || v6.is_unicast_link_local(),
        Err(_) => false,
    }
}

fn is_private_lan_host(host: &str) -> bool {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.ends_with(".local") || lower.ends_with(".lan") || lower.ends_with(".home.arpa") {
        return true;
    }
    match lower.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => v4.is_private(),
        Ok(std::net::IpAddr::V6(v6)) => (v6.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => false,
    }
}

fn validate_ssh_user(user: &str) -> Result<()> {
    if user.is_empty() || user.len() > 64 || user.starts_with('-') {
        bail!("Invalid SSH username `{user}`.");
    }
    if !user.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
        bail!("SSH username `{user}` contains invalid characters.");
    }
    Ok(())
}

fn validate_ssh_host_port(authority: &str) -> Result<()> {
    if authority.is_empty() || authority.starts_with('-') {
        bail!("SSH Rex endpoint must include a valid hostname.");
    }
    let raw_host = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((h, rest)) = bracketed.split_once(']') else {
            bail!("Invalid IPv6 SSH host `{authority}`.");
        };
        if let Some(port_str) = rest.strip_prefix(':') {
            let p: u16 = port_str.parse().map_err(|_| anyhow!("Invalid SSH port `{port_str}`."))?;
            if p == 0 {
                bail!("SSH port must be between 1 and 65535.");
            }
        } else if !rest.is_empty() {
            bail!("Invalid IPv6 SSH host `{authority}`.");
        }
        h
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let p: u16 = port_str.parse().map_err(|_| anyhow!("Invalid SSH port `{port_str}`."))?;
        if p == 0 {
            bail!("SSH port must be between 1 and 65535.");
        }
        h
    } else {
        authority
    };

    if raw_host.is_empty()
        || raw_host.len() > 253
        || raw_host.starts_with('-')
        || raw_host.starts_with('.')
        || raw_host.ends_with('-')
        || raw_host.contains("..")
    {
        bail!("SSH hostname `{raw_host}` is invalid.");
    }
    if raw_host.parse::<std::net::IpAddr>().is_err()
        && !raw_host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        bail!("SSH hostname `{raw_host}` contains invalid characters.");
    }
    Ok(())
}

fn has_explicit_port(raw: &str) -> bool {
    let without_scheme =
        ["https://", "http://", "wss://", "ws://"].into_iter().find_map(|p| strip_scheme_ci(raw, p)).unwrap_or(raw);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.starts_with('[') { authority.contains("]:") } else { authority.contains(':') }
}

fn split_host_port(rest: &str, default_port: u16) -> Result<(String, u16)> {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        bail!("HTTP/HTTPS Rex endpoint must not include credentials.");
    }
    let (host, port) = split_host_port_opt(authority)?;
    Ok((host, port.unwrap_or(default_port)))
}

fn split_host_port_opt(authority: &str) -> Result<(String, Option<u16>)> {
    if authority.is_empty() {
        bail!("Rex endpoint must include a hostname.");
    }
    let (raw_host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((h, rest)) = bracketed.split_once(']') else {
            bail!("Invalid IPv6 Rex host `{authority}`.");
        };
        let port = if let Some(port_str) = rest.strip_prefix(':') {
            let p: u16 = port_str.parse().map_err(|_| anyhow!("Invalid port `{port_str}` in `{authority}`."))?;
            if p == 0 {
                bail!("Rex port must be between 1 and 65535.");
            }
            Some(p)
        } else if rest.is_empty() {
            None
        } else {
            bail!("Invalid Rex host `{authority}`.");
        };
        (h, port)
    } else if let Some((h, port_str)) = authority.rsplit_once(':') {
        let p: u16 = port_str.parse().map_err(|_| anyhow!("Invalid port `{port_str}` in `{authority}`."))?;
        if p == 0 {
            bail!("Rex port must be between 1 and 65535.");
        }
        (h, Some(p))
    } else {
        (authority, None)
    };

    let host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        bail!("Rex hostname must be a valid DNS name or IP address.");
    }
    if host.parse::<std::net::IpAddr>().is_err() {
        validate_dns_name(&host)?;
    }
    Ok((host, port))
}

fn validate_dns_name(s: &str) -> Result<()> {
    if s.is_empty() || s.len() > 253 || s.starts_with('.') || s.starts_with('-') || s.ends_with('-') || s.contains("..")
    {
        bail!("Rex hostname `{s}` is not a valid DNS name.");
    }
    if !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') {
        bail!("Rex hostname `{s}` contains invalid characters.");
    }
    Ok(())
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_unix_tailscale_https_and_http_endpoints() {
        assert_eq!(
            parse_rex_endpoint("ssh://shibang@66.112.219.194", 443, None).unwrap(),
            RexEndpoint::Ssh {
                target: "ssh://shibang@66.112.219.194".into(),
                display_host: "shibang@66.112.219.194".into(),
                remote_socket: None,
            }
        );
        assert_eq!(
            parse_rex_endpoint("ssh://alice@build.example.com:2222/run/rex/server.sock", 443, None).unwrap(),
            RexEndpoint::Ssh {
                target: "ssh://alice@build.example.com:2222".into(),
                display_host: "alice@build.example.com:2222".into(),
                remote_socket: Some("/run/rex/server.sock".into()),
            }
        );
        assert_eq!(
            parse_rex_endpoint("unix:///Users/a/Library/Application%20Support/rex/server.sock", 443, None).unwrap(),
            RexEndpoint::Unix { path: PathBuf::from("/Users/a/Library/Application Support/rex/server.sock") }
        );
        assert_eq!(
            parse_rex_endpoint("rockymac-rex.taild4099.ts.net", 443, None).unwrap(),
            RexEndpoint::Tailscale { host: "rockymac-rex.taild4099.ts.net".into(), port: 443 }
        );
        assert_eq!(
            parse_rex_endpoint("https://rex.example.com:8443", 443, None).unwrap(),
            RexEndpoint::Https { host: "rex.example.com".into(), port: 8443 }
        );
        assert_eq!(
            parse_rex_endpoint("https://rex.tail1234.ts.net", 443, None).unwrap(),
            RexEndpoint::Tailscale { host: "rex.tail1234.ts.net".into(), port: 443 }
        );
        assert_eq!(
            parse_rex_endpoint("192.168.1.20:7297", 443, None).unwrap(),
            RexEndpoint::Http { host: "192.168.1.20".into(), port: 7297 }
        );
    }

    #[test]
    fn rejects_ssh_option_injection_and_invalid_endpoints() {
        assert!(parse_rex_endpoint("ssh://-oProxyCommand=evil", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://user@-evil", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://-user@host", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://u1@u2@host", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://user;id@host", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://user@host;id", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://user@host:0", 443, None).is_err());
        assert!(parse_rex_endpoint("ssh://user@host/bad:sock", 443, None).is_err());
        assert!(parse_rex_endpoint("user@host", 443, None).is_err());
    }

    #[test]
    fn discovered_endpoint_filter_blocks_icebow_home_and_remote_unix_or_loopback_ssrf() {
        let icebow_home = PathBuf::from("/tmp/icebow-home-filter-test");
        let internal_sock = parse_rex_endpoint("unix:///tmp/icebow-home-filter-test/icebowd.sock", 443, None).unwrap();
        assert!(!internal_sock.is_allowed_for_discovered_child(true, &icebow_home));
        assert!(!internal_sock.is_allowed_for_discovered_child(false, &icebow_home));

        let external_sock = parse_rex_endpoint("unix:///tmp/other-rex/server.sock", 443, None).unwrap();
        assert!(external_sock.is_allowed_for_discovered_child(true, &icebow_home));
        assert!(!external_sock.is_allowed_for_discovered_child(false, &icebow_home));

        let loopback_http = parse_rex_endpoint("http://127.0.0.1:7297", 443, None).unwrap();
        assert!(loopback_http.is_allowed_for_discovered_child(true, &icebow_home));
        assert!(!loopback_http.is_allowed_for_discovered_child(false, &icebow_home));

        let metadata_http = parse_rex_endpoint("http://169.254.169.254:80", 443, None).unwrap();
        assert!(!metadata_http.is_allowed_for_discovered_child(true, &icebow_home));
        assert!(!metadata_http.is_allowed_for_discovered_child(false, &icebow_home));

        let lan_http = parse_rex_endpoint("http://192.168.1.1:80", 443, None).unwrap();
        assert!(lan_http.is_allowed_for_discovered_child(true, &icebow_home));
        assert!(!lan_http.is_allowed_for_discovered_child(false, &icebow_home));

        let mdns_http = parse_rex_endpoint("http://printer.local:7297", 443, None).unwrap();
        assert!(!mdns_http.is_allowed_for_discovered_child(false, &icebow_home));

        let ssh_ep = parse_rex_endpoint("ssh://shibang@66.112.219.194", 443, None).unwrap();
        assert!(ssh_ep.is_allowed_for_discovered_child(false, &icebow_home));
    }

    #[test]
    fn derives_clean_default_labels() {
        assert_eq!(default_label_for_endpoint("ssh://shibang@66.112.219.194"), "66.112.219.194");
        assert_eq!(default_label_for_endpoint("ssh://alice@cloud.example.com:2222"), "cloud");
        assert_eq!(default_label_for_endpoint("rockymac-rex.taild4099.ts.net"), "rockymac-rex");
        assert_eq!(default_label_for_endpoint("unix:///tmp/mybox.sock"), "mybox");
    }

    #[test]
    fn summarizes_ssh_stderr_preserving_login_url_lines() {
        let auth_banner = "To authenticate, visit:\n\n  https://login.tailscale.com/a/9f4c21a8e0\n\nPermission denied.";
        let summary = summarize_ssh_stderr(auth_banner);
        assert!(summary.contains("https://login.tailscale.com/a/9f4c21a8e0"), "summary={summary}");
        assert!(summary.contains("To authenticate, visit:"), "summary={summary}");

        let plain = "Warning: Permanently added host\nConnection refused";
        assert_eq!(summarize_ssh_stderr(plain), "Connection refused");
    }
}
