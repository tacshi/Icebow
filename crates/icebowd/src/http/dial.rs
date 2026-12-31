//! Shared proxy-aware outbound TCP/TLS/HTTP-CONNECT/SOCKS5 dialer.
//!
//! Used both by the per-plugin named-server network proxy (which enforces DNS pinning and
//! private-IP SSRF checks) and by the host's outbound webhook relay WebSocket dialer.

use std::{
    future::Future,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context as TaskContext, Poll},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use icebow_proto::{ProxyMode, ProxySettings};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpStream,
};

use super::{is_blocked_ip, percent_decode, shared_tls_config};

const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) type ResolveFuture<'a> = Pin<Box<dyn Future<Output = std::io::Result<Vec<SocketAddr>>> + Send + 'a>>;

/// DNS resolver used when dialing direct or local-DNS SOCKS5 targets; defaults to system DNS and
/// is injectable in tests to exercise SSRF and DNS rebinding checks.
pub(crate) trait HostResolver: Send + Sync + 'static {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> ResolveFuture<'a>;
}

pub(crate) struct SystemResolver;

impl HostResolver for SystemResolver {
    fn resolve<'a>(&'a self, host: &'a str, port: u16) -> ResolveFuture<'a> {
        Box::pin(async move {
            let iter = tokio::net::lookup_host((host, port)).await?;
            Ok(iter.collect())
        })
    }
}

pub(crate) enum UpstreamError {
    BlockedIp,
    Connect(anyhow::Error),
}

