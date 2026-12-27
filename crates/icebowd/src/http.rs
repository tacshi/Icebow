//! Shared TLS + proxy-aware `reqwest::Client` factory for `icebowd`.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::Result;
use icebow_proto::{ProxyMode, ProxySettings};

fn shared_tls_config() -> Result<rustls::ClientConfig> {
    static TLS: OnceLock<rustls::ClientConfig> = OnceLock::new();
    if let Some(cfg) = TLS.get() {
        return Ok(cfg.clone());
    }
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let tls = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TLS.get_or_init(|| tls).clone())
}

/// Updates the process-wide `icebow_link` proxy unless this host is running in an isolated test bench.
pub(crate) fn sync_process_proxy(previous: Option<&ProxySettings>, next: ProxySettings) -> bool {
    if crate::current_host_overrides().is_some_and(|o| o.isolate_process_proxy) {
        return previous.is_some_and(|prev| *prev != next);
    }
    icebow_link::set_proxy(next)
}

/// Builds a `reqwest::Client` configured with `ring` + `webpki-roots` and the currently active
/// host proxy settings.
pub(crate) fn client(timeout: Duration) -> Result<reqwest::Client> {
    client_for(&icebow_link::proxy(), timeout)
}

/// Returns true if `ip` is a loopback, private, link-local, carrier-grade NAT, or otherwise
/// non-public address that outbound SSRF guards must reject.
pub(crate) fn is_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

/// Builds a `reqwest::Client` with automatic HTTP redirects disabled and optional pre-validated
/// DNS addresses pinned (`resolve_to_addrs`) so SSRF checks cannot be bypassed by DNS rebinding.
pub(crate) fn client_no_redirect_pinned(
    timeout: Duration,
    pinned: Option<(&str, &[std::net::SocketAddr])>,
) -> Result<reqwest::Client> {
    let mut builder = client_builder_for(&icebow_link::proxy(), timeout)?.redirect(reqwest::redirect::Policy::none());
    if let Some((host, addrs)) = pinned {
        builder = builder.resolve_to_addrs(host, addrs);
    }
    Ok(builder.build()?)
}

/// Applies the host's active proxy environment variables to a `tokio::process::Command`.
pub(crate) fn apply_proxy_env(cmd: &mut tokio::process::Command) {
    let env = icebow_link::active_subprocess_env();
    for key in &env.remove {
        cmd.env_remove(key);
    }
    for (key, value) in &env.set {
        cmd.env(key, value);
    }
}

/// Applies the host's active proxy settings to a `curl` command, also passing `--noproxy '*'` when
/// `No proxy` is selected so `~/.curlrc` proxy settings are bypassed.
pub(crate) fn apply_curl_proxy(cmd: &mut tokio::process::Command) {
    let env = icebow_link::active_subprocess_env();
    for key in &env.remove {
        cmd.env_remove(key);
    }
    for (key, value) in &env.set {
        cmd.env(key, value);
    }
    if env.mode == ProxyMode::None {
        cmd.args(["--noproxy", "*"]);
    }
}

/// Builds a `reqwest::Client` configured with `ring` + `webpki-roots` and explicit `proxy`.
pub(crate) fn client_for(proxy: &ProxySettings, timeout: Duration) -> Result<reqwest::Client> {
    Ok(client_builder_for(proxy, timeout)?.build()?)
}

fn client_builder_for(proxy: &ProxySettings, timeout: Duration) -> Result<reqwest::ClientBuilder> {
    let tls = shared_tls_config()?;
    let mut builder = reqwest::Client::builder().tls_backend_preconfigured(tls).timeout(timeout).no_proxy();
    match proxy.mode {
        ProxyMode::None => {}
        ProxyMode::System => {
            let sys = icebow_link::detect_system_proxy();
            if !sys.is_empty() {
                let no_proxy = icebow_link::merge_no_proxy_with_loopback(sys.no_proxy.as_deref());
                let filter = reqwest::NoProxy::from_string(&no_proxy);
                if let Some(http) = sys.http
                    && let Ok(rule) = reqwest::Proxy::http(&http)
                {
                    builder = builder.proxy(rule.no_proxy(filter.clone()));
                }
                if let Some(https) = sys.https
                    && let Ok(rule) = reqwest::Proxy::https(&https)
                {
                    builder = builder.proxy(rule.no_proxy(filter.clone()));
                }
                if let Some(all) = sys.all
                    && let Ok(rule) = reqwest::Proxy::all(&all)
                {
                    builder = builder.proxy(rule.no_proxy(filter));
                }
            }
        }
        ProxyMode::Custom => {
            if let Ok(url) = ProxySettings::validate_url(&proxy.url) {
                let no_proxy = icebow_link::merge_no_proxy_with_loopback(Some(&proxy.no_proxy));
                let filter = reqwest::NoProxy::from_string(&no_proxy);
                builder = builder.proxy(reqwest::Proxy::all(&url)?.no_proxy(filter));
            }
        }
    }
    Ok(builder)
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[tokio::test]
    async fn custom_http_proxy_routes_requests_and_respects_no_proxy_and_none_mode() {
        // Fake HTTP proxy that records the request line and responds 200 OK.
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let proxy_addr = listener.local_addr().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let line = String::from_utf8_lossy(&buf[..n]).lines().next().unwrap_or("").to_owned();
                    let _ = tx.send(line);
                    let _ =
                        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                });
            }
        });

        let custom = ProxySettings {
            mode: ProxyMode::Custom,
            url: format!("http://{proxy_addr}"),
            no_proxy: "bypassed.invalid".into(),
        };
        let proxied = client_for(&custom, Duration::from_secs(5)).unwrap();
        let body = proxied.get("http://example.invalid/ping").send().await.unwrap().text().await.unwrap();
        assert_eq!(body, "ok");
        let captured = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await.unwrap().unwrap();
        assert!(captured.starts_with("GET http://example.invalid/ping"), "unexpected proxy request: {captured}");

        // Direct loopback server must bypass custom proxy automatically.
        let direct_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let direct_addr = direct_listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = direct_listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let _ =
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndirect").await;
            }
        });
        let loopback = proxied.get(format!("http://{direct_addr}/local")).send().await.unwrap().text().await.unwrap();
        assert_eq!(loopback, "direct");
        assert!(rx.try_recv().is_err(), "loopback must not go through proxy");

        // No proxy mode must ignore the custom proxy URL.
        let none = ProxySettings { mode: ProxyMode::None, ..custom };
        let direct_client = client_for(&none, Duration::from_secs(5)).unwrap();
        assert!(direct_client.get("http://example.invalid/ping").send().await.is_err());
        assert!(rx.try_recv().is_err(), "No proxy mode must never contact the custom proxy");
    }
}
