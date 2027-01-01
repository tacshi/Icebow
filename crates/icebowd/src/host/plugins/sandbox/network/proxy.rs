//! Per-process outbound HTTP proxy for plugins declaring named servers in `permissions.network`.
//!
//! Each plugin subprocess gets its own listener (loopback TCP on macOS/Windows, private Unix
//! domain socket on Linux) and random per-process proxy credentials (`Proxy-Authorization`), so
//! one plugin cannot use another's allowlist and local processes cannot abuse it. The proxy
//! resolves DNS itself, refuses private/local addresses (except through `config:<key>`), connects
//! to the exact resolved `SocketAddr` it checked, follows Icebow's own proxy setting, allows plain
//! `http://` only for `config:<key>` targets configured with `http://`, logs refusals with only
//! plugin ID and `host:port`, enforces header/connection limits, and shuts down with the plugin.

use std::{future::Future, sync::Arc, time::Duration};
#[cfg(unix)]
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use icebow_proto::ProxySettings;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, watch},
    task::JoinHandle,
};

use super::policy::{Decision, RequestKind, SharedNetworkPolicy};
pub(in crate::host::plugins) use crate::http::dial::HostResolver;
#[cfg(test)]
pub(super) use crate::http::dial::ResolveFuture;
use crate::http::dial::{SystemResolver, UpstreamError, connect_plain_http, connect_tunnel};
#[cfg(unix)]
use crate::machine::disk::access::socket_folder;

pub(in crate::host::plugins) const MAX_CONCURRENT_CONNS: usize = 64;
pub(in crate::host::plugins) const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_EARLY_CLIENT_BYTES: usize = 64 * 1024;
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const PROXY_USER: &str = "icebow";

#[cfg(unix)]
static SOCKET_SEQ: AtomicU64 = AtomicU64::new(1);

pub(in crate::host::plugins) type ProxySettingsProvider = Arc<dyn Fn() -> ProxySettings + Send + Sync>;
pub(in crate::host::plugins) type RefusalObserver = Arc<dyn Fn(&str) + Send + Sync>;

/// Optional configuration for [`PluginProxy`] startup (injectable in tests).
pub(in crate::host::plugins) struct ProxyOptions {
    pub(in crate::host::plugins) resolver: Arc<dyn HostResolver>,
    pub(in crate::host::plugins) upstream_proxy: ProxySettingsProvider,
    pub(in crate::host::plugins) on_refusal: Option<RefusalObserver>,
    pub(in crate::host::plugins) max_conns: usize,
    pub(in crate::host::plugins) client_head_timeout: Duration,
}

impl Default for ProxyOptions {
    fn default() -> Self {
        Self {
            resolver: Arc::new(SystemResolver),
            upstream_proxy: Arc::new(icebow_link::proxy),
            on_refusal: None,
            max_conns: MAX_CONCURRENT_CONNS,
            client_head_timeout: HEADER_READ_TIMEOUT,
        }
    }
}

/// Where the plugin sandbox connects to reach this process's proxy.
#[derive(Debug, Clone)]
pub(in crate::host::plugins) enum ProxyEndpoint {
    Tcp {
        port: u16,
        token: String,
    },
    #[cfg(unix)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Unix {
        socket_path: PathBuf,
        token: String,
        forwarder_exe: PathBuf,
    },
}

impl ProxyEndpoint {
    pub(in crate::host::plugins) fn proxy_url_for_port(port: u16, token: &str) -> String {
        format!("http://{PROXY_USER}:{token}@127.0.0.1:{port}")
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(in crate::host::plugins) fn tcp_port(&self) -> Option<u16> {
        match self {
            Self::Tcp { port, .. } => Some(*port),
            #[cfg(unix)]
            Self::Unix { .. } => None,
        }
    }

    #[cfg(test)]
    pub(in crate::host::plugins) fn token(&self) -> &str {
        match self {
            Self::Tcp { token, .. } => token,
            #[cfg(unix)]
            Self::Unix { token, .. } => token,
        }
    }
}

/// Running per-process proxy instance. Dropping or calling [`Self::shutdown`] immediately closes
/// the listener, aborts active tunnels, and removes any Unix socket file.
pub(in crate::host::plugins) struct PluginProxy {
    endpoint: ProxyEndpoint,
    shutdown_tx: watch::Sender<bool>,
    accept_task: JoinHandle<()>,
    #[cfg(unix)]
    unix_socket_to_remove: Option<PathBuf>,
}

struct ProxyState {
    plugin_id: String,
    policy: Arc<SharedNetworkPolicy>,
    expected_auth: String,
    conns: Arc<Semaphore>,
    resolver: Arc<dyn HostResolver>,
    upstream_proxy: ProxySettingsProvider,
    on_refusal: Option<RefusalObserver>,
    client_head_timeout: Duration,
    shutdown_rx: watch::Receiver<bool>,
}

impl ProxyState {
    fn log_refusal(&self, target: &str, reason: &str) {
        let line = format!("plugin {}: blocked outbound request to {target} ({reason})", self.plugin_id);
        crate::host_log!("{line}");
        if let Some(obs) = &self.on_refusal {
            obs(&line);
        }
    }