enum RawStream {
    Tcp(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for RawStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for RawStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            Self::Tls(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_flush(cx),
            Self::Tls(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            Self::Tls(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// Connected outbound stream (direct TCP, TLS to an HTTPS proxy, or SOCKS5 tunnel), transparently
/// replaying any early upstream bytes read alongside an HTTP `CONNECT 200` response.
pub(crate) struct UpstreamStream {
    inner: RawStream,
    early: Vec<u8>,
    early_pos: usize,
}

impl UpstreamStream {
    fn new(inner: RawStream) -> Self {
        Self { inner, early: Vec::new(), early_pos: 0 }
    }

    fn with_early(inner: RawStream, early: Vec<u8>) -> Self {
        Self { inner, early, early_pos: 0 }
    }
}

impl AsyncRead for UpstreamStream {
    fn poll_read(self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let me = self.get_mut();
        if me.early_pos < me.early.len() {
            let take = (me.early.len() - me.early_pos).min(buf.remaining());
            buf.put_slice(&me.early[me.early_pos..me.early_pos + take]);
            me.early_pos += take;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut me.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for UpstreamStream {
    fn poll_write(self: Pin<&mut Self>, cx: &mut TaskContext<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.get_mut().inner).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_shutdown(cx)
    }
}

enum UpstreamProxy {
    Http { host: String, port: u16, tls: bool, auth_header: Option<String> },
    Socks5 { host: String, port: u16, remote_dns: bool, username: Option<String>, password: Option<String> },
}

/// Dials a raw bidirectional tunnel to `target_host:target_port`, following `settings` (`None`,
/// `System`, `Custom` HTTP/HTTPS `CONNECT` or SOCKS5/SOCKS5h) while enforcing `allow_private` on
/// direct and local-DNS connections.
pub(crate) async fn connect_tunnel(
    target_host: &str,
    target_port: u16,
    allow_private: bool,
    prefer_https: bool,
    settings: &ProxySettings,
    resolver: Option<&dyn HostResolver>,
) -> std::result::Result<UpstreamStream, UpstreamError> {
    let default_resolver = SystemResolver;
    let resolver = resolver.unwrap_or(&default_resolver);
    let upstream_cfg = resolve_upstream_proxy(settings, prefer_https, target_host);
    match upstream_cfg {
        None => Ok(UpstreamStream::new(connect_direct(target_host, target_port, allow_private, resolver).await?)),
        Some(UpstreamProxy::Http { host: phost, port: pport, tls, auth_header }) => {
            let mut stream = connect_proxy_socket(&phost, pport, tls).await.map_err(UpstreamError::Connect)?;
            let authority = if target_host.contains(':') {
                format!("[{target_host}]:{target_port}")
            } else {
                format!("{target_host}:{target_port}")
            };
            let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
            if let Some(auth) = auth_header {
                req.push_str(&format!("Proxy-Authorization: {auth}\r\n"));
            }
            req.push_str("\r\n");
            stream.write_all(req.as_bytes()).await.map_err(|e| UpstreamError::Connect(e.into()))?;
            stream.flush().await.map_err(|e| UpstreamError::Connect(e.into()))?;
            let (raw, end) = read_connect_head(&mut stream, MAX_HEAD_BYTES, UPSTREAM_CONNECT_TIMEOUT)
                .await
                .map_err(|_| UpstreamError::Connect(anyhow!("upstream proxy returned invalid CONNECT response")))?;
            let mut hdrs = [httparse::EMPTY_HEADER; MAX_HEADERS];
            let mut resp = httparse::Response::new(&mut hdrs);
            let code = match resp.parse(&raw[..end]) {
                Ok(httparse::Status::Complete(_)) => resp.code.unwrap_or(0),
                _ => return Err(UpstreamError::Connect(anyhow!("upstream proxy returned invalid CONNECT response"))),
            };
            if !(200..=299).contains(&code) {
                return Err(UpstreamError::Connect(anyhow!("upstream proxy refused CONNECT with status {code}")));
            }
            Ok(UpstreamStream::with_early(stream, raw[end..].to_vec()))
        }
        Some(UpstreamProxy::Socks5 { .. }) => {
            let s =
                connect_tcp_or_socks(target_host, target_port, allow_private, upstream_cfg.as_ref(), resolver).await?;
            Ok(UpstreamStream::new(s))
        }
    }
}

/// Dials an upstream connection for plain HTTP forwarding. When an upstream HTTP/HTTPS proxy is
/// configured, returns `(stream, forward_absolute = true, proxy_auth)` so the caller forwards an
/// absolute-form HTTP request; otherwise dials direct or via SOCKS5.
pub(crate) async fn connect_plain_http(
    target_host: &str,
    target_port: u16,
    allow_private: bool,
    settings: &ProxySettings,
    resolver: &dyn HostResolver,
) -> std::result::Result<(UpstreamStream, bool, Option<String>), UpstreamError> {
    match resolve_upstream_proxy(settings, false, target_host) {
        Some(UpstreamProxy::Http { host: phost, port: pport, tls, auth_header }) => {
            let stream = connect_proxy_socket(&phost, pport, tls).await.map_err(UpstreamError::Connect)?;
            Ok((UpstreamStream::new(stream), true, auth_header))
        }
        other => {
            let stream =
                connect_tcp_or_socks(target_host, target_port, allow_private, other.as_ref(), resolver).await?;
            Ok((UpstreamStream::new(stream), false, None))
        }
    }
}

fn format_basic_auth(user: &str, pass: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    format!("Basic {encoded}")
}

async fn read_connect_head<S: AsyncRead + Unpin>(
    stream: &mut S,
    max_bytes: usize,
    timeout: Duration,
) -> Result<(Vec<u8>, usize)> {
    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 2048];
    let fut = async {
        loop {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                bail!("unexpected EOF reading proxy CONNECT response");
            }
            let scan_from = buf.len().saturating_sub(3);
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf[scan_from..].windows(4).position(|w| w == b"\r\n\r\n") {
                let end = scan_from + pos + 4;
                if end > max_bytes {
                    bail!("proxy CONNECT response headers exceeded limit");
                }
                return Ok((buf, end));
            }
            if buf.len() > max_bytes {
                bail!("proxy CONNECT response headers exceeded limit");
            }
        }
    };
    tokio::time::timeout(timeout, fut).await.context("proxy CONNECT response timed out")?
}

fn parse_upstream_proxy_url(raw: &str) -> Option<UpstreamProxy> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    let host = url.host_str()?.trim_start_matches('[').trim_end_matches(']').to_owned();
    if host.is_empty() {
        return None;
    }
    let user = (!url.username().is_empty()).then(|| percent_decode(url.username()));
    let pass = url.password().map(percent_decode);
    match url.scheme() {
        "http" | "https" => {
            let tls = url.scheme() == "https";
            let port = url.port().unwrap_or(if tls { 443 } else { 80 });
            let auth_header = user.map(|u| format_basic_auth(&u, pass.as_deref().unwrap_or_default()));
            Some(UpstreamProxy::Http { host, port, tls, auth_header })
        }
        "socks5" | "socks5h" => {
            let port = url.port().unwrap_or(1080);
            Some(UpstreamProxy::Socks5 {
                host,
                port,
                remote_dns: url.scheme() == "socks5h",
                username: user,
                password: pass,
            })
        }
        _ => None,
    }
}

fn resolve_upstream_proxy(settings: &ProxySettings, prefer_https: bool, target_host: &str) -> Option<UpstreamProxy> {
    if icebow_link::is_loopback_host(target_host) {
        return None;
    }
    match settings.mode {
        ProxyMode::None => None,
        ProxyMode::System => {
            let sys = icebow_link::detect_system_proxy();
            if sys.is_empty() {
                return None;
            }
            let no_proxy = icebow_link::merge_no_proxy_with_loopback(sys.no_proxy.as_deref());
            if icebow_link::host_matches_no_proxy(target_host, &no_proxy) {
                return None;
            }
            let raw = if prefer_https {
                sys.https.as_deref().or(sys.all.as_deref()).or(sys.http.as_deref())
            } else {
                sys.http.as_deref().or(sys.all.as_deref()).or(sys.https.as_deref())
            }?;
            parse_upstream_proxy_url(raw)
        }
        ProxyMode::Custom => {
            let valid = ProxySettings::validate_url(&settings.url).ok()?;
            let no_proxy = icebow_link::merge_no_proxy_with_loopback(Some(&settings.no_proxy));
            if icebow_link::host_matches_no_proxy(target_host, &no_proxy) {
                return None;
            }
            parse_upstream_proxy_url(&valid)
        }
    }
}

async fn resolve_checked_addrs(
    host: &str,
    port: u16,
    allow_private: bool,
    resolver: &dyn HostResolver,
) -> std::result::Result<Vec<SocketAddr>, UpstreamError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !allow_private && is_blocked_ip(ip) {
            return Err(UpstreamError::BlockedIp);
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let resolved = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, resolver.resolve(host, port))
        .await
        .map_err(|_| UpstreamError::Connect(anyhow!("DNS resolution timed out")))?
        .map_err(|e| UpstreamError::Connect(anyhow!("DNS resolution failed: {e}")))?;
    if resolved.is_empty() {
        return Err(UpstreamError::Connect(anyhow!("no addresses resolved")));
    }
    if !allow_private && resolved.iter().any(|addr| is_blocked_ip(addr.ip())) {
        return Err(UpstreamError::BlockedIp);
    }
    Ok(resolved)
}

async fn connect_direct(
    host: &str,
    port: u16,
    allow_private: bool,
    resolver: &dyn HostResolver,
) -> std::result::Result<RawStream, UpstreamError> {
    let addrs = resolve_checked_addrs(host, port, allow_private, resolver).await?;
    let mut last_err = None;
    for addr in addrs {
        match tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(RawStream::Tcp(stream));
            }
            Ok(Err(e)) => last_err = Some(anyhow!("{e}")),
            Err(_) => last_err = Some(anyhow!("connect timed out")),
        }
    }
    Err(UpstreamError::Connect(last_err.unwrap_or_else(|| anyhow!("could not connect"))))
}

async fn connect_proxy_socket(proxy_host: &str, proxy_port: u16, tls: bool) -> Result<RawStream> {
    let tcp = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect((proxy_host, proxy_port)))
        .await
        .context("upstream proxy connect timed out")??;
    let _ = tcp.set_nodelay(true);
    if !tls {
        return Ok(RawStream::Tcp(tcp));
    }
    let cfg = Arc::new(shared_tls_config()?);
    let server_name = rustls_pki_types::ServerName::try_from(proxy_host.to_owned())
        .map_err(|_| anyhow!("invalid upstream proxy server name"))?;
    let connector = tokio_rustls::TlsConnector::from(cfg);
    let tls_stream = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, connector.connect(server_name, tcp))
        .await
        .context("upstream proxy TLS handshake timed out")??;
    Ok(RawStream::Tls(Box::new(tls_stream)))
}

