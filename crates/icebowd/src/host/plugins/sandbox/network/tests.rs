#[cfg(unix)]
use std::path::PathBuf;
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use base64::Engine as _;
use icebow_proto::{ProxyMode, ProxySettings};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[cfg(unix)]
use super::proxy::ProxyEndpoint;
use super::{
    policy::{Decision, DenyReason, NetworkPermission, RequestKind, ServerRule, SharedNetworkPolicy},
    proxy::{HostResolver, MAX_HEADER_BYTES, PluginProxy, ProxyOptions, ResolveFuture},
};
use crate::{
    host::plugins::{
        manifest::{MANIFEST_FILE, PluginManifest},
        sandbox::{SandboxPaths, SandboxPolicy, build_linux_bwrap_args, build_macos_sbpl},
    },
    http::is_blocked_ip,
};

fn no_upstream_proxy() -> Arc<dyn Fn() -> ProxySettings + Send + Sync> {
    Arc::new(|| ProxySettings { mode: ProxyMode::None, url: String::new(), no_proxy: String::new() })
}

fn basic_auth(token: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(format!("icebow:{token}"));
    format!("Basic {encoded}")
}

struct SequenceResolver {
    calls: Arc<AtomicUsize>,
    responses: Mutex<Vec<Vec<SocketAddr>>>,
}

impl SequenceResolver {
    fn new(responses: Vec<Vec<SocketAddr>>) -> (Arc<Self>, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (Arc::new(Self { calls: calls.clone(), responses: Mutex::new(responses) }), calls)
    }
}

impl HostResolver for SequenceResolver {
    fn resolve<'a>(&'a self, _host: &'a str, port: u16) -> ResolveFuture<'a> {
        let idx = self.calls.fetch_add(1, Ordering::SeqCst);
        let guard = self.responses.lock().unwrap();
        let addrs = guard
            .get(idx)
            .or_else(|| guard.last())
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|sa| SocketAddr::new(sa.ip(), if sa.port() == 0 { port } else { sa.port() }))
            .collect();
        Box::pin(async move { Ok(addrs) })
    }
}

async fn send_proxy_raw(port: u16, request: &[u8]) -> (TcpStream, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
            .await
            .expect("proxy response timed out")
            .unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    (stream, text)
}

#[test]
fn manifest_network_validation_accepts_valid_rules_and_rejects_bad_entries() {
    let tmp = std::env::temp_dir().join(format!("icebow-net-manifest-val-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let load = |network: Value, extra_config: Value| {
        let manifest = json!({
            "id": "net-val",
            "name": "Net Val",
            "version": "0.1.0",
            "tier": "subprocess",
            "runtime": { "command": ["node", "server.mjs"] },
            "permissions": { "network": network },
            "config": extra_config,
        });
        std::fs::write(tmp.join(MANIFEST_FILE), manifest.to_string()).unwrap();
        PluginManifest::load(&tmp).map(|m| m.permissions.network).map_err(|e| format!("{e:#}"))
    };

    let cfg = json!([
        { "key": "site_url", "label": "Site URL", "kind": "string" },
        { "key": "enabled_flag", "label": "Flag", "kind": "boolean" }
    ]);

    assert_eq!(load(json!(false), cfg.clone()).unwrap(), NetworkPermission::Blocked);
    assert_eq!(load(json!([]), cfg.clone()).unwrap(), NetworkPermission::Blocked);
    assert_eq!(load(json!(true), cfg.clone()).unwrap(), NetworkPermission::Unrestricted);
    assert_eq!(load(json!(["*"]), cfg.clone()).unwrap(), NetworkPermission::Unrestricted);

    let named = load(
        json!(["API.Linear.App", "api.example.com:8443", "*.Slack.com", "*.cdn.example.com:9443", "config:site_url"]),
        cfg.clone(),
    )
    .unwrap();
    assert_eq!(
        named.rules(),
        &[
            ServerRule::Exact { host: "api.linear.app".into(), port: 443 },
            ServerRule::Exact { host: "api.example.com".into(), port: 8443 },
            ServerRule::Wildcard { suffix: "slack.com".into(), port: 443 },
            ServerRule::Wildcard { suffix: "cdn.example.com".into(), port: 9443 },
            ServerRule::Config { key: "site_url".into() },
        ]
    );

    for (bad, needle) in [
        (json!(["1.2.3.4"]), "raw IP"),
        (json!(["127.0.0.1"]), "raw IP"),
        (json!(["0177.0.0.1"]), "raw IP"),
        (json!(["127.1"]), "raw IP"),
        (json!(["[::1]"]), "raw IP"),
        (json!(["::1"]), "raw IP"),
        (json!(["localhost"]), "localhost"),
        (json!(["sub.localhost"]), "localhost"),
        (json!(["intranet"]), "at least two labels"),
        (json!(["*.com"]), "at least two labels"),
        (json!(["a.*.example.com"]), "leading `*.`"),
        (json!(["https://api.linear.app"]), "without a scheme"),
        (json!(["api.linear.app/v1"]), "without a scheme"),
        (json!(["user@api.linear.app"]), "credentials"),
        (json!(["api.linear.app:0"]), "port 0"),
        (json!(["api.linear.app:99999"]), "invalid port"),
        (json!(["*", "api.linear.app"]), "cannot be combined"),
        (json!(["api.linear.app", "API.LINEAR.APP"]), "duplicate"),
        (json!(["config:"]), "must name a setting key"),
        (json!(["config:site_url:443"]), "not a `:port` suffix"),
        (json!(["config:missing"]), "not declared in `config`"),
        (json!(["config:enabled_flag"]), "kind: \"string\""),
    ] {
        let err = load(bad.clone(), cfg.clone()).unwrap_err();
        assert!(err.contains(needle), "expected `{needle}` for {bad}, got: {err}");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn policy_decisions_enforce_wildcard_apex_ports_raw_ips_and_config_targets() {
    let rules = vec![
        ServerRule::parse("api.linear.app").unwrap(),
        ServerRule::parse("custom.example.com:8443").unwrap(),
        ServerRule::parse("*.slack.com").unwrap(),
        ServerRule::parse("config:server_url").unwrap(),
    ];
    let only_set = vec![ServerRule::parse("config:server_url").unwrap()];
    for (address, further) in [
        ("http://127.0.0.1:8000/v1", false),
        ("http://localhost:8000", false),
        ("http://192.168.1.4:8000", true),
        ("https://api.example.com/v1", true),
        ("", true),
    ] {
        let set = BTreeMap::from([("server_url".to_owned(), json!(address))]);
        assert_eq!(SharedNetworkPolicy::new(only_set.clone(), &set).reaches_further(), further, "{address}");
        assert!(SharedNetworkPolicy::new(rules.clone(), &set).reaches_further(), "it names other servers too");
    }
    let policy = SharedNetworkPolicy::new(rules, &BTreeMap::new());

    assert_eq!(policy.decide(RequestKind::Connect, "API.LINEAR.APP", 443), Decision::Allow { allow_private: false });
    assert_eq!(policy.decide(RequestKind::Connect, "api.linear.app", 8443), Decision::Deny(DenyReason::WrongPort));
    assert_eq!(
        policy.decide(RequestKind::PlainHttp, "api.linear.app", 443),
        Decision::Deny(DenyReason::PlainHttpNotAllowed)
    );
    assert_eq!(
        policy.decide(RequestKind::Connect, "custom.example.com", 8443),
        Decision::Allow { allow_private: false }
    );
    assert_eq!(policy.decide(RequestKind::Connect, "custom.example.com", 443), Decision::Deny(DenyReason::WrongPort));

    // Wildcard matches subdomains, excludes apex and lookalikes.
    assert_eq!(
        policy.decide(RequestKind::Connect, "wss-primary.slack.com", 443),
        Decision::Allow { allow_private: false }
    );
    assert_eq!(policy.decide(RequestKind::Connect, "a.b.slack.com", 443), Decision::Allow { allow_private: false });
    assert_eq!(policy.decide(RequestKind::Connect, "slack.com", 443), Decision::Deny(DenyReason::ServerNotListed));
    assert_eq!(policy.decide(RequestKind::Connect, "evilslack.com", 443), Decision::Deny(DenyReason::ServerNotListed));

    // Raw IP refused while config is empty.
    assert_eq!(policy.decide(RequestKind::Connect, "127.0.0.1", 8080), Decision::Deny(DenyReason::RawIpNotAllowed));
    assert_eq!(policy.decide(RequestKind::Connect, "1.1.1.1", 443), Decision::Deny(DenyReason::RawIpNotAllowed));

    // Setting config:server_url to http://127.0.0.1:8080/v1 permits both CONNECT and PlainHttp on that exact host+port.
    let mut cfg = BTreeMap::new();
    cfg.insert("server_url".into(), json!("http://127.0.0.1:8080/v1/audio"));
    policy.refresh(&cfg);
    assert_eq!(policy.decide(RequestKind::Connect, "127.0.0.1", 8080), Decision::Allow { allow_private: true });
    assert_eq!(policy.decide(RequestKind::PlainHttp, "127.0.0.1", 8080), Decision::Allow { allow_private: true });
    assert_eq!(policy.decide(RequestKind::PlainHttp, "127.0.0.1", 8081), Decision::Deny(DenyReason::WrongPort));

    // Changing to https://[::1]:9443 permits CONNECT on ::1:9443 and refuses PlainHttp and old port.
    cfg.insert("server_url".into(), json!("https://[::1]:9443/api"));
    policy.refresh(&cfg);
    assert_eq!(policy.decide(RequestKind::Connect, "127.0.0.1", 8080), Decision::Deny(DenyReason::RawIpNotAllowed));
    assert_eq!(policy.decide(RequestKind::Connect, "::1", 9443), Decision::Allow { allow_private: true });
    assert_eq!(policy.decide(RequestKind::PlainHttp, "::1", 9443), Decision::Deny(DenyReason::PlainHttpNotAllowed));

    // Clearing config revokes access immediately.
    cfg.insert("server_url".into(), json!(""));
    policy.refresh(&cfg);
    assert_eq!(policy.decide(RequestKind::Connect, "::1", 9443), Decision::Deny(DenyReason::RawIpNotAllowed));
}

#[test]
fn is_blocked_ip_blocks_private_loopback_link_local_cgnat_and_ipv6_encoded_ipv4() {
    let blocked: &[IpAddr] = &[
        IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0)),
        IpAddr::V4(Ipv4Addr::new(0, 1, 2, 3)),
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(224, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(240, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(255, 255, 255, 255)),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        "::ffff:127.0.0.1".parse().unwrap(),
        "::ffff:10.0.0.1".parse().unwrap(),
        "::ffff:169.254.169.254".parse().unwrap(),
        "::127.0.0.1".parse().unwrap(),
        "::ffff:0:127.0.0.1".parse().unwrap(),
        "64:ff9b::127.0.0.1".parse().unwrap(),
        "64:ff9b:1::1".parse().unwrap(),
        "2002:7f00:0001::1".parse().unwrap(),
        "fc00::1".parse().unwrap(),
        "fd12:3456::1".parse().unwrap(),
        "fe80::1".parse().unwrap(),
        "fec0::1".parse().unwrap(),
        "2001:db8::1".parse().unwrap(),
        "100::1".parse().unwrap(),
        "ff02::1".parse().unwrap(),
    ];
    for ip in blocked {
        assert!(is_blocked_ip(*ip), "expected {ip} to be blocked");
    }

    let allowed: &[IpAddr] = &[
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)),
        "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap(),
    ];
    for ip in allowed {
        assert!(!is_blocked_ip(*ip), "expected public IP {ip} to be allowed");
    }
}