    fn log_auth_refusal(&self) {
        let line = format!("plugin {}: refused proxy request (missing or invalid proxy credentials)", self.plugin_id);
        crate::host_log!("{line}");
        if let Some(obs) = &self.on_refusal {
            obs(&line);
        }
    }
}

enum ProxyListener {
    Tcp(TcpListener),
    #[cfg(unix)]
    Unix(tokio::net::UnixListener),
}

enum AcceptedClient {
    Tcp(TcpStream),
    #[cfg(unix)]
    Unix(tokio::net::UnixStream),
}

impl ProxyListener {
    async fn accept(&self) -> std::io::Result<AcceptedClient> {
        match self {
            Self::Tcp(tcp) => {
                let (stream, _) = tcp.accept().await?;
                let _ = stream.set_nodelay(true);
                Ok(AcceptedClient::Tcp(stream))
            }
            #[cfg(unix)]
            Self::Unix(unix) => Ok(AcceptedClient::Unix(unix.accept().await?.0)),
        }
    }
}

impl PluginProxy {
    pub(in crate::host::plugins) async fn start_tcp(plugin_id: &str, policy: Arc<SharedNetworkPolicy>) -> Result<Self> {
        Self::start_tcp_with_options(plugin_id, policy, ProxyOptions::default()).await
    }

    pub(in crate::host::plugins) async fn start_tcp_with_options(
        plugin_id: &str,
        policy: Arc<SharedNetworkPolicy>,
        options: ProxyOptions,
    ) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("could not bind local plugin network proxy on 127.0.0.1")?;
        let port = listener.local_addr()?.port();
        Self::start_with_listener(
            ProxyListener::Tcp(listener),
            |token| ProxyEndpoint::Tcp { port, token },
            #[cfg(unix)]
            None,
            plugin_id,
            policy,
            options,
        )
    }

    #[cfg(test)]
    pub(in crate::host::plugins) async fn start_tcp_with(
        plugin_id: &str,
        policy: Arc<SharedNetworkPolicy>,
        resolver: Arc<dyn HostResolver>,
        upstream_proxy: ProxySettingsProvider,
        on_refusal: Option<RefusalObserver>,
        max_conns: usize,
    ) -> Result<Self> {
        Self::start_tcp_with_options(
            plugin_id,
            policy,
            ProxyOptions { resolver, upstream_proxy, on_refusal, max_conns, ..ProxyOptions::default() },
        )
        .await
    }

    #[cfg(unix)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(in crate::host::plugins) async fn start_unix(
        plugin_id: &str,
        policy: Arc<SharedNetworkPolicy>,
        forwarder_exe: PathBuf,
    ) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;

        let dir = socket_folder("px")?;
        let seq = SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
        let socket_path = dir.join(format!("p-{}-{seq}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket_path);
        let listener = tokio::net::UnixListener::bind(&socket_path)
            .with_context(|| format!("could not bind plugin proxy Unix socket {}", socket_path.display()))?;
        std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("could not set permissions on {}", socket_path.display()))?;
        let sock_for_endpoint = socket_path.clone();
        Self::start_with_listener(
            ProxyListener::Unix(listener),
            move |token| ProxyEndpoint::Unix { socket_path: sock_for_endpoint, token, forwarder_exe },
            Some(socket_path),
            plugin_id,
            policy,
            ProxyOptions::default(),
        )
    }

    fn start_with_listener(
        listener: ProxyListener,
        make_endpoint: impl FnOnce(String) -> ProxyEndpoint,
        #[cfg(unix)] unix_socket_to_remove: Option<PathBuf>,
        plugin_id: &str,
        policy: Arc<SharedNetworkPolicy>,
        options: ProxyOptions,
    ) -> Result<Self> {
        let token = icebow_link::random_hex_32().context("could not generate proxy token")?;
        let expected_auth = format_basic_auth(PROXY_USER, &token);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let state = Arc::new(ProxyState {
            plugin_id: plugin_id.to_owned(),
            policy,
            expected_auth,
            conns: Arc::new(Semaphore::new(options.max_conns.max(1))),
            resolver: options.resolver,
            upstream_proxy: options.upstream_proxy,
            on_refusal: options.on_refusal,
            client_head_timeout: options.client_head_timeout,
            shutdown_rx: shutdown_rx.clone(),
        });
        let accept_task = tokio::spawn(accept_loop(listener, state, shutdown_rx));
        Ok(Self {
            endpoint: make_endpoint(token),
            shutdown_tx,
            accept_task,
            #[cfg(unix)]
            unix_socket_to_remove,
        })
    }

    pub(in crate::host::plugins) fn endpoint(&self) -> &ProxyEndpoint {
        &self.endpoint
    }

    pub(in crate::host::plugins) fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
        self.accept_task.abort();
        #[cfg(unix)]
        if let Some(ref sock) = self.unix_socket_to_remove {
            let _ = std::fs::remove_file(sock);
        }
    }
}