async fn connect_tcp_or_socks(
    target_host: &str,
    target_port: u16,
    allow_private: bool,
    upstream: Option<&UpstreamProxy>,
    resolver: &dyn HostResolver,
) -> std::result::Result<RawStream, UpstreamError> {
    let Some(UpstreamProxy::Socks5 { host: phost, port: pport, remote_dns, username, password }) = upstream else {
        return connect_direct(target_host, target_port, allow_private, resolver).await;
    };
    let resolved_ip = if *remote_dns {
        None
    } else {
        let addrs = resolve_checked_addrs(target_host, target_port, allow_private, resolver).await?;
        Some(addrs[0].ip())
    };
    let stream =
        connect_socks5(phost, *pport, target_host, target_port, resolved_ip, username.as_deref(), password.as_deref())
            .await
            .map_err(UpstreamError::Connect)?;
    Ok(RawStream::Tcp(stream))
}

async fn connect_socks5(
    proxy_host: &str,
    proxy_port: u16,
    target_host: &str,
    target_port: u16,
    resolved_ip: Option<IpAddr>,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<TcpStream> {
    let mut tcp = tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, TcpStream::connect((proxy_host, proxy_port)))
        .await
        .context("SOCKS5 proxy connect timed out")??;
    let _ = tcp.set_nodelay(true);

    let has_auth = username.is_some();
    if has_auth {
        tcp.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        tcp.write_all(&[0x05, 0x01, 0x00]).await?;
    }
    let mut greet = [0u8; 2];
    tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, tcp.read_exact(&mut greet))
        .await
        .context("SOCKS5 greeting timed out")??;
    if greet[0] != 0x05 {
        bail!("invalid SOCKS5 version");
    }
    match greet[1] {
        0x00 => {}
        0x02 => {
            let u = username.unwrap_or_default().as_bytes();
            let p = password.unwrap_or_default().as_bytes();
            if u.len() > 255 || p.len() > 255 {
                bail!("SOCKS5 credentials exceed 255 bytes");
            }
            let mut auth = Vec::with_capacity(3 + u.len() + p.len());
            auth.push(0x01);
            auth.push(u.len() as u8);
            auth.extend_from_slice(u);
            auth.push(p.len() as u8);
            auth.extend_from_slice(p);
            tcp.write_all(&auth).await?;
            let mut auth_resp = [0u8; 2];
            tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, tcp.read_exact(&mut auth_resp))
                .await
                .context("SOCKS5 auth timed out")??;
            if auth_resp[1] != 0x00 {
                bail!("SOCKS5 authentication rejected");
            }
        }
        _ => bail!("SOCKS5 proxy requires unsupported auth method"),
    }

    let mut req = vec![0x05, 0x01, 0x00];
    match resolved_ip {
        Some(IpAddr::V4(v4)) => {
            req.push(0x01);
            req.extend_from_slice(&v4.octets());
        }
        Some(IpAddr::V6(v6)) => {
            req.push(0x04);
            req.extend_from_slice(&v6.octets());
        }
        None => {
            let hb = target_host.as_bytes();
            if hb.is_empty() || hb.len() > 255 {
                bail!("SOCKS5 domain name length invalid");
            }
            req.push(0x03);
            req.push(hb.len() as u8);
            req.extend_from_slice(hb);
        }
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    tcp.write_all(&req).await?;

    let mut head = [0u8; 4];
    tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, tcp.read_exact(&mut head))
        .await
        .context("SOCKS5 reply timed out")??;
    if head[0] != 0x05 || head[1] != 0x00 {
        bail!("SOCKS5 connect failed (code {})", head[1]);
    }
    let skip_len: usize = match head[3] {
        0x01 => 4 + 2,
        0x04 => 16 + 2,
        0x03 => {
            let mut dlen = [0u8; 1];
            tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, tcp.read_exact(&mut dlen)).await??;
            dlen[0] as usize + 2
        }
        _ => bail!("SOCKS5 reply has invalid address type"),
    };
    let mut skip = vec![0u8; skip_len];
    tokio::time::timeout(UPSTREAM_CONNECT_TIMEOUT, tcp.read_exact(&mut skip)).await??;
    Ok(tcp)
}