#[tokio::test]
async fn proxy_enforces_credentials_isolation_refusals_and_sanitized_logging() {
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let logs_obs = logs.clone();
    let observer = Arc::new(move |line: &str| {
        logs_obs.lock().unwrap().push(line.to_owned());
    });

    let rules_a = vec![ServerRule::parse("api.linear.app").unwrap()];
    let policy_a = SharedNetworkPolicy::new(rules_a, &BTreeMap::new());
    let (resolver, _) = SequenceResolver::new(vec![]);
    let proxy_a =
        PluginProxy::start_tcp_with("plugin-a", policy_a, resolver.clone(), no_upstream_proxy(), Some(observer), 16)
            .await
            .unwrap();
    let port_a = proxy_a.endpoint().tcp_port().unwrap();
    let token_a = proxy_a.endpoint().token().to_owned();

    // Second plugin has its own proxy & token; plugin B cannot use plugin A's proxy.
    let policy_b = SharedNetworkPolicy::new(vec![ServerRule::parse("api.notion.com").unwrap()], &BTreeMap::new());
    let proxy_b =
        PluginProxy::start_tcp_with("plugin-b", policy_b, resolver, no_upstream_proxy(), None, 16).await.unwrap();
    let token_b = proxy_b.endpoint().token().to_owned();
    assert_ne!(token_a, token_b);

    // 1. Missing Proxy-Authorization -> 407.
    let (_, r_noauth) =
        send_proxy_raw(port_a, b"CONNECT api.linear.app:443 HTTP/1.1\r\nHost: api.linear.app:443\r\n\r\n").await;
    assert!(r_noauth.starts_with("HTTP/1.1 407"), "{r_noauth}");

    // 2. Plugin B's credentials against Plugin A's proxy -> 407.
    let req_wrong = format!(
        "CONNECT api.linear.app:443 HTTP/1.1\r\nHost: api.linear.app:443\r\nProxy-Authorization: {}\r\n\r\n",
        basic_auth(&token_b)
    );
    let (_, r_wrong) = send_proxy_raw(port_a, req_wrong.as_bytes()).await;
    assert!(r_wrong.starts_with("HTTP/1.1 407"), "{r_wrong}");

    // 3. Unlisted host, wrong port, raw IP, and plain HTTP -> all 403.
    let auth_a = basic_auth(&token_a);
    for (req, expected_target) in [
        (
            format!(
                "CONNECT evil.example:443 HTTP/1.1\r\nHost: evil.example:443\r\nProxy-Authorization: {auth_a}\r\nAuthorization: Bearer SUPER_SECRET_TOKEN\r\n\r\n"
            ),
            "evil.example:443",
        ),
        (
            format!(
                "CONNECT api.linear.app:8443 HTTP/1.1\r\nHost: api.linear.app:8443\r\nProxy-Authorization: {auth_a}\r\n\r\n"
            ),
            "api.linear.app:8443",
        ),
        (
            format!("CONNECT 1.1.1.1:443 HTTP/1.1\r\nHost: 1.1.1.1:443\r\nProxy-Authorization: {auth_a}\r\n\r\n"),
            "1.1.1.1:443",
        ),
        (
            format!(
                "GET http://api.linear.app/secret/path?api_key=LEAKED_KEY HTTP/1.1\r\nHost: api.linear.app\r\nProxy-Authorization: {auth_a}\r\n\r\n"
            ),
            "api.linear.app:80",
        ),
    ] {
        let (_, resp) = send_proxy_raw(port_a, req.as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 403"), "expected 403 for {expected_target}: {resp}");
    }

    // Verify refusal log lines name plugin + host:port and NEVER include credentials, tokens, paths, or queries.
    let recorded = logs.lock().unwrap().clone();
    assert!(recorded.iter().any(|l| l.contains("plugin-a") && l.contains("evil.example:443")), "{recorded:?}");
    assert!(recorded.iter().any(|l| l.contains("plugin-a") && l.contains("api.linear.app:8443")), "{recorded:?}");
    assert!(recorded.iter().any(|l| l.contains("plugin-a") && l.contains("1.1.1.1:443")), "{recorded:?}");
    assert!(recorded.iter().any(|l| l.contains("plugin-a") && l.contains("api.linear.app:80")), "{recorded:?}");
    for line in &recorded {
        assert!(!line.contains(&token_a), "proxy token must never be logged: {line}");
        assert!(!line.contains(&token_b), "other proxy token must never be logged: {line}");
        assert!(!line.contains("SUPER_SECRET_TOKEN"), "auth header must never be logged: {line}");
        assert!(!line.contains("LEAKED_KEY"), "query string must never be logged: {line}");
        assert!(!line.contains("/secret/path"), "request path must never be logged: {line}");
    }

    proxy_a.shutdown();
    proxy_b.shutdown();
}

#[tokio::test]
async fn proxy_blocks_dns_resolving_to_private_and_ipv4_mapped_ipv6_and_pins_resolved_addr() {
    // Trap server on loopback: static rule resolving to 127.0.0.1 or ::ffff:127.0.0.1 must NEVER hit it.
    let trap = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let trap_port = trap.local_addr().unwrap().port();
    let trap_hits = Arc::new(AtomicUsize::new(0));
    let trap_hits_srv = trap_hits.clone();
    let trap_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = trap.accept().await {
            trap_hits_srv.fetch_add(1, Ordering::SeqCst);
            let _ = s.write_all(b"TRAP").await;
        }
    });

    let rules = vec![ServerRule::parse(&format!("rebind.example:{trap_port}")).unwrap()];
    let policy = SharedNetworkPolicy::new(rules, &BTreeMap::new());
    let (resolver, calls) = SequenceResolver::new(vec![
        vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), trap_port)],
        vec![SocketAddr::new("::ffff:127.0.0.1".parse().unwrap(), trap_port)],
        vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)), trap_port)],
    ]);
    let proxy =
        PluginProxy::start_tcp_with("rebind-test", policy, resolver, no_upstream_proxy(), None, 16).await.unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = basic_auth(proxy.endpoint().token());

    for attempt in 0..3 {
        let req = format!(
            "CONNECT rebind.example:{trap_port} HTTP/1.1\r\nHost: rebind.example:{trap_port}\r\nProxy-Authorization: {auth}\r\n\r\n"
        );
        let (_, resp) = send_proxy_raw(port, req.as_bytes()).await;
        assert!(resp.starts_with("HTTP/1.1 403"), "attempt {attempt}: {resp}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(trap_hits.load(Ordering::SeqCst), 0, "private DNS answers must never be dialed");
    proxy.shutdown();

    // DNS pinning test: a config domain resolves once to echo_a on lookup #1; lookup #2 would
    // point to trap_b, proving the proxy dials the exact checked SocketAddr without re-resolving.
    let echo_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_a_port = echo_a.local_addr().unwrap().port();
    let echo_a_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = echo_a.accept().await {
            let mut b = [0u8; 16];
            let n = s.read(&mut b).await.unwrap_or(0);
            let _ = s.write_all(&b[..n]).await;
        }
    });

    let mut cfg = BTreeMap::new();
    cfg.insert("endpoint".into(), json!(format!("https://pinned.local:{echo_a_port}")));
    let pinned_policy = SharedNetworkPolicy::new(vec![ServerRule::parse("config:endpoint").unwrap()], &cfg);
    let (pin_resolver, pin_calls) = SequenceResolver::new(vec![
        vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), echo_a_port)],
        vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), trap_port)],
    ]);
    let pin_proxy = PluginProxy::start_tcp_with("pin-test", pinned_policy, pin_resolver, no_upstream_proxy(), None, 16)
        .await
        .unwrap();
    let pin_port = pin_proxy.endpoint().tcp_port().unwrap();
    let pin_auth = basic_auth(pin_proxy.endpoint().token());

    let req = format!(
        "CONNECT pinned.local:{echo_a_port} HTTP/1.1\r\nHost: pinned.local:{echo_a_port}\r\nProxy-Authorization: {pin_auth}\r\n\r\n"
    );
    let (mut stream, resp) = send_proxy_raw(pin_port, req.as_bytes()).await;
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
    stream.write_all(b"PINNED").await.unwrap();
    let mut back = [0u8; 6];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"PINNED");
    assert_eq!(pin_calls.load(Ordering::SeqCst), 1, "proxy must resolve once and pin the checked address");
    assert_eq!(trap_hits.load(Ordering::SeqCst), 0);

    pin_proxy.shutdown();
    echo_a_task.abort();
    trap_task.abort();
}