impl Drop for PluginProxy {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn accept_loop(listener: ProxyListener, state: Arc<ProxyState>, mut stop: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            accepted = listener.accept() => match accepted {
                Ok(AcceptedClient::Tcp(stream)) => spawn_client_handler(stream, state.clone()),
                #[cfg(unix)]
                Ok(AcceptedClient::Unix(stream)) => spawn_client_handler(stream, state.clone()),
                Err(err) => {
                    crate::host_log!("plugin {}: proxy accept error (retrying): {err}", state.plugin_id);
                    tokio::select! {
                        _ = stop.changed() => break,
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            }
        }
    }
}

fn format_basic_auth(user: &str, pass: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    format!("Basic {encoded}")
}

fn spawn_client_handler<S>(mut stream: S, state: Arc<ProxyState>)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Ok(permit) = state.conns.clone().try_acquire_owned() else {
        tokio::spawn(async move {
            write_error_and_linger(&mut stream, 503, "Service Unavailable", &[]).await;
        });
        return;
    };
    tokio::spawn(async move {
        let _permit = permit;
        let _ = handle_client(stream, state).await;
    });
}

enum ReadHeadError {
    TooLarge,
    Timeout,
    EofOrIo,
}

async fn read_http_head<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_bytes: usize,
    timeout: Duration,
) -> std::result::Result<(Vec<u8>, usize), ReadHeadError> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 2048];
    let read_fut = async {
        loop {
            let n = stream.read(&mut tmp).await.map_err(|_| ReadHeadError::EofOrIo)?;
            if n == 0 {
                return Err(ReadHeadError::EofOrIo);
            }
            let scan_from = buf.len().saturating_sub(3);
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf[scan_from..].windows(4).position(|w| w == b"\r\n\r\n") {
                let end = scan_from + pos + 4;
                if end > max_bytes {
                    return Err(ReadHeadError::TooLarge);
                }
                return Ok((buf, end));
            }
            if buf.len() > max_bytes {
                return Err(ReadHeadError::TooLarge);
            }
        }
    };
    tokio::time::timeout(timeout, read_fut).await.map_err(|_| ReadHeadError::Timeout)?
}

async fn write_error<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut resp = format!("HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Length: 0\r\n");
    for (k, v) in extra_headers {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str("\r\n");
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

/// Sends an HTTP error and briefly drains unread request bytes per RFC 7230 §6.6 so TCP stacks
/// (especially Windows) deliver the 4xx response cleanly instead of emitting an immediate RST.
async fn write_error_and_linger<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
) {
    let _ = write_error(stream, status, reason, extra_headers).await;
    let _ = stream.shutdown().await;
    let mut sink = [0u8; 1024];
    let mut drained = 0usize;
    let _ = tokio::time::timeout(Duration::from_millis(50), async {
        while drained < 8 * 1024 {
            match stream.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(n) => drained += n,
            }
        }
    })
    .await;
}

fn sanitize_host_for_log(host: &str) -> String {
    host.chars().filter(|c| !c.is_control() && !c.is_whitespace()).take(253).collect()
}

fn parse_connect_authority(target: &str) -> Option<(String, u16)> {
    if target.is_empty()
        || target.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
    {
        return None;
    }
    let (host, port_str) = if let Some(rest) = target.strip_prefix('[') {
        let (v6, after) = rest.split_once(']')?;
        let port_str = after.strip_prefix(':')?;
        (format!("[{v6}]"), port_str)
    } else {
        let (h, p) = target.rsplit_once(':')?;
        if h.contains(':') {
            return None;
        }
        (h.to_owned(), p)
    };
    if host.is_empty() || port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port_str.parse().ok()?;
    (port != 0).then_some((host, port))
}

fn verify_proxy_auth(headers: &[httparse::Header<'_>], expected_auth: &str) -> bool {
    let mut matched: Option<&[u8]> = None;
    for h in headers {
        if h.name.eq_ignore_ascii_case("proxy-authorization") {
            if matched.is_some() {
                return false;
            }
            matched = Some(h.value);
        }
    }
    let Some(raw) = matched else {
        return false;
    };
    let Ok(val) = std::str::from_utf8(raw) else {
        return false;
    };
    icebow_link::constant_time_eq(val.trim().as_bytes(), expected_auth.as_bytes())
}

async fn handle_client<S>(mut client: S, state: Arc<ProxyState>) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let (raw_buf, head_end) = match read_http_head(&mut client, MAX_HEADER_BYTES, state.client_head_timeout).await {
        Ok(ok) => ok,
        Err(ReadHeadError::TooLarge) => {
            write_error_and_linger(&mut client, 431, "Request Header Fields Too Large", &[]).await;
            return Ok(());
        }
        Err(ReadHeadError::Timeout) => {
            let _ = write_error(&mut client, 408, "Request Timeout", &[]).await;
            return Ok(());
        }
        Err(ReadHeadError::EofOrIo) => return Ok(()),
    };

    let head = &raw_buf[..head_end];
    let leftover = &raw_buf[head_end..];

    let mut header_slots = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut req = httparse::Request::new(&mut header_slots);
    match req.parse(head) {
        Ok(httparse::Status::Complete(_)) => {}
        Err(httparse::Error::TooManyHeaders) => {
            write_error_and_linger(&mut client, 431, "Request Header Fields Too Large", &[]).await;
            return Ok(());
        }
        _ => {
            let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
            return Ok(());
        }
    }

    let Some(method) = req.method else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };
    let Some(target) = req.path else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };

    if !verify_proxy_auth(req.headers, &state.expected_auth) {
        state.log_auth_refusal();
        let _ = write_error(
            &mut client,
            407,
            "Proxy Authentication Required",
            &[("Proxy-Authenticate", "Basic realm=\"icebow\"")],
        )
        .await;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("CONNECT") {
        handle_connect(client, target, leftover, state).await
    } else {
        handle_plain_http(client, method, target, req.headers, leftover, state).await
    }
}