#[cfg(test)]
mod tests {
    use tokio::net::TcpListener;

    use super::*;

    struct FixedResolver(Vec<SocketAddr>);

    impl HostResolver for FixedResolver {
        fn resolve<'a>(&'a self, _host: &'a str, _port: u16) -> ResolveFuture<'a> {
            let addrs = self.0.clone();
            Box::pin(async move { Ok(addrs) })
        }
    }

    #[tokio::test]
    async fn http_connect_tunnel_sends_host_basic_auth_and_preserves_early_bytes() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let (raw, end) = read_connect_head(&mut sock, MAX_HEAD_BYTES, Duration::from_secs(2)).await.unwrap();
            let text = String::from_utf8(raw[..end].to_vec()).unwrap();
            assert!(text.starts_with("CONNECT hooks.icebow.dev:443 HTTP/1.1\r\n"), "{text}");
            let expected = format!("Proxy-Authorization: {}\r\n", format_basic_auth("user", "pass!"));
            assert!(text.contains(&expected), "{text}");
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nOK").await.unwrap();
        });

        let settings = ProxySettings {
            mode: ProxyMode::Custom,
            url: format!("http://user:pass%21@127.0.0.1:{}", addr.port()),
            no_proxy: String::new(),
        };
        let mut stream = connect_tunnel("hooks.icebow.dev", 443, true, true, &settings, None).await.ok().unwrap();
        let mut reply = [0u8; 2];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(&reply, b"OK");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http_connect_tunnel_rejects_non_2xx() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 256];
            let _ = sock.read(&mut buf).await;
            sock.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n").await.unwrap();
        });

        let settings = ProxySettings {
            mode: ProxyMode::Custom,
            url: format!("http://127.0.0.1:{}", addr.port()),
            no_proxy: String::new(),
        };
        let Err(UpstreamError::Connect(err)) =
            connect_tunnel("hooks.icebow.dev", 443, true, true, &settings, None).await
        else {
            panic!("expected CONNECT refusal");
        };
        assert!(err.to_string().contains("407"), "{err:#}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn direct_and_socks5_block_private_ips_when_disallowed_and_respect_no_proxy() {
        let private = FixedResolver(vec![SocketAddr::from(([127, 0, 0, 1], 443))]);
        let none = ProxySettings { mode: ProxyMode::None, url: String::new(), no_proxy: String::new() };
        assert!(matches!(
            connect_tunnel("private.example", 443, false, true, &none, Some(&private)).await,
            Err(UpstreamError::BlockedIp)
        ));

        let socks = ProxySettings {
            mode: ProxyMode::Custom,
            url: "socks5://127.0.0.1:1080".into(),
            no_proxy: "bypass.example".into(),
        };
        assert!(matches!(
            connect_tunnel("private.example", 443, false, true, &socks, Some(&private)).await,
            Err(UpstreamError::BlockedIp)
        ));
        assert!(resolve_upstream_proxy(&socks, true, "bypass.example").is_none());
        assert!(resolve_upstream_proxy(&socks, true, "127.0.0.1").is_none());
        assert!(resolve_upstream_proxy(&socks, true, "hooks.icebow.dev").is_some());
    }

    #[tokio::test]
    async fn socks5h_with_credentials_completes_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut greet = [0u8; 4];
            sock.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [0x05, 0x02, 0x00, 0x02]);
            sock.write_all(&[0x05, 0x02]).await.unwrap();

            let mut head = [0u8; 2];
            sock.read_exact(&mut head).await.unwrap();
            assert_eq!(head[0], 0x01);
            let mut user = vec![0u8; head[1] as usize];
            sock.read_exact(&mut user).await.unwrap();
            let mut plen = [0u8; 1];
            sock.read_exact(&mut plen).await.unwrap();
            let mut pass = vec![0u8; plen[0] as usize];
            sock.read_exact(&mut pass).await.unwrap();
            assert_eq!((user.as_slice(), pass.as_slice()), (b"alice".as_slice(), b"s!cret".as_slice()));
            sock.write_all(&[0x01, 0x00]).await.unwrap();

            let mut req_head = [0u8; 5];
            sock.read_exact(&mut req_head).await.unwrap();
            assert_eq!(&req_head[..4], &[0x05, 0x01, 0x00, 0x03]);
            let mut domain = vec![0u8; req_head[4] as usize];
            sock.read_exact(&mut domain).await.unwrap();
            let mut port = [0u8; 2];
            sock.read_exact(&mut port).await.unwrap();
            assert_eq!(domain, b"hooks.icebow.dev");
            assert_eq!(u16::from_be_bytes(port), 443);
            sock.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0]).await.unwrap();
            sock.write_all(b"HI").await.unwrap();
        });

        let settings = ProxySettings {
            mode: ProxyMode::Custom,
            url: format!("socks5h://alice:s%21cret@127.0.0.1:{}", addr.port()),
            no_proxy: String::new(),
        };
        let mut stream = connect_tunnel("hooks.icebow.dev", 443, true, true, &settings, None).await.ok().unwrap();
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"HI");
        server.await.unwrap();
    }
}