#[tokio::test]
async fn proxy_config_target_refreshes_live_allows_http_only_for_http_config_and_strips_proxy_auth() {
    async fn start_header_echo(tag: &'static str) -> (u16, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_srv = seen.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                seen_srv.lock().unwrap().push(req);
                let resp =
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{tag}", tag.len());
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        (port, seen, task)
    }

    let (port1, seen1, task1) = start_header_echo("SRV1").await;
    let (port2, seen2, task2) = start_header_echo("SRV2").await;

    let policy = SharedNetworkPolicy::new(vec![ServerRule::parse("config:address").unwrap()], &BTreeMap::new());
    let proxy = PluginProxy::start_tcp("cfg-live", policy.clone()).await.unwrap();
    let proxy_port = proxy.endpoint().tcp_port().unwrap();
    let auth = basic_auth(proxy.endpoint().token());

    // 1. Empty config refuses everything.
    let req1 = format!(
        "GET http://127.0.0.1:{port1}/v1/hello HTTP/1.1\r\nHost: 127.0.0.1:{port1}\r\nProxy-Authorization: {auth}\r\nX-Custom: ok\r\n\r\n"
    );
    let (_, r0) = send_proxy_raw(proxy_port, req1.as_bytes()).await;
    assert!(r0.starts_with("HTTP/1.1 403"), "{r0}");

    // 2. Configure http://127.0.0.1:<port1>: plain HTTP AND CONNECT succeed, Proxy-Authorization stripped!
    let mut cfg = BTreeMap::new();
    cfg.insert("address".into(), json!(format!("http://127.0.0.1:{port1}/v1")));
    policy.refresh(&cfg);

    let (mut s1, head1) = send_proxy_raw(proxy_port, req1.as_bytes()).await;
    let mut rest1 = String::new();
    let _ = s1.read_to_string(&mut rest1).await;
    let full1 = format!("{head1}{rest1}");
    assert!(full1.starts_with("HTTP/1.1 200") && full1.ends_with("SRV1"), "{full1}");
    let forwarded = seen1.lock().unwrap().last().cloned().unwrap();
    assert!(forwarded.starts_with("GET /v1/hello HTTP/1.1"), "{forwarded}");
    assert!(
        !forwarded.to_ascii_lowercase().contains("proxy-authorization"),
        "Proxy-Authorization must be stripped before reaching upstream: {forwarded}"
    );
    assert!(forwarded.contains("X-Custom: ok"), "{forwarded}");

    // CONNECT also works for http:// config (Node 24 undici sends CONNECT for http://).
    let conn1 =
        format!("CONNECT 127.0.0.1:{port1} HTTP/1.1\r\nHost: 127.0.0.1:{port1}\r\nProxy-Authorization: {auth}\r\n\r\n");
    let (_, r_conn1) = send_proxy_raw(proxy_port, conn1.as_bytes()).await;
    assert!(r_conn1.starts_with("HTTP/1.1 200"), "{r_conn1}");

    // 3. Reconfigure to http://127.0.0.1:<port2>: port1 refused, port2 succeeds.
    cfg.insert("address".into(), json!(format!("http://127.0.0.1:{port2}")));
    policy.refresh(&cfg);
    let (_, r_old) = send_proxy_raw(proxy_port, req1.as_bytes()).await;
    assert!(r_old.starts_with("HTTP/1.1 403"), "{r_old}");
    let req2 = format!(
        "GET http://127.0.0.1:{port2}/ping HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nProxy-Authorization: {auth}\r\n\r\n"
    );
    let (mut s2, head2) = send_proxy_raw(proxy_port, req2.as_bytes()).await;
    let mut rest2 = String::new();
    let _ = s2.read_to_string(&mut rest2).await;
    let full2 = format!("{head2}{rest2}");
    assert!(full2.starts_with("HTTP/1.1 200") && full2.ends_with("SRV2"), "{full2}");
    assert!(!seen2.lock().unwrap().is_empty());

    // 4. Switch to https://127.0.0.1:<port2>: plain HTTP refused, CONNECT allowed.
    cfg.insert("address".into(), json!(format!("https://127.0.0.1:{port2}")));
    policy.refresh(&cfg);
    let (_, r_http_denied) = send_proxy_raw(proxy_port, req2.as_bytes()).await;
    assert!(r_http_denied.starts_with("HTTP/1.1 403"), "{r_http_denied}");
    let conn2 =
        format!("CONNECT 127.0.0.1:{port2} HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nProxy-Authorization: {auth}\r\n\r\n");
    let (_, r_https_conn) = send_proxy_raw(proxy_port, conn2.as_bytes()).await;
    assert!(r_https_conn.starts_with("HTTP/1.1 200"), "{r_https_conn}");

    // 5. Clear config: refused again.
    cfg.insert("address".into(), json!(""));
    policy.refresh(&cfg);
    let (_, r_cleared) = send_proxy_raw(proxy_port, conn2.as_bytes()).await;
    assert!(r_cleared.starts_with("HTTP/1.1 403"), "{r_cleared}");

    proxy.shutdown();
    task1.abort();
    task2.abort();
}

#[tokio::test]
async fn proxy_follows_icebow_custom_http_and_socks5_proxy_and_respects_no_proxy() {
    // 1. Custom HTTP upstream proxy with credentials.
    let up_http = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_http_port = up_http.local_addr().unwrap().port();
    let up_seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let up_seen_srv = up_seen.clone();
    let up_http_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = up_http.accept().await {
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            up_seen_srv.lock().unwrap().push(head);
            let _ = s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await;
            let mut payload = [0u8; 16];
            if let Ok(m) = s.read(&mut payload).await {
                let _ = s.write_all(&payload[..m]).await;
            }
        }
    });

    let rules = vec![ServerRule::parse("api.linear.app").unwrap()];
    let policy = SharedNetworkPolicy::new(rules, &BTreeMap::new());
    let (resolver, _) = SequenceResolver::new(vec![]);
    let http_settings = Arc::new(move || ProxySettings {
        mode: ProxyMode::Custom,
        url: format!("http://alice:s3cr3t@127.0.0.1:{up_http_port}"),
        no_proxy: String::new(),
    });
    let proxy = PluginProxy::start_tcp_with("up-http", policy.clone(), resolver.clone(), http_settings, None, 16)
        .await
        .unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = basic_auth(proxy.endpoint().token());
    let req = format!(
        "CONNECT api.linear.app:443 HTTP/1.1\r\nHost: api.linear.app:443\r\nProxy-Authorization: {auth}\r\n\r\n"
    );
    let (mut tunnel, resp) = send_proxy_raw(port, req.as_bytes()).await;
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");
    tunnel.write_all(b"HELLO").await.unwrap();
    let mut got = [0u8; 5];
    tunnel.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"HELLO");
    let seen_req = up_seen.lock().unwrap().first().cloned().unwrap();
    assert!(seen_req.starts_with("CONNECT api.linear.app:443 HTTP/1.1"), "{seen_req}");
    let expected_up_auth = base64::engine::general_purpose::STANDARD.encode("alice:s3cr3t");
    assert!(seen_req.contains(&format!("Proxy-Authorization: Basic {expected_up_auth}")), "{seen_req}");
    proxy.shutdown();
    up_http_task.abort();

    // 2. Custom SOCKS5h upstream proxy.
    let up_socks = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_socks_port = up_socks.local_addr().unwrap().port();
    let socks_target = Arc::new(Mutex::new(String::new()));
    let socks_target_srv = socks_target.clone();
    let up_socks_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = up_socks.accept().await {
            // Greeting: VER=5, NMETHODS=1, METHOD=0
            let mut g = [0u8; 3];
            s.read_exact(&mut g).await.unwrap();
            assert_eq!(g[0], 5);
            s.write_all(&[5, 0]).await.unwrap();
            // Request: VER=5, CMD=1, RSV=0, ATYP=3 (domain)
            let mut hdr = [0u8; 5];
            s.read_exact(&mut hdr).await.unwrap();
            assert_eq!(&hdr[..4], &[5, 1, 0, 3]);
            let dlen = hdr[4] as usize;
            let mut rest = vec![0u8; dlen + 2];
            s.read_exact(&mut rest).await.unwrap();
            let domain = String::from_utf8_lossy(&rest[..dlen]).into_owned();
            let port = u16::from_be_bytes([rest[dlen], rest[dlen + 1]]);
            *socks_target_srv.lock().unwrap() = format!("{domain}:{port}");
            // Reply success
            s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            let mut payload = [0u8; 5];
            if s.read_exact(&mut payload).await.is_ok() {
                let _ = s.write_all(&payload).await;
            }
        }
    });

    let socks_settings = Arc::new(move || ProxySettings {
        mode: ProxyMode::Custom,
        url: format!("socks5h://127.0.0.1:{up_socks_port}"),
        no_proxy: String::new(),
    });
    let socks_proxy =
        PluginProxy::start_tcp_with("up-socks", policy, resolver, socks_settings, None, 16).await.unwrap();
    let sp = socks_proxy.endpoint().tcp_port().unwrap();
    let sa = basic_auth(socks_proxy.endpoint().token());
    let req_s =
        format!("CONNECT api.linear.app:443 HTTP/1.1\r\nHost: api.linear.app:443\r\nProxy-Authorization: {sa}\r\n\r\n");
    let (mut st, sresp) = send_proxy_raw(sp, req_s.as_bytes()).await;
    assert!(sresp.starts_with("HTTP/1.1 200"), "{sresp}");
    st.write_all(b"SOCKS").await.unwrap();
    let mut sgot = [0u8; 5];
    st.read_exact(&mut sgot).await.unwrap();
    assert_eq!(&sgot, b"SOCKS");
    assert_eq!(socks_target.lock().unwrap().as_str(), "api.linear.app:443");
    socks_proxy.shutdown();
    up_socks_task.abort();

    // 3. NO_PROXY bypasses custom proxy and connects directly.
    let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let direct_port = direct.local_addr().unwrap().port();
    let direct_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = direct.accept().await {
            let mut b = [0u8; 6];
            if s.read_exact(&mut b).await.is_ok() {
                let _ = s.write_all(&b).await;
            }
        }
    });
    let mut bypass_cfg = BTreeMap::new();
    bypass_cfg.insert("ep".into(), json!(format!("https://bypass.corp:{direct_port}")));
    let bypass_policy = SharedNetworkPolicy::new(vec![ServerRule::parse("config:ep").unwrap()], &bypass_cfg);
    let (bypass_res, _) =
        SequenceResolver::new(vec![vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), direct_port)]]);
    let bypass_settings = Arc::new(|| ProxySettings {
        mode: ProxyMode::Custom,
        url: "http://127.0.0.1:1".into(), // unreachable if used
        no_proxy: ".corp".into(),
    });
    let bypass_proxy =
        PluginProxy::start_tcp_with("up-bypass", bypass_policy, bypass_res, bypass_settings, None, 16).await.unwrap();
    let bp = bypass_proxy.endpoint().tcp_port().unwrap();
    let ba = basic_auth(bypass_proxy.endpoint().token());
    let req_b = format!(
        "CONNECT bypass.corp:{direct_port} HTTP/1.1\r\nHost: bypass.corp:{direct_port}\r\nProxy-Authorization: {ba}\r\n\r\n"
    );
    let (mut bt, bresp) = send_proxy_raw(bp, req_b.as_bytes()).await;
    assert!(bresp.starts_with("HTTP/1.1 200"), "{bresp}");
    bt.write_all(b"DIRECT").await.unwrap();
    let mut bgot = [0u8; 6];
    bt.read_exact(&mut bgot).await.unwrap();
    assert_eq!(&bgot, b"DIRECT");
    bypass_proxy.shutdown();
    direct_task.abort();
}