async fn handle_connect<S>(mut client: S, target: &str, leftover: &[u8], state: Arc<ProxyState>) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let Some((raw_host, port)) = parse_connect_authority(target) else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };
    let host_unbracketed = raw_host.trim_start_matches('[').trim_end_matches(']');
    let allow_private = match state.policy.decide(RequestKind::Connect, &raw_host, port) {
        Decision::Allow { allow_private } => allow_private,
        Decision::Deny(reason) => {
            state.log_refusal(&format!("{}:{port}", sanitize_host_for_log(&raw_host)), &reason.to_string());
            let _ = write_error(&mut client, 403, "Forbidden", &[]).await;
            return Ok(());
        }
    };

    let settings = (state.upstream_proxy)();
    let mut upstream =
        match connect_tunnel(host_unbracketed, port, allow_private, true, &settings, Some(state.resolver.as_ref()))
            .await
        {
            Ok(conn) => conn,
            Err(UpstreamError::BlockedIp) => {
                state.log_refusal(
                    &format!("{}:{port}", sanitize_host_for_log(&raw_host)),
                    "resolved to private or local address",
                );
                let _ = write_error(&mut client, 403, "Forbidden", &[]).await;
                return Ok(());
            }
            Err(UpstreamError::Connect(why)) => {
                crate::host_log!(
                    "plugin {}: upstream connect failed for {}:{port} ({why})",
                    state.plugin_id,
                    sanitize_host_for_log(&raw_host)
                );
                let _ = write_error(&mut client, 502, "Bad Gateway", &[]).await;
                return Ok(());
            }
        };

    client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await?;
    client.flush().await?;
    if !leftover.is_empty() {
        upstream.write_all(leftover).await?;
        upstream.flush().await?;
    }

    tunnel_until_revoked(&mut client, &mut upstream, &state, RequestKind::Connect, &raw_host, port).await;
    Ok(())
}

async fn tunnel_until_revoked<C, U>(
    client: &mut C,
    upstream: &mut U,
    state: &ProxyState,
    kind: RequestKind,
    target_host: &str,
    target_port: u16,
) where
    C: AsyncRead + AsyncWrite + Unpin,
    U: AsyncRead + AsyncWrite + Unpin,
{
    let _ = run_while_allowed(state, kind, target_host, target_port, async {
        let _ = tokio::io::copy_bidirectional(client, upstream).await;
        Ok(())
    })
    .await;
    let _ = client.shutdown().await;
    let _ = upstream.shutdown().await;
}

/// Runs an in-flight proxy exchange while aborting cleanly on proxy shutdown or policy change.
async fn run_while_allowed<F>(
    state: &ProxyState,
    kind: RequestKind,
    target_host: &str,
    target_port: u16,
    fut: F,
) -> Result<bool>
where
    F: Future<Output = Result<()>>,
{
    let mut shutdown = state.shutdown_rx.clone();
    let mut policy_rx = state.policy.subscribe();
    let still_allowed = || matches!(state.policy.decide(kind, target_host, target_port), Decision::Allow { .. });
    if *shutdown.borrow() || !still_allowed() {
        return Ok(false);
    }
    let policy_revoked = async {
        loop {
            if policy_rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
            if !still_allowed() {
                break;
            }
        }
    };
    tokio::select! {
        res = fut => res.map(|()| true),
        _ = shutdown.changed() => Ok(false),
        _ = policy_revoked => {
            state.log_refusal(
                &format!("{}:{target_port}", sanitize_host_for_log(target_host)),
                "connection closed after setting changed",
            );
            Ok(false)
        }
    }
}