#[tokio::test]
async fn proxy_enforces_header_size_header_count_concurrency_limits_and_immediate_shutdown() {
    let hold_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hold_port = hold_listener.local_addr().unwrap().port();
    let hold_task = tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok((s, _)) = hold_listener.accept().await {
            kept.push(s);
        }
    });

    let mut cfg = BTreeMap::new();
    cfg.insert("ep".into(), json!(format!("https://127.0.0.1:{hold_port}")));
    let policy = SharedNetworkPolicy::new(vec![ServerRule::parse("config:ep").unwrap()], &cfg);
    let proxy = PluginProxy::start_tcp_with(
        "limits",
        policy,
        SequenceResolver::new(vec![]).0,
        no_upstream_proxy(),
        None,
        2, // tight concurrency cap for deterministic testing
    )
    .await
    .unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = basic_auth(proxy.endpoint().token());

    // 1. Oversized header (> 16 KiB) -> 431.
    let big = format!(
        "CONNECT 127.0.0.1:{hold_port} HTTP/1.1\r\nHost: 127.0.0.1:{hold_port}\r\nProxy-Authorization: {auth}\r\nX-Pad: {}\r\n\r\n",
        "a".repeat(MAX_HEADER_BYTES + 128)
    );
    let (_, r_big) = send_proxy_raw(port, big.as_bytes()).await;
    assert!(r_big.starts_with("HTTP/1.1 431"), "{r_big}");

    // 2. Too many headers (> 64) -> 431.
    let mut many = format!(
        "CONNECT 127.0.0.1:{hold_port} HTTP/1.1\r\nHost: 127.0.0.1:{hold_port}\r\nProxy-Authorization: {auth}\r\n"
    );
    for i in 0..70 {
        many.push_str(&format!("X-H-{i}: v\r\n"));
    }
    many.push_str("\r\n");
    let (_, r_many) = send_proxy_raw(port, many.as_bytes()).await;
    assert!(r_many.starts_with("HTTP/1.1 431"), "{r_many}");

    // 3. Concurrency cap (max_conns = 2): 2 open tunnels succeed, 3rd gets 503.
    let conn_req = format!(
        "CONNECT 127.0.0.1:{hold_port} HTTP/1.1\r\nHost: 127.0.0.1:{hold_port}\r\nProxy-Authorization: {auth}\r\n\r\n"
    );
    let (mut t1, r1) = send_proxy_raw(port, conn_req.as_bytes()).await;
    assert!(r1.starts_with("HTTP/1.1 200"), "{r1}");
    let (_t2, r2) = send_proxy_raw(port, conn_req.as_bytes()).await;
    assert!(r2.starts_with("HTTP/1.1 200"), "{r2}");
    let (_, r3) = send_proxy_raw(port, conn_req.as_bytes()).await;
    assert!(r3.starts_with("HTTP/1.1 503"), "expected 503 past cap, got: {r3}");

    // 4. Shutdown immediately closes active tunnels and listener.
    proxy.shutdown();
    let mut buf = [0u8; 8];
    let closed = tokio::time::timeout(Duration::from_secs(2), t1.read(&mut buf)).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)), "open tunnel must close on proxy shutdown: {closed:?}");
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err(), "listener must be closed after shutdown");
    hold_task.abort();
}

#[test]
fn linux_bwrap_args_and_macos_sbpl_isolate_network_and_fail_closed_without_proxy() {
    let tmp = std::env::temp_dir().join(format!("icebow-sbx-named-args-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let plugin_dir = home.join("plugins/demo");
    let data_dir = home.join("plugins/data/demo");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    let paths = SandboxPaths { icebow_home: &home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let named = NetworkPermission::Named(vec![ServerRule::parse("api.linear.app").unwrap()]);
    let perms = SandboxPolicy { network: &named, filesystem: "none" };

    // Fail-closed when proxy is missing on both macOS and Linux.
    assert!(build_macos_sbpl(perms, &paths, None, None).is_err());
    assert!(build_macos_sbpl(perms, &paths, None, Some(0)).is_err());
    assert!(build_linux_bwrap_args("demo", "node", &["server.mjs".into()], perms, &paths, None, &[], None).is_err());

    // macOS SBPL allows only localhost:<port>, denies lsopen, and denies all mach-lookup except libinfo.
    let sbpl = build_macos_sbpl(perms, &paths, None, Some(45678)).unwrap();
    assert!(sbpl.contains("(deny network*)"), "{sbpl}");
    assert!(sbpl.contains("(deny lsopen)"), "{sbpl}");
    assert!(sbpl.contains("(deny mach-lookup)\n"), "{sbpl}");
    assert!(sbpl.contains("(allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))"), "{sbpl}");
    assert!(sbpl.contains("(allow network-outbound (remote tcp4 \"localhost:45678\"))"), "{sbpl}");

    // Linux bwrap args unshare net, bind Unix proxy socket + forwarder binary, and wrap invocation.
    #[cfg(unix)]
    {
        let sock = tmp.join("proxy.sock");
        let fwd = tmp.join("icebowd-bin");
        let endpoint =
            ProxyEndpoint::Unix { socket_path: sock.clone(), token: "tok".into(), forwarder_exe: fwd.clone() };
        let bwrap =
            build_linux_bwrap_args("demo", "node", &["server.mjs".into()], perms, &paths, None, &[], Some(&endpoint))
                .unwrap();
        assert!(bwrap.contains(&"--unshare-net".to_owned()), "{bwrap:?}");
        assert!(!bwrap.contains(&"/run/systemd/resolve".to_owned()), "{bwrap:?}");
        assert!(
            bwrap
                .windows(3)
                .any(|w| w[0] == "--bind" && w[1] == sock.to_string_lossy() && w[2] == "/tmp/.icebow-proxy.sock")
        );
        assert!(
            bwrap
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == fwd.to_string_lossy() && w[2] == "/tmp/.icebow-proxy-fwd")
        );
        let sep = bwrap.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            &bwrap[sep + 1..],
            &["/tmp/.icebow-proxy-fwd", "plugin-proxy-forward", "/tmp/.icebow-proxy.sock", "--", "node", "server.mjs"]
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(unix)]
#[tokio::test]
async fn unix_forwarder_relays_through_unix_proxy_strips_token_and_preserves_exit_code() {
    use super::forwarder::run_forwarder_async;

    let allowed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let allowed_port = allowed.local_addr().unwrap().port();
    let allowed_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = allowed.accept().await {
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nFORWARDED").await;
        }
    });

    let blocked = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let blocked_port = blocked.local_addr().unwrap().port();
    let blocked_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = blocked.accept().await {
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nNOPE").await;
        }
    });

    let mut cfg = BTreeMap::new();
    cfg.insert("address".into(), json!(format!("http://127.0.0.1:{allowed_port}")));
    let policy = SharedNetworkPolicy::new(vec![ServerRule::parse("config:address").unwrap()], &cfg);
    let proxy = PluginProxy::start_unix("fwd-test", policy, PathBuf::from("/bin/true")).await.unwrap();
    let ProxyEndpoint::Unix { socket_path, token, .. } = proxy.endpoint().clone() else {
        panic!("expected unix endpoint");
    };

    let tmp = std::env::temp_dir().join(format!("icebow-fwd-script-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let script = tmp.join("check.mjs");
    std::fs::write(
        &script,
        format!(
            r#"if ('ICEBOW_PROXY_TOKEN' in process.env) {{ console.error('token leaked'); process.exit(10); }}
if (process.env.NO_PROXY || process.env.no_proxy) {{ console.error('NO_PROXY set'); process.exit(11); }}
if (process.env.NODE_USE_ENV_PROXY !== '1') {{ console.error('NODE_USE_ENV_PROXY missing'); process.exit(12); }}
const ok = await fetch('http://127.0.0.1:{allowed_port}/hi');
if (ok.status !== 200 || (await ok.text()) !== 'FORWARDED') {{ console.error('allowed failed'); process.exit(13); }}
let blockedOk = false;
try {{
  const bad = await fetch('http://127.0.0.1:{blocked_port}/hi');
  blockedOk = bad.status === 200;
}} catch {{}}
if (blockedOk) {{ console.error('blocked unexpectedly succeeded'); process.exit(14); }}
process.exit(42);
"#
        ),
    )
    .unwrap();

    let code =
        run_forwarder_async(&socket_path, "node", &[script.to_string_lossy().into_owned()], &token).await.unwrap();
    assert_eq!(code, 42, "forwarder must relay allowed requests, deny unlisted ones, and propagate child exit code");

    proxy.shutdown();
    assert!(!socket_path.exists(), "Unix proxy socket must be cleaned up on shutdown");
    allowed_task.abort();
    blocked_task.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_seatbelt_enforces_named_servers_proxy_only_and_blocks_dnssd_for_named_and_blocked() {
    let tmp = std::env::temp_dir().join(format!("icebow-macos-named-sbx-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("icebow-home");
    let plugin_dir = home.join("plugins/named-live");
    let data_dir = home.join("plugins/data/named-live");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();

    // Two local HTTP servers: `ok` is in config:address, `other` is not.
    let ok_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ok_port = ok_listener.local_addr().unwrap().port();
    let ok_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = ok_listener.accept().await {
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nSEATBELT").await;
        }
    });

    let other_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other_port = other_listener.local_addr().unwrap().port();
    let other_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = other_listener.accept().await {
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nOTHER").await;
        }
    });

    let rules = vec![ServerRule::parse("config:address").unwrap()];
    let mut cfg = BTreeMap::new();
    cfg.insert("address".into(), json!(format!("http://127.0.0.1:{ok_port}")));
    let policy = SharedNetworkPolicy::new(rules.clone(), &cfg);
    let proxy = PluginProxy::start_tcp("named-live", policy).await.unwrap();
    let proxy_port = proxy.endpoint().tcp_port().unwrap();
    let proxy_url = ProxyEndpoint::proxy_url_for_port(proxy_port, proxy.endpoint().token());

    let probe = plugin_dir.join("probe.mjs");
    std::fs::write(
        &probe,
        format!(
            r#"import net from 'node:net';
import dgram from 'node:dgram';
import dns from 'node:dns';

const out = {{}};
try {{
  const r = await fetch('http://127.0.0.1:{ok_port}/ok');
  out.proxyAllowed = `${{r.status}}:${{await r.text()}}`;
}} catch (e) {{
  out.proxyAllowed = `ERR:${{e.message}}`;
}}
try {{
  const r = await fetch('http://127.0.0.1:{other_port}/nope');
  out.proxyBlocked = `STATUS:${{r.status}}`;
}} catch (e) {{
  out.proxyBlocked = `ERR:${{e.code || e.message}}`;
}}

const tcp = (host, port) => new Promise((resolve) => {{
  const s = net.connect({{ host, port }});
  s.setTimeout(1500);
  s.on('connect', () => {{ s.destroy(); resolve('CONNECTED'); }});
  s.on('timeout', () => {{ s.destroy(); resolve('TIMEOUT'); }});
  s.on('error', (e) => resolve(e.code || e.message));
}});

out.directAllowed = await tcp('127.0.0.1', {ok_port});
out.directOther = await tcp('127.0.0.1', {other_port});
out.directOutside = await tcp('1.1.1.1', 443);

out.udp = await new Promise((resolve) => {{
  try {{
    const u = dgram.createSocket('udp4');
    u.on('error', (e) => {{ try {{ u.close(); }} catch {{}} resolve(e.code || e.message); }});
    u.send(Buffer.from('hi'), 53, '127.0.0.1', (e) => {{ try {{ u.close(); }} catch {{}} resolve(e ? (e.code || e.message) : 'SENT'); }});
  }} catch (e) {{
    resolve(e.code || e.message);
  }}
}});

out.listen = await new Promise((resolve) => {{
  const srv = net.createServer();
  srv.on('error', (e) => resolve(e.code || e.message));
  srv.listen(0, '127.0.0.1', () => {{ srv.close(); resolve('LISTENING'); }});
}});

out.dnsLookup = await new Promise((resolve) => {{
  dns.lookup('example.com', (e) => resolve(e ? (e.code || e.message) : 'RESOLVED'));
}});

out.dnsResolve4 = await new Promise((resolve) => {{
  dns.resolve4('example.com', (e) => resolve(e ? (e.code || e.message) : 'RESOLVED'));
}});

process.stdout.write(JSON.stringify(out) + '\n');
"#
        ),
    )
    .unwrap();

    let paths = SandboxPaths { icebow_home: &home, plugin_dir: &plugin_dir, data_dir: &data_dir, workspace_roots: &[] };
    let named_perm = NetworkPermission::Named(rules);
    let named_profile =
        build_macos_sbpl(SandboxPolicy { network: &named_perm, filesystem: "none" }, &paths, None, Some(proxy_port))
            .unwrap();

    let output = tokio::process::Command::new("/usr/bin/sandbox-exec")
        .args(["-p", &named_profile, "node"])
        .arg(&probe)
        .env("HTTP_PROXY", &proxy_url)
        .env("HTTPS_PROXY", &proxy_url)
        .env("ALL_PROXY", &proxy_url)
        .env("NODE_USE_ENV_PROXY", "1")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "sandboxed probe failed: stdout=`{stdout}` stderr=`{stderr}`");
    let parsed: Value = serde_json::from_str(stdout.trim())
        .unwrap_or_else(|e| panic!("invalid probe JSON `{stdout}` (stderr: `{stderr}`): {e}"));

    assert_eq!(parsed["proxyAllowed"], "200:SEATBELT", "{parsed}");
    assert_ne!(parsed["proxyBlocked"], "STATUS:200", "{parsed}");
    assert_ne!(parsed["directAllowed"], "CONNECTED", "direct bypass to allowed port must fail: {parsed}");
    assert_ne!(parsed["directOther"], "CONNECTED", "direct bypass to other localhost port must fail: {parsed}");
    assert_ne!(parsed["directOutside"], "CONNECTED", "direct bypass to outside IP must fail: {parsed}");
    assert_ne!(parsed["udp"], "SENT", "UDP must be denied: {parsed}");
    assert_ne!(parsed["listen"], "LISTENING", "listening must be denied: {parsed}");
    assert_ne!(parsed["dnsLookup"], "RESOLVED", "DNS lookup must be denied: {parsed}");
    assert_ne!(parsed["dnsResolve4"], "RESOLVED", "DNS resolve4 must be denied: {parsed}");

    // Verify `com.apple.dnssd.service` is refused for BOTH `Named` and `Blocked` (`"network": false`)!
    // `dns-sd -G v4 example.com` opens Mach IPC directly to `com.apple.dnssd.service` and fails immediately
    // with DNSServiceError when Seatbelt denies that mach-lookup.
    let blocked_profile = build_macos_sbpl(
        SandboxPolicy { network: &NetworkPermission::Blocked, filesystem: "none" },
        &paths,
        None,
        None,
    )
    .unwrap();
    for (label, profile) in [("named", &named_profile), ("blocked", &blocked_profile)] {
        let res = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", profile, "/usr/bin/dns-sd", "-G", "v4", "example.com"])
                .output(),
        )
        .await
        .unwrap_or_else(|_| panic!("dns-sd timed out instead of being refused immediately under {label}"))
        .unwrap();
        assert!(
            !res.status.success(),
            "dns-sd (com.apple.dnssd.service) must fail under {label}: stdout={} stderr={}",
            String::from_utf8_lossy(&res.stdout),
            String::from_utf8_lossy(&res.stderr)
        );
    }

    proxy.shutdown();
    ok_task.abort();
    other_task.abort();
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn policy_rejects_percent_encoded_and_non_ascii_hostnames() {
    let policy = SharedNetworkPolicy::new(vec![ServerRule::parse("*.slack.com").unwrap()], &BTreeMap::new());
    for bad in [
        "evil.example%2f.slack.com",
        "evil%0d%0a.slack.com",
        "evil%20.slack.com",
        "évil.slack.com",
        "evil@foo.slack.com",
        "-bad.slack.com",
        "bad-.slack.com",
        "bad$host.slack.com",
    ] {
        assert_eq!(
            policy.decide(RequestKind::Connect, bad, 443),
            Decision::Deny(DenyReason::InvalidTarget),
            "malformed hostname `{bad}` must be rejected"
        );
    }
    assert_eq!(policy.decide(RequestKind::Connect, "_dmarc.slack.com", 443), Decision::Allow { allow_private: false });
}

/// An upstream HTTP proxy that serves multiple requests per connection until `Connection: close`
/// and honors `101 Switching Protocols` when the request path is `/upgrade-ok`.
async fn mock_upstream_keepalive_proxy() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut held = Vec::new();
                let mut part = [0u8; 4096];
                loop {
                    while let Some(end) = held.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&held[..end]).into_owned();
                        let first_line = head.lines().next().unwrap_or_default().to_owned();
                        let lower = head.to_ascii_lowercase();
                        let body_len = lower
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        let is_chunked =
                            lower.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked"));
                        if !is_chunked && held.len() < end + 4 + body_len {
                            break;
                        }
                        held.drain(..end + 4);
                        if is_chunked {
                            if let Some(chunk_end) = held.windows(5).position(|w| w == b"0\r\n\r\n") {
                                held.drain(..chunk_end + 5);
                            } else {
                                held.clear();
                            }
                        } else {
                            held.drain(..body_len);
                        }
                        seen.lock().unwrap().push(first_line.clone());
                        if first_line.contains("/upgrade-ok") {
                            let _ = stream
                                .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
                                .await;
                            // Echo upgraded frames back to prove genuine 101 tunnels still work.
                            if !held.is_empty() {
                                let _ = stream.write_all(&held).await;
                                held.clear();
                            }
                            while let Ok(n) = stream.read(&mut part).await {
                                if n == 0 {
                                    return;
                                }
                                let _ = stream.write_all(&part[..n]).await;
                            }
                            return;
                        }
                        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
                        if lower.contains("\r\nconnection: close") {
                            return;
                        }
                    }
                    match stream.read(&mut part).await {
                        Ok(n) if n > 0 => held.extend_from_slice(&part[..n]),
                        _ => return,
                    }
                }
            });
        }
    });
    (port, asked)
}