async fn handle_plain_http<S>(
    mut client: S,
    method: &str,
    target: &str,
    headers: &[httparse::Header<'_>],
    leftover: &[u8],
    state: Arc<ProxyState>,
) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let Ok(url) = reqwest::Url::parse(target) else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };
    if url.scheme() != "http" || !url.username().is_empty() || url.password().is_some() {
        let safe_host = url.host_str().map(sanitize_host_for_log).unwrap_or_else(|| "<invalid>".into());
        state.log_refusal(&safe_host, "unsupported plain proxy URL");
        let _ = write_error(&mut client, 403, "Forbidden", &[]).await;
        return Ok(());
    }
    let Some(raw_host) = url.host_str() else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };
    let port = url.port_or_known_default().unwrap_or(80);
    let Some(req_framing) = parse_plain_http_framing(headers, raw_host, port) else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };
    let Some(connection_nominated) = parse_connection_headers(headers) else {
        let _ = write_error(&mut client, 400, "Bad Request", &[]).await;
        return Ok(());
    };

    let allow_private = match state.policy.decide(RequestKind::PlainHttp, raw_host, port) {
        Decision::Allow { allow_private } => allow_private,
        Decision::Deny(reason) => {
            state.log_refusal(&format!("{}:{port}", sanitize_host_for_log(raw_host)), &reason.to_string());
            let _ = write_error(&mut client, 403, "Forbidden", &[]).await;
            return Ok(());
        }
    };

    let expect_action = parse_expect_header(headers);
    if expect_action == ExpectAction::Unsupported {
        let _ = write_error(&mut client, 417, "Expectation Failed", &[]).await;
        return Ok(());
    }

    let host_unbracketed = raw_host.trim_start_matches('[').trim_end_matches(']');
    let settings = (state.upstream_proxy)();
    let (mut upstream, forward_absolute, upstream_proxy_auth) =
        match connect_plain_http(host_unbracketed, port, allow_private, &settings, state.resolver.as_ref()).await {
            Ok(conn) => conn,
            Err(UpstreamError::BlockedIp) => {
                state.log_refusal(
                    &format!("{}:{port}", sanitize_host_for_log(raw_host)),
                    "resolved to private or local address",
                );
                let _ = write_error(&mut client, 403, "Forbidden", &[]).await;
                return Ok(());
            }
            Err(UpstreamError::Connect(why)) => {
                crate::host_log!(
                    "plugin {}: upstream connect failed for {}:{port} ({why})",
                    state.plugin_id,
                    sanitize_host_for_log(raw_host)
                );
                let _ = write_error(&mut client, 502, "Bad Gateway", &[]).await;
                return Ok(());
            }
        };

    // One with a body is no WebSocket's. A server that goes on with HTTP instead must not wait for more.
    let is_upgrade = method == "GET"
        && matches!(req_framing, BodyFraming::None | BodyFraming::ContentLength(0))
        && asks_only_for_websocket(headers);
    let req_target = if forward_absolute {
        format_absolute_http_url(&url)
    } else {
        let mut path = url.path().to_owned();
        if path.is_empty() {
            path.push('/');
        }
        if let Some(q) = url.query() {
            path.push('?');
            path.push_str(q);
        }
        path
    };

    let mut out_head = Vec::with_capacity(512);
    out_head.extend_from_slice(format!("{method} {req_target} HTTP/1.1\r\n").as_bytes());
    let mut saw_host = false;
    for h in headers {
        let lower = h.name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "proxy-authorization"
                | "proxy-connection"
                | "connection"
                | "keep-alive"
                | "te"
                | "expect"
                | "content-length"
                | "transfer-encoding"
        ) || (lower == "upgrade" && !is_upgrade)
            || (!(is_upgrade && lower == "upgrade") && connection_nominated.iter().any(|n| n == &lower))
        {
            continue;
        }
        if lower == "host" {
            saw_host = true;
        }
        out_head.extend_from_slice(h.name.as_bytes());
        out_head.extend_from_slice(b": ");
        out_head.extend_from_slice(h.value);
        out_head.extend_from_slice(b"\r\n");
    }
    if !saw_host {
        let host_hdr = if port == 80 { raw_host.to_owned() } else { format!("{raw_host}:{port}") };
        out_head.extend_from_slice(format!("Host: {host_hdr}\r\n").as_bytes());
    }
    // As the body is forwarded, so that the server can't take it to end elsewhere.
    match req_framing {
        BodyFraming::None => {}
        BodyFraming::ContentLength(length) => {
            out_head.extend_from_slice(format!("Content-Length: {length}\r\n").as_bytes());
        }
        BodyFraming::Chunked => out_head.extend_from_slice(b"Transfer-Encoding: chunked\r\n"),
    }
    if let Some(auth) = upstream_proxy_auth {
        out_head.extend_from_slice(format!("Proxy-Authorization: {auth}\r\n").as_bytes());
    }
    if is_upgrade {
        out_head.extend_from_slice(b"Connection: Upgrade\r\n");
    } else {
        out_head.extend_from_slice(b"Connection: close\r\n");
        if forward_absolute {
            out_head.extend_from_slice(b"Proxy-Connection: close\r\n");
        }
    }
    out_head.extend_from_slice(b"\r\n");

    let (mut client_r, mut client_w) = tokio::io::split(client);

    // Forward ONLY the single framed request head + body so no pipelined or post-request bytes from
    // the plugin can ever be parsed as a second HTTP request by an upstream proxy.
    let mut trailing_after_body = Vec::new();
    let send_ok = run_while_allowed(&state, RequestKind::PlainHttp, raw_host, port, async {
        if expect_action == ExpectAction::Continue && leftover.is_empty() {
            client_w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await?;
            client_w.flush().await?;
        }
        upstream.write_all(&out_head).await?;
        let mut req_reader = BufferedReader::new(&mut client_r, leftover);
        forward_framed_body(&mut req_reader, &mut upstream, req_framing).await?;
        upstream.flush().await?;
        trailing_after_body = req_reader.into_remaining();
        Ok(())
    })
    .await?;
    if !send_ok {
        let _ = upstream.shutdown().await;
        let _ = client_w.shutdown().await;
        return Ok(());
    }

    // Read upstream HTTP response head(s) without an artificial proxy response deadline (so slow
    // servers like local Whisper can finish), while watching the client for hang-up so abandoned
    // requests free their connection slot immediately and early bytes before `101` are preserved.
    let mut up_buf = Vec::new();
    let mut upgraded = false;
    let resp_ok = run_while_allowed(&state, RequestKind::PlainHttp, raw_host, port, async {
        let mut up_reader = BufferedReader::new(&mut upstream, &[]);
        let resp_fut = async {
            loop {
                let head_bytes = up_reader.read_http_head(MAX_HEADER_BYTES).await?;
                let mut slot = [httparse::EMPTY_HEADER; MAX_HEADERS];
                let mut resp = httparse::Response::new(&mut slot);
                let status = match resp.parse(&head_bytes) {
                    Ok(httparse::Status::Complete(_)) => {
                        resp.code.ok_or_else(|| anyhow!("missing HTTP response code"))?
                    }
                    _ => bail!("invalid HTTP response from upstream"),
                };
                if status == 101 {
                    if !is_upgrade {
                        bail!("unexpected 101 Switching Protocols response");
                    }
                    client_w.write_all(&head_bytes).await?;
                    client_w.flush().await?;
                    upgraded = true;
                    up_buf = up_reader.into_remaining();
                    return Ok(());
                }
                if matches!(status, 100 | 102..=199) {
                    client_w.write_all(&head_bytes).await?;
                    client_w.flush().await?;
                    continue;
                }
                let rewritten = format_forwarded_response_head(resp.version, status, resp.reason, resp.headers);
                client_w.write_all(&rewritten).await?;
                client_w.flush().await?;
                let resp_framing = parse_response_framing(method, status, resp.headers);
                relay_response_body(&mut up_reader, &mut client_w, resp_framing).await?;
                client_w.flush().await?;
                return Ok(());
            }
        };
        tokio::select! {
            res = resp_fut => res,
            () = watch_client_hangup(&mut client_r, is_upgrade, &mut trailing_after_body) => {
                bail!("client closed connection while awaiting upstream response");
            }
        }
    })
    .await?;

    if resp_ok && upgraded {
        let mut client = client_r.unsplit(client_w);
        if !up_buf.is_empty() {
            client.write_all(&up_buf).await?;
            client.flush().await?;
        }
        if !trailing_after_body.is_empty() {
            upstream.write_all(&trailing_after_body).await?;
            upstream.flush().await?;
        }
        tunnel_until_revoked(&mut client, &mut upstream, &state, RequestKind::PlainHttp, raw_host, port).await;
    } else {
        let _ = upstream.shutdown().await;
        let _ = client_w.shutdown().await;
    }
    Ok(())
}