#[tokio::test]
async fn plugin_cannot_smuggle_second_request_to_upstream_proxy() {
    let (company, asked) = mock_upstream_keepalive_proxy().await;
    let policy = SharedNetworkPolicy::new(
        vec![ServerRule::parse("config:server_url").unwrap()],
        &BTreeMap::from([("server_url".to_owned(), json!("http://speech.example:8080"))]),
    );
    let settings = Arc::new(move || ProxySettings {
        mode: ProxyMode::Custom,
        url: format!("http://127.0.0.1:{company}"),
        no_proxy: String::new(),
    });
    let proxy = PluginProxy::start_tcp_with("smuggle", policy, SequenceResolver::new(vec![]).0, settings, None, 16)
        .await
        .unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = format!("Proxy-Authorization: {}\r\n", basic_auth(proxy.endpoint().token()));
    let smuggled = "CONNECT not-listed.example:443 HTTP/1.1\r\nHost: not-listed.example:443\r\n\r\n";

    // 1. Upgrade rejected with 200 OK, followed by a second request on the same socket.
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://speech.example:8080/ HTTP/1.1\r\nHost: speech.example:8080\r\nUpgrade: websocket\r\n{auth}\r\n"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut ans = [0u8; 1024];
        let n = tokio::time::timeout(Duration::from_secs(3), plugin.read(&mut ans)).await.unwrap().unwrap();
        assert!(
            ans[..n].starts_with(b"HTTP/1.1 200"),
            "listed server must answer: {:?}",
            String::from_utf8_lossy(&ans[..n])
        );
        let _ = plugin.write_all(smuggled.as_bytes()).await;
    }

    // 2. Pipelined Upgrade + smuggled CONNECT in a single write.
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://speech.example:8080/ HTTP/1.1\r\nHost: speech.example:8080\r\nUpgrade: websocket\r\n{auth}\r\n{smuggled}"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut ans = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), plugin.read_to_end(&mut ans)).await;
        assert!(
            ans.starts_with(b"HTTP/1.1 200"),
            "pipelined upgrade first answer: {:?}",
            String::from_utf8_lossy(&ans)
        );
    }

    // 3. Pipelined plain GET + smuggled CONNECT (no Upgrade header).
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://speech.example:8080/plain HTTP/1.1\r\nHost: speech.example:8080\r\n{auth}\r\n{smuggled}"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut ans = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), plugin.read_to_end(&mut ans)).await;
        assert!(ans.starts_with(b"HTTP/1.1 200"), "pipelined GET first answer: {:?}", String::from_utf8_lossy(&ans));
    }

    // 4. Pipelined Content-Length POST + smuggled CONNECT after exact body.
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST http://speech.example:8080/post HTTP/1.1\r\nHost: speech.example:8080\r\nContent-Length: 4\r\n{auth}\r\ndata{smuggled}"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut ans = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), plugin.read_to_end(&mut ans)).await;
        assert!(ans.starts_with(b"HTTP/1.1 200"), "pipelined POST first answer: {:?}", String::from_utf8_lossy(&ans));
    }

    // 5. Pipelined chunked POST + smuggled CONNECT after terminating chunk.
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST http://speech.example:8080/chunked HTTP/1.1\r\nHost: speech.example:8080\r\nTransfer-Encoding: chunked\r\n{auth}\r\n4\r\ndata\r\n0\r\n\r\n{smuggled}"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut ans = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), plugin.read_to_end(&mut ans)).await;
        assert!(ans.starts_with(b"HTTP/1.1 200"), "pipelined chunked POST answer: {:?}", String::from_utf8_lossy(&ans));
    }

    // 6. Genuine 101 Switching Protocols upgrade still transitions cleanly into a tunnel.
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://speech.example:8080/upgrade-ok HTTP/1.1\r\nHost: speech.example:8080\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{auth}\r\n"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut head = [0u8; 512];
        let n = tokio::time::timeout(Duration::from_secs(3), plugin.read(&mut head)).await.unwrap().unwrap();
        assert!(
            head[..n].starts_with(b"HTTP/1.1 101"),
            "genuine upgrade must return 101: {:?}",
            String::from_utf8_lossy(&head[..n])
        );
        plugin.write_all(b"ws-frame").await.unwrap();
        let mut echo = [0u8; 8];
        tokio::time::timeout(Duration::from_secs(3), plugin.read_exact(&mut echo)).await.unwrap().unwrap();
        assert_eq!(&echo, b"ws-frame");
    }

    // 7. What has a body, or is no GET, is no upgrade. A length that servers may read differently is refused.
    for (method, length, answer) in
        [("POST", "4", "HTTP/1.1 502"), ("GET", "4", "HTTP/1.1 502"), ("POST", "4\u{a0}", "HTTP/1.1 400")]
    {
        let mut plugin = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "{method} http://speech.example:8080/upgrade-ok HTTP/1.1\r\nHost: speech.example:8080\r\nUpgrade: websocket\r\nContent-Length: {length}\r\n{auth}\r\ndata{smuggled}"
        );
        plugin.write_all(req.as_bytes()).await.unwrap();
        let mut ans = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), plugin.read_to_end(&mut ans)).await;
        let ans = String::from_utf8_lossy(&ans);
        assert!(
            !ans.contains("101 Switching") && (ans.is_empty() || ans.starts_with(answer)),
            "{method} {length:?}: {ans}"
        );
    }

    tokio::time::sleep(Duration::from_millis(200)).await;
    let seen = asked.lock().unwrap().clone();
    assert!(
        !seen.iter().any(|line| line.contains("not-listed.example")),
        "smuggled request reached upstream proxy: {seen:?}"
    );
    proxy.shutdown();
}