async fn watch_client_hangup<R: AsyncRead + Unpin>(client_r: &mut R, keep_bytes: bool, early_buf: &mut Vec<u8>) {
    let mut tmp = [0u8; 4096];
    let mut total = early_buf.len();
    loop {
        match client_r.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                total = total.saturating_add(n);
                if total > MAX_EARLY_CLIENT_BYTES {
                    return;
                }
                if keep_bytes {
                    early_buf.extend_from_slice(&tmp[..n]);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectAction {
    None,
    Continue,
    Unsupported,
}

fn parse_expect_header(headers: &[httparse::Header<'_>]) -> ExpectAction {
    let mut want_continue = false;
    for h in headers {
        if h.name.eq_ignore_ascii_case("expect") {
            let Ok(raw) = std::str::from_utf8(h.value) else {
                return ExpectAction::Unsupported;
            };
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("100-continue") {
                want_continue = true;
            } else if !trimmed.is_empty() {
                return ExpectAction::Unsupported;
            }
        }
    }
    if want_continue { ExpectAction::Continue } else { ExpectAction::None }
}

/// Whether the one protocol the request offers to switch to is WebSocket. An offer of `h2c` is not
/// passed on: whoever took it would speak HTTP/2 with the plugin, where one connection carries
/// requests that this proxy never sees.
fn asks_only_for_websocket(headers: &[httparse::Header<'_>]) -> bool {
    let mut offers = headers.iter().filter(|h| h.name.eq_ignore_ascii_case("upgrade"));
    offers.next().is_some_and(|h| h.value.trim_ascii().eq_ignore_ascii_case(b"websocket")) && offers.next().is_none()
}

fn parse_connection_headers(headers: &[httparse::Header<'_>]) -> Option<Vec<String>> {
    let mut nominated = Vec::new();
    for h in headers {
        if h.name.eq_ignore_ascii_case("connection") {
            let raw = std::str::from_utf8(h.value).ok()?;
            for token in raw.split(',') {
                let name = token.trim().to_ascii_lowercase();
                if name.is_empty() {
                    continue;
                }
                if matches!(name.as_str(), "content-length" | "transfer-encoding" | "host") {
                    return None;
                }
                nominated.push(name);
            }
        }
    }
    Some(nominated)
}

fn format_forwarded_response_head(
    version_minor: Option<u8>,
    status: u16,
    reason: Option<&str>,
    headers: &[httparse::Header<'_>],
) -> Vec<u8> {
    let minor = version_minor.unwrap_or(1);
    let reason = reason.unwrap_or("");
    let mut out = Vec::with_capacity(512);
    out.extend_from_slice(format!("HTTP/1.{minor} {status} {reason}\r\n").as_bytes());
    for h in headers {
        if h.name.eq_ignore_ascii_case("connection")
            || h.name.eq_ignore_ascii_case("keep-alive")
            || h.name.eq_ignore_ascii_case("proxy-connection")
        {
            continue;
        }
        out.extend_from_slice(h.name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(h.value);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyFraming {
    None,
    ContentLength(u64),
    Chunked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponseFraming {
    None,
    ContentLength(u64),
    Chunked,
    UntilEof,
}

struct BufferedReader<'a, R> {
    inner: &'a mut R,
    buf: Vec<u8>,
}

impl<'a, R: AsyncRead + Unpin> BufferedReader<'a, R> {
    fn new(inner: &'a mut R, initial: &[u8]) -> Self {
        Self { inner, buf: initial.to_vec() }
    }

    fn into_remaining(self) -> Vec<u8> {
        self.buf
    }

    async fn read_more(&mut self) -> std::io::Result<usize> {
        let mut tmp = [0u8; 8192];
        let n = self.inner.read(&mut tmp).await?;
        if n > 0 {
            self.buf.extend_from_slice(&tmp[..n]);
        }
        Ok(n)
    }

    async fn read_http_head(&mut self, max_bytes: usize) -> Result<Vec<u8>> {
        loop {
            if let Some(pos) = self.buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let end = pos + 4;
                if end > max_bytes {
                    bail!("upstream HTTP response headers exceed {max_bytes} bytes");
                }
                let head = self.buf.drain(..end).collect();
                return Ok(head);
            }
            if self.buf.len() > max_bytes {
                bail!("upstream HTTP response headers exceed {max_bytes} bytes");
            }
            let n = self.read_more().await?;
            if n == 0 {
                bail!("unexpected EOF reading HTTP response headers");
            }
        }
    }

    /// Reads one strictly CRLF-terminated line, refusing any bare CR or bare LF before `\r\n`.
    async fn read_crlf_line(&mut self, max_len: usize) -> Result<Vec<u8>> {
        loop {
            for i in 0..self.buf.len() {
                match self.buf[i] {
                    b'\n' => bail!("bare LF in HTTP chunked line"),
                    b'\r' => {
                        if i + 1 < self.buf.len() {
                            if self.buf[i + 1] == b'\n' {
                                let end = i + 2;
                                if end > max_len {
                                    bail!("HTTP chunk line exceeds {max_len} bytes");
                                }
                                return Ok(self.buf.drain(..end).collect());
                            }
                            bail!("bare CR in HTTP chunked line");
                        }
                        break;
                    }
                    _ => {}
                }
            }
            if self.buf.len() > max_len {
                bail!("HTTP chunk line exceeds {max_len} bytes");
            }
            let n = self.read_more().await?;
            if n == 0 {
                bail!("unexpected EOF in chunked HTTP stream");
            }
        }
    }

    async fn copy_exact<W: AsyncWrite + Unpin>(&mut self, mut remaining: u64, dst: &mut W) -> Result<()> {
        if !self.buf.is_empty() && remaining > 0 {
            let take = (self.buf.len() as u64).min(remaining) as usize;
            let chunk: Vec<u8> = self.buf.drain(..take).collect();
            dst.write_all(&chunk).await?;
            remaining -= take as u64;
        }
        if remaining > 0 {
            let copied = tokio::io::copy(&mut self.inner.take(remaining), dst).await?;
            if copied < remaining {
                bail!("unexpected EOF before Content-Length completed");
            }
        }
        Ok(())
    }

    async fn copy_until_eof<W: AsyncWrite + Unpin>(&mut self, dst: &mut W) -> Result<()> {
        if !self.buf.is_empty() {
            let chunk = std::mem::take(&mut self.buf);
            dst.write_all(&chunk).await?;
        }
        let _ = tokio::io::copy(self.inner, dst).await?;
        Ok(())
    }
}

async fn forward_framed_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut BufferedReader<'_, R>,
    dst: &mut W,
    framing: BodyFraming,
) -> Result<()> {
    match framing {
        BodyFraming::None => Ok(()),
        BodyFraming::ContentLength(len) => reader.copy_exact(len, dst).await,
        BodyFraming::Chunked => forward_chunked_body(reader, dst).await,
    }
}

async fn relay_response_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut BufferedReader<'_, R>,
    dst: &mut W,
    framing: ResponseFraming,
) -> Result<()> {
    match framing {
        ResponseFraming::None => Ok(()),
        ResponseFraming::ContentLength(len) => reader.copy_exact(len, dst).await,
        ResponseFraming::Chunked => forward_chunked_body(reader, dst).await,
        ResponseFraming::UntilEof => reader.copy_until_eof(dst).await,
    }
}

/// Re-frames a chunked HTTP/1.1 body with clean proxy-generated hex sizes and CRLFs, dropping all
/// chunk extensions and trailers per RFC 9112 §7.1 so no smuggled request can hide in them.
async fn forward_chunked_body<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    reader: &mut BufferedReader<'_, R>,
    dst: &mut W,
) -> Result<()> {
    loop {
        let size_line = reader.read_crlf_line(4096).await?;
        let line_str = std::str::from_utf8(&size_line[..size_line.len() - 2])
            .map_err(|_| anyhow!("invalid non-UTF8 HTTP chunk size line"))?;
        let hex_part = match line_str.split_once(';') {
            Some((before_semi, _)) => before_semi.trim_end_matches([' ', '\t']),
            None => line_str,
        };
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("invalid HTTP chunk size");
        }
        let chunk_len = u64::from_str_radix(hex_part, 16).map_err(|_| anyhow!("HTTP chunk size overflow"))?;
        if chunk_len == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = reader.read_crlf_line(4096).await?;
                trailer_bytes = trailer_bytes.saturating_add(trailer.len());
                if trailer_bytes > MAX_HEADER_BYTES {
                    bail!("HTTP chunked trailers exceed limit");
                }
                if trailer == b"\r\n" {
                    dst.write_all(b"0\r\n\r\n").await?;
                    return Ok(());
                }
            }
        }
        dst.write_all(format!("{chunk_len:x}\r\n").as_bytes()).await?;
        reader.copy_exact(chunk_len, dst).await?;
        let crlf = reader.read_crlf_line(2).await?;
        if crlf != b"\r\n" {
            bail!("missing CRLF after HTTP chunk data");
        }
        dst.write_all(b"\r\n").await?;
    }
}

fn parse_response_framing(method: &str, status: u16, headers: &[httparse::Header<'_>]) -> ResponseFraming {
    if method.eq_ignore_ascii_case("HEAD") || status == 204 || status == 304 || (100..200).contains(&status) {
        return ResponseFraming::None;
    }
    let has_chunked = headers.iter().any(|h| {
        h.name.eq_ignore_ascii_case("transfer-encoding")
            && std::str::from_utf8(h.value).is_ok_and(|v| v.to_ascii_lowercase().contains("chunked"))
    });
    if has_chunked {
        return ResponseFraming::Chunked;
    }
    let mut cl: Option<u64> = None;
    for h in headers {
        if h.name.eq_ignore_ascii_case("content-length") {
            let Ok(raw) = std::str::from_utf8(h.value) else { return ResponseFraming::UntilEof };
            let Ok(parsed) = raw.trim().parse::<u64>() else { return ResponseFraming::UntilEof };
            if let Some(prev) = cl
                && prev != parsed
            {
                return ResponseFraming::UntilEof;
            }
            cl = Some(parsed);
        }
    }
    match cl {
        Some(0) => ResponseFraming::None,
        Some(n) => ResponseFraming::ContentLength(n),
        None => ResponseFraming::UntilEof,
    }
}

fn format_absolute_http_url(url: &reqwest::Url) -> String {
    let mut out = format!("http://{}", url.host_str().unwrap_or_default());
    if let Some(p) = url.port() {
        out.push_str(&format!(":{p}"));
    }
    let path = url.path();
    if path.is_empty() {
        out.push('/');
    } else {
        out.push_str(path);
    }
    if let Some(q) = url.query() {
        out.push('?');
        out.push_str(q);
    }
    out
}

/// What HTTP lets stand around a header's value. Another server would not take the other blanks of
/// Unicode for such.
const BLANKS: [char; 2] = [' ', '\t'];

fn parse_plain_http_framing(headers: &[httparse::Header<'_>], url_host: &str, url_port: u16) -> Option<BodyFraming> {
    let mut host_count = 0usize;
    let mut content_length: Option<u64> = None;
    let mut te_count = 0usize;
    for h in headers {
        if h.name.eq_ignore_ascii_case("host") {
            host_count += 1;
            if host_count > 1 {
                return None;
            }
            let raw = std::str::from_utf8(h.value).ok()?;
            if !host_header_matches(raw.trim_matches(BLANKS), url_host, url_port) {
                return None;
            }
        } else if h.name.eq_ignore_ascii_case("content-length") {
            if content_length.is_some() {
                return None;
            }
            let raw = std::str::from_utf8(h.value).ok()?.trim_matches(BLANKS);
            if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            content_length = Some(raw.parse::<u64>().ok()?);
        } else if h.name.eq_ignore_ascii_case("transfer-encoding") {
            te_count += 1;
            if te_count > 1 {
                return None;
            }
            let raw = std::str::from_utf8(h.value).ok()?.trim_matches(BLANKS);
            if !raw.eq_ignore_ascii_case("chunked") {
                return None;
            }
        }
    }
    if content_length.is_some() && te_count > 0 {
        return None;
    }
    if te_count > 0 {
        Some(BodyFraming::Chunked)
    } else {
        Some(content_length.map_or(BodyFraming::None, BodyFraming::ContentLength))
    }
}

fn host_header_matches(header_val: &str, url_host: &str, url_port: u16) -> bool {
    let (h, p) = if let Some(rest) = header_val.strip_prefix('[') {
        let Some((v6, after)) = rest.split_once(']') else { return false };
        let port = match after {
            "" => Some(80),
            s => s.strip_prefix(':').and_then(|p| p.parse::<u16>().ok()),
        };
        (format!("[{v6}]"), port)
    } else if let Some((host, port_str)) = header_val.rsplit_once(':')
        && !host.contains(':')
    {
        (host.to_owned(), port_str.parse::<u16>().ok())
    } else {
        (header_val.to_owned(), Some(80))
    };
    let Some(hdr_port) = p else { return false };
    let clean_hdr = h.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    let clean_url = url_host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    clean_hdr.eq_ignore_ascii_case(clean_url) && hdr_port == url_port
}