#[tokio::test]
async fn removing_server_from_setting_closes_open_tunnels_while_keeping_still_allowed_tunnels_open() {
    let revoked_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let revoked_port = revoked_srv.local_addr().unwrap().port();
    let got_revoked = Arc::new(Mutex::new(Vec::new()));
    let kept_revoked = got_revoked.clone();
    let revoked_task = tokio::spawn(async move {
        let (mut stream, _) = revoked_srv.accept().await.unwrap();
        let mut part = [0u8; 256];
        while let Ok(n) = stream.read(&mut part).await {
            if n == 0 {
                return;
            }
            kept_revoked.lock().unwrap().extend_from_slice(&part[..n]);
        }
    });

    let kept_srv = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let kept_port = kept_srv.local_addr().unwrap().port();
    let kept_task = tokio::spawn(async move {
        let (mut stream, _) = kept_srv.accept().await.unwrap();
        let mut part = [0u8; 256];
        while let Ok(n) = stream.read(&mut part).await {
            if n == 0 {
                return;
            }
            let _ = stream.write_all(&part[..n]).await;
        }
    });

    let policy = SharedNetworkPolicy::new(
        vec![ServerRule::parse("config:server_url").unwrap(), ServerRule::parse("config:other_url").unwrap()],
        &BTreeMap::from([
            ("server_url".to_owned(), json!(format!("http://127.0.0.1:{revoked_port}"))),
            ("other_url".to_owned(), json!(format!("http://127.0.0.1:{kept_port}"))),
        ]),
    );
    let proxy = PluginProxy::start_tcp_with(
        "revoke",
        policy.clone(),
        SequenceResolver::new(vec![]).0,
        no_upstream_proxy(),
        None,
        16,
    )
    .await
    .unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = format!("Proxy-Authorization: {}\r\n", basic_auth(proxy.endpoint().token()));

    // Open one tunnel to `server_url` and another to `other_url`.
    let mut t_revoked = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    t_revoked.write_all(format!("CONNECT 127.0.0.1:{revoked_port} HTTP/1.1\r\n{auth}\r\n").as_bytes()).await.unwrap();
    let mut ans = [0u8; 256];
    let n = t_revoked.read(&mut ans).await.unwrap();
    assert!(ans[..n].starts_with(b"HTTP/1.1 200"));

    let mut t_kept = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    t_kept.write_all(format!("CONNECT 127.0.0.1:{kept_port} HTTP/1.1\r\n{auth}\r\n").as_bytes()).await.unwrap();
    let n = t_kept.read(&mut ans).await.unwrap();
    assert!(ans[..n].starts_with(b"HTTP/1.1 200"));

    // Clear `server_url` while keeping `other_url`.
    policy.refresh(&BTreeMap::from([
        ("server_url".to_owned(), json!("")),
        ("other_url".to_owned(), json!(format!("http://127.0.0.1:{kept_port}"))),
    ]));
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Revoked tunnel must already be closed and must not deliver new bytes.
    let _ = t_revoked.write_all(b"after").await;
    let mut probe = [0u8; 16];
    let closed = tokio::time::timeout(Duration::from_secs(2), t_revoked.read(&mut probe)).await.unwrap();
    assert!(matches!(closed, Ok(0) | Err(_)), "revoked tunnel must close: {closed:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(got_revoked.lock().unwrap().is_empty(), "sent to a server the setting no longer names");

    // Still-allowed tunnel must stay open and keep relaying data.
    t_kept.write_all(b"still-ok").await.unwrap();
    let mut echo = [0u8; 8];
    tokio::time::timeout(Duration::from_secs(2), t_kept.read_exact(&mut echo)).await.unwrap().unwrap();
    assert_eq!(&echo, b"still-ok");

    proxy.shutdown();
    revoked_task.abort();
    kept_task.abort();
}

#[test]
fn approval_and_update_name_config_default_server_and_warn_when_default_changes() {
    use crate::host::plugins::lifecycle::updates::compute_update_warnings;

    let of = |default: &str| -> PluginManifest {
        serde_json::from_value(json!({
            "id": "review",
            "name": "Review",
            "version": "0.1.0",
            "tier": "subprocess",
            "runtime": { "command": ["node", "server.mjs"] },
            "inject": ["speech"],
            "recognizers": [{ "id": "rec", "name": "Voice" }],
            "permissions": { "network": ["config:server_url"] },
            "config": [{ "key": "server_url", "label": "Server", "kind": "string", "default_value": default }]
        }))
        .unwrap()
    };
    let (before, after) = (of("https://good.example"), of("https://elsewhere.example"));
    let said = before.permissions.network.describe_servers(&before.config);
    assert!(said.contains("good.example"), "approval says only: {said}");
    let dictation = before.permissions.network.describe_dictation_reach(&before.config);
    assert!(dictation.contains("good.example"), "dictation line says only: {dictation}");
    let warned = compute_update_warnings(&before, &after, false).join("\n");
    assert!(warned.contains("elsewhere.example"), "update says only: {warned:?}");
    assert!(
        warned.contains("Could send what you dictate with Voice to: elsewhere.example"),
        "recognizer update must name new default server: {warned:?}"
    );
}

#[tokio::test]
async fn plain_http_allows_slow_upstream_releases_slot_on_client_hangup_and_preserves_early_101_bytes() {
    // 1. Slow server answers after 350ms, well past a 150ms client_head_timeout.
    let slow = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_port = slow.local_addr().unwrap().port();
    let slow_task = tokio::spawn(async move {
        let (mut s, _) = slow.accept().await.unwrap();
        let mut req = [0u8; 4096];
        let _ = s.read(&mut req).await;
        tokio::time::sleep(Duration::from_millis(350)).await;
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").await;
    });

    // 2. Hung server accepts and never responds; reports when connected and when proxy closes its side.
    let hung = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hung_port = hung.local_addr().unwrap().port();
    let (hung_accepted_tx, mut hung_accepted_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let (hung_closed_tx, mut hung_closed_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let hung_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = hung.accept().await {
            let _ = hung_accepted_tx.send(());
            let tx = hung_closed_tx.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
                let _ = tx.send(());
            });
        }
    });

    // 3. Delayed 101 Switching Protocols server that echoes whatever the client sent early.
    let ws = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = ws.local_addr().unwrap().port();
    let (ws_closed_tx, mut ws_closed_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let ws_task = tokio::spawn(async move {
        let (mut s, _) = ws.accept().await.unwrap();
        let mut head = Vec::new();
        let mut tmp = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = s.read(&mut tmp).await.unwrap();
            if n == 0 {
                return;
            }
            head.extend_from_slice(&tmp[..n]);
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = s
            .write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\nserver-hi:",
            )
            .await;
        while let Ok(n) = s.read(&mut tmp).await {
            if n == 0 {
                break;
            }
            let _ = s.write_all(&tmp[..n]).await;
        }
        let _ = ws_closed_tx.send(());
    });

    // 4. Fast healthy server to verify the single connection slot is freed immediately.
    let fast = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fast_port = fast.local_addr().unwrap().port();
    let fast_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = fast.accept().await {
            let mut req = [0u8; 1024];
            let _ = s.read(&mut req).await;
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nfast").await;
        }
    });

    let policy = SharedNetworkPolicy::new(
        vec![
            ServerRule::parse("config:slow").unwrap(),
            ServerRule::parse("config:hung").unwrap(),
            ServerRule::parse("config:ws").unwrap(),
            ServerRule::parse("config:fast").unwrap(),
        ],
        &BTreeMap::from([
            ("slow".to_owned(), json!(format!("http://127.0.0.1:{slow_port}"))),
            ("hung".to_owned(), json!(format!("http://127.0.0.1:{hung_port}"))),
            ("ws".to_owned(), json!(format!("http://127.0.0.1:{ws_port}"))),
            ("fast".to_owned(), json!(format!("http://127.0.0.1:{fast_port}"))),
        ]),
    );
    let proxy = PluginProxy::start_tcp_with_options(
        "slow-hangup",
        policy.clone(),
        ProxyOptions {
            resolver: SequenceResolver::new(vec![]).0,
            upstream_proxy: no_upstream_proxy(),
            on_refusal: None,
            max_conns: 1,
            client_head_timeout: Duration::from_millis(150),
        },
    )
    .await
    .unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = format!("Proxy-Authorization: {}\r\n", basic_auth(proxy.endpoint().token()));

    // (a) A client stalling on its own request head still times out with 408.
    {
        let mut silent = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), silent.read_to_end(&mut resp)).await.unwrap();
        assert!(
            resp.starts_with(b"HTTP/1.1 408"),
            "expected 408 on stalled client head: {:?}",
            String::from_utf8_lossy(&resp)
        );
    }

    // (b) A server taking longer than client_head_timeout still completes cleanly.
    {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST http://127.0.0.1:{slow_port}/ HTTP/1.1\r\nHost: 127.0.0.1:{slow_port}\r\nContent-Length: 2\r\n{auth}\r\nhi"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(3), client.read_to_end(&mut resp)).await.unwrap();
        assert!(resp.ends_with(b"hello"), "slow server response truncated: {:?}", String::from_utf8_lossy(&resp));
    }

    // (c) Client hanging up while awaiting a hung server closes upstream and frees the 1-of-1 slot.
    {
        let mut abandoned = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req =
            format!("GET http://127.0.0.1:{hung_port}/wait HTTP/1.1\r\nHost: 127.0.0.1:{hung_port}\r\n{auth}\r\n");
        abandoned.write_all(req.as_bytes()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), hung_accepted_rx.recv()).await.unwrap().unwrap();
        drop(abandoned);
        tokio::time::timeout(Duration::from_secs(2), hung_closed_rx.recv())
            .await
            .expect("upstream socket must close when client hangs up")
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        // Because max_conns is 1, a fresh request succeeding proves the permit was released.
        let mut ok_client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let ok_req = format!("GET http://127.0.0.1:{fast_port}/ HTTP/1.1\r\nHost: 127.0.0.1:{fast_port}\r\n{auth}\r\n");
        ok_client.write_all(ok_req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), ok_client.read_to_end(&mut resp)).await.unwrap();
        assert!(
            resp.ends_with(b"fast"),
            "slot must be free after client hang-up: {:?}",
            String::from_utf8_lossy(&resp)
        );
    }

    // (d) Early bytes sent by the client before `101 Switching Protocols` arrive intact in order.
    {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://127.0.0.1:{ws_port}/ws HTTP/1.1\r\nHost: 127.0.0.1:{ws_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n{auth}\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        client.write_all(b"early-msg").await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 256];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while !got.windows(b"server-hi:early-msg".len()).any(|w| w == b"server-hi:early-msg") {
            let n = tokio::time::timeout_at(deadline, client.read(&mut buf)).await.unwrap().unwrap();
            assert!(n > 0, "unexpected EOF before early 101 bytes echoed: {:?}", String::from_utf8_lossy(&got));
            got.extend_from_slice(&buf[..n]);
        }
        assert!(got.starts_with(b"HTTP/1.1 101"), "{:?}", String::from_utf8_lossy(&got));
    }
    tokio::time::timeout(Duration::from_secs(2), ws_closed_rx.recv()).await.unwrap().unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;

    // (e) Removing the hung server from settings aborts the waiting request and closes upstream.
    {
        let mut waiting = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req =
            format!("GET http://127.0.0.1:{hung_port}/wait2 HTTP/1.1\r\nHost: 127.0.0.1:{hung_port}\r\n{auth}\r\n");
        waiting.write_all(req.as_bytes()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), hung_accepted_rx.recv()).await.unwrap().unwrap();
        policy.refresh(&BTreeMap::from([("hung".to_owned(), json!(""))]));
        tokio::time::timeout(Duration::from_secs(2), hung_closed_rx.recv())
            .await
            .expect("upstream socket must close when setting revokes server")
            .unwrap();
        let mut probe = [0u8; 16];
        let closed = tokio::time::timeout(Duration::from_secs(2), waiting.read(&mut probe)).await.unwrap();
        assert!(matches!(closed, Ok(0) | Err(_)), "waiting client must be closed on setting change: {closed:?}");
    }

    proxy.shutdown();
    slow_task.abort();
    hung_task.abort();
    ws_task.abort();
    fast_task.abort();
}

/// Parses raw bytes sent to an upstream HTTP proxy accepting lone LF line endings (RFC 9112 §2.2)
/// and returns the first line of every request it reads.
fn parse_upstream_requests_lenient_lf(mut sent: Vec<u8>) -> Vec<String> {
    fn next_line(held: &mut Vec<u8>) -> Option<String> {
        let end = held.iter().position(|b| *b == b'\n')?;
        let line: Vec<u8> = held.drain(..=end).collect();
        Some(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_owned())
    }
    let mut found = Vec::new();
    while let Some(first) = next_line(&mut sent) {
        if first.is_empty() {
            continue;
        }
        found.push(first);
        let (mut chunked, mut close) = (false, false);
        while let Some(header) = next_line(&mut sent).filter(|l| !l.is_empty()) {
            let lower = header.to_ascii_lowercase();
            chunked |= lower.starts_with("transfer-encoding:");
            close |= lower == "connection: close";
        }
        if chunked {
            loop {
                let Some(size) = next_line(&mut sent) else { return found };
                let Ok(size) = usize::from_str_radix(size.split(';').next().unwrap_or_default().trim(), 16) else {
                    return found;
                };
                if size == 0 {
                    while next_line(&mut sent).is_some_and(|l| !l.is_empty()) {}
                    break;
                }
                sent.drain(..size.min(sent.len()));
                next_line(&mut sent);
            }
        }
        if close {
            return found;
        }
    }
    found
}

#[tokio::test]
async fn chunked_requests_reframe_chunks_drop_extensions_and_trailers_and_reject_bare_lf() {
    async fn capture_upstream_bytes(body: &str) -> Vec<u8> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let company = listener.local_addr().unwrap().port();
        let policy = SharedNetworkPolicy::new(
            vec![ServerRule::parse("config:server_url").unwrap()],
            &BTreeMap::from([("server_url".to_owned(), json!("http://speech.example:8080"))]),
        );
        let settings = Arc::new(move || ProxySettings {
            mode: ProxyMode::Custom,
            url: format!("http://127.0.0.1:{company}"),
            no_proxy: String::new(),
        });
        let proxy =
            PluginProxy::start_tcp_with("chunk-reframe", policy, SequenceResolver::new(vec![]).0, settings, None, 16)
                .await
                .unwrap();
        let auth = format!("Proxy-Authorization: {}\r\n", basic_auth(proxy.endpoint().token()));
        let mut plugin = TcpStream::connect(("127.0.0.1", proxy.endpoint().tcp_port().unwrap())).await.unwrap();
        let ask = format!(
            "POST http://speech.example:8080/ HTTP/1.1\r\nHost: speech.example:8080\r\nUpgrade: websocket\r\n\
             Transfer-Encoding: chunked\r\n{auth}\r\n{body}"
        );
        plugin.write_all(ask.as_bytes()).await.unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut sent = Vec::new();
        let mut part = [0u8; 4096];
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_millis(350), stream.read(&mut part)).await {
            if n == 0 {
                break;
            }
            sent.extend_from_slice(&part[..n]);
        }
        proxy.shutdown();
        sent
    }

    // 1. Trailer with lone LF smuggling a second request must never reach upstream.
    let trailer_sent = capture_upstream_bytes(
        "0\r\nx: y\n\nGET http://not-listed.example/?secret HTTP/1.1\nHost: not-listed.example\n\n\r\n\r\n",
    )
    .await;
    let trailer_reqs = parse_upstream_requests_lenient_lf(trailer_sent);
    assert!(
        !trailer_reqs.iter().any(|l| l.contains("not-listed")),
        "trailer smuggled second request: {trailer_reqs:?}"
    );

    // 2. Chunk extension with lone LF smuggling a second request must never reach upstream.
    let hidden = "0\r\n\r\nGET http://not-listed.example/?secret HTTP/1.1\r\nHost: not-listed.example\r\n\r\n";
    let n = hidden.len();
    let ext_sent = capture_upstream_bytes(&format!("{n:x};\n{}\r\n{hidden}\r\n0\r\n\r\n", "x".repeat(n))).await;
    let ext_reqs = parse_upstream_requests_lenient_lf(ext_sent);
    assert!(!ext_reqs.iter().any(|l| l.contains("not-listed")), "chunk extension smuggled request: {ext_reqs:?}");

    // 3. Bare CR inside a chunk-size line is refused as well.
    let cr_sent = capture_upstream_bytes("5;a\rb\r\nhello\r\n0\r\n\r\n").await;
    let cr_str = String::from_utf8_lossy(&cr_sent);
    assert!(!cr_str.contains("hello"), "bare CR chunk must be refused before forwarding data: {cr_str:?}");

    // 4. Valid chunk extension and valid CRLF trailers are stripped into clean proxy-generated framing.
    let valid_sent = capture_upstream_bytes("0005 ;ext=drop\r\nhello\r\n0\r\nX-Trailer: secret\r\n\r\n").await;
    let valid_str = String::from_utf8_lossy(&valid_sent);
    assert!(
        valid_str.ends_with("\r\n\r\n5\r\nhello\r\n0\r\n\r\n"),
        "chunk framing not rewritten cleanly: {valid_str:?}"
    );
    assert!(!valid_str.contains("ext=drop") && !valid_str.contains("X-Trailer"), "{valid_str:?}");
}

#[tokio::test]
async fn plain_http_rewrites_connection_strips_hop_by_hop_headers_closes_responses_and_handles_expect_100() {
    let seen_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_srv = seen_requests.clone();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_port = server.local_addr().unwrap().port();
    let srv_task = tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            let seen = seen_srv.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut head_end = None;
                let mut cl = 0usize;
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if head_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        head_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&raw[..pos]);
                        cl = head
                            .lines()
                            .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:")?.trim().parse().ok())
                            .unwrap_or(0);
                    }
                    if let Some(end) = head_end
                        && raw.len() >= end + cl
                    {
                        break;
                    }
                }
                seen.lock().unwrap().push(String::from_utf8_lossy(&raw).into_owned());
                let _ = s
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nKeep-Alive: timeout=30\r\n\
                          Proxy-Connection: keep-alive\r\nContent-Length: 2\r\n\r\nok",
                    )
                    .await;
            });
        }
    });

    let policy = SharedNetworkPolicy::new(
        vec![ServerRule::parse("config:ep").unwrap()],
        &BTreeMap::from([("ep".to_owned(), json!(format!("http://127.0.0.1:{server_port}")))]),
    );
    let proxy =
        PluginProxy::start_tcp_with("headers", policy, SequenceResolver::new(vec![]).0, no_upstream_proxy(), None, 16)
            .await
            .unwrap();
    let port = proxy.endpoint().tcp_port().unwrap();
    let auth = format!("Proxy-Authorization: {}\r\n", basic_auth(proxy.endpoint().token()));

    // 1. Naming Content-Length or Transfer-Encoding in Connection is rejected with 400.
    for bad_conn in ["Upgrade, Content-Length", "Upgrade, Transfer-Encoding", "Host"] {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST http://127.0.0.1:{server_port}/bad HTTP/1.1\r\nHost: 127.0.0.1:{server_port}\r\n\
             Upgrade: websocket\r\nConnection: {bad_conn}\r\nContent-Length: 2\r\n{auth}\r\nhi"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut resp)).await.unwrap();
        assert!(
            resp.starts_with(b"HTTP/1.1 400"),
            "Connection: {bad_conn} must be 400: {:?}",
            String::from_utf8_lossy(&resp)
        );
    }
    assert!(seen_requests.lock().unwrap().is_empty(), "rejected Connection headers must never reach upstream");

    // 2. Upgrade rewrites Connection to `Connection: Upgrade`, strips Connection-nominated headers,
    //    Keep-Alive, and TE, and rewrites the non-101 response to `Connection: close`.
    {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://127.0.0.1:{server_port}/upg HTTP/1.1\r\nHost: 127.0.0.1:{server_port}\r\n\
             Upgrade: websocket\r\nConnection: Upgrade, X-Secret-Hop\r\nX-Secret-Hop: drop\r\n\
             Keep-Alive: timeout=5\r\nTE: trailers\r\nX-Keep: yes\r\n{auth}\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut resp)).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        let resp_lower = resp_str.to_ascii_lowercase();
        assert!(resp_str.starts_with("HTTP/1.1 200 OK\r\n"), "{resp_str}");
        assert!(
            resp_lower.contains("\r\nconnection: close\r\n"),
            "response must tell client Connection: close: {resp_str}"
        );
        assert!(
            !resp_lower.contains("keep-alive"),
            "response must strip Keep-Alive and connection: keep-alive: {resp_str}"
        );
        assert!(!resp_lower.contains("proxy-connection"), "response must strip Proxy-Connection: {resp_str}");
        assert!(resp_str.ends_with("\r\n\r\nok"), "{resp_str}");

        let forwarded = seen_requests.lock().unwrap().last().cloned().unwrap();
        let fwd_lower = forwarded.to_ascii_lowercase();
        assert!(fwd_lower.contains("\r\nconnection: upgrade\r\n"), "{forwarded}");
        assert!(fwd_lower.contains("\r\nupgrade: websocket\r\n"), "{forwarded}");
        assert!(fwd_lower.contains("\r\nx-keep: yes\r\n"), "{forwarded}");
        assert!(!fwd_lower.contains("x-secret-hop"), "Connection-nominated header must be dropped: {forwarded}");
        assert!(!fwd_lower.contains("keep-alive"), "Keep-Alive must be dropped: {forwarded}");
        assert!(!fwd_lower.contains("\r\nte:"), "TE must be dropped: {forwarded}");
    }

    // 3. Only a WebSocket is switched to: a proxy or server that took `h2c` would speak HTTP/2 with the
    //    plugin, where one connection carries requests this proxy never sees.
    for upgrade in ["Upgrade: h2c", "Upgrade: websocket, h2c", "Upgrade: websocket\r\nUpgrade: h2c"] {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "GET http://127.0.0.1:{server_port}/h2 HTTP/1.1\r\nHost: 127.0.0.1:{server_port}\r\n{upgrade}\r\n\
             Connection: Upgrade, HTTP2-Settings\r\nHTTP2-Settings: AAMAAABkAAQAAP__\r\n{auth}\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut resp)).await.unwrap();
        assert!(resp.starts_with(b"HTTP/1.1 200 OK\r\n"), "{upgrade}: {:?}", String::from_utf8_lossy(&resp));
        let forwarded = seen_requests.lock().unwrap().last().cloned().unwrap().to_ascii_lowercase();
        assert!(forwarded.starts_with("get /h2 "), "{upgrade}: {forwarded}");
        assert!(forwarded.contains("\r\nconnection: close\r\n"), "{upgrade}: {forwarded}");
        assert!(!forwarded.contains("upgrade") && !forwarded.contains("http2-settings"), "{upgrade}: {forwarded}");
    }

    // 4. `Expect: 100-continue`: client waits for 100 Continue, sends body, upstream sees no Expect.
    {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST http://127.0.0.1:{server_port}/upload HTTP/1.1\r\nHost: 127.0.0.1:{server_port}\r\n\
             Expect: 100-continue\r\nContent-Length: 5\r\n{auth}\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut interim = [0u8; 128];
        let n = tokio::time::timeout(Duration::from_secs(2), client.read(&mut interim)).await.unwrap().unwrap();
        assert_eq!(&interim[..n], b"HTTP/1.1 100 Continue\r\n\r\n", "client waiting for 100-continue must get 100");
        client.write_all(b"hello").await.unwrap();
        let mut final_resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut final_resp)).await.unwrap();
        assert!(final_resp.starts_with(b"HTTP/1.1 200 OK"), "{:?}", String::from_utf8_lossy(&final_resp));
        assert!(final_resp.ends_with(b"ok"), "{:?}", String::from_utf8_lossy(&final_resp));

        let forwarded = seen_requests.lock().unwrap().last().cloned().unwrap();
        assert!(!forwarded.to_ascii_lowercase().contains("\r\nexpect:"), "Expect must be stripped: {forwarded}");
        assert!(forwarded.ends_with("\r\n\r\nhello"), "body must arrive after 100 Continue: {forwarded}");
    }

    // 5. Unsupported Expect returns 417 Expectation Failed.
    {
        let mut client = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let req = format!(
            "POST http://127.0.0.1:{server_port}/upload HTTP/1.1\r\nHost: 127.0.0.1:{server_port}\r\n\
             Expect: 200-magic\r\n{auth}\r\n"
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut resp)).await.unwrap();
        assert!(
            resp.starts_with(b"HTTP/1.1 417"),
            "unsupported Expect must return 417: {:?}",
            String::from_utf8_lossy(&resp)
        );
    }

    proxy.shutdown();
    srv_task.abort();
}

/// The forwarder is an icebowd. A host that was told of none must not start whatever program it is
/// itself in its place.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_named_server_plugin_is_refused_while_no_icebowd_is_known_to_forward_for_it() {
    use crate::host::plugins::tests::{FakeBridge, open_manager};

    let tmp = std::env::temp_dir().join(format!("icebow-no-forwarder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let source = tmp.join("source");
    std::fs::create_dir_all(&source).unwrap();
    let manifest = json!({
        "id": "no-forwarder",
        "name": "No Forwarder",
        "version": "0.1.0",
        "tier": "subprocess",
        "runtime": { "command": ["cat"] },
        "permissions": { "network": ["api.example.com"], "filesystem": "none" }
    });
    std::fs::write(source.join(MANIFEST_FILE), manifest.to_string()).unwrap();
    let (mgr, _shared) = open_manager(&tmp, Arc::new(FakeBridge::default()));
    mgr.add_from_dir(&source).await.unwrap();

    let why = mgr.call_plugin("no-forwarder", None, None, "probe", json!({})).await.unwrap_err();
    assert!(format!("{why:#}").contains("proxy forwarder could not be found"), "{why:#}");

    mgr.shutdown().await;
    let _ = std::fs::remove_dir_all(&tmp);
}
