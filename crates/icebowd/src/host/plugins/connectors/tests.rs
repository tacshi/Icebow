use super::*;

#[test]
fn scope_warnings_truthfully_flag_gmail_compose_as_send_capable() {
    let warnings = describe_scope_warnings(
        "google",
        &[
            "https://www.googleapis.com/auth/gmail.compose".into(),
            "https://www.googleapis.com/auth/calendar.readonly".into(),
        ],
    );
    assert!(
        warnings.iter().any(|w| w.contains("send email as you")),
        "gmail.compose must truthfully state it can send email: {warnings:?}"
    );
    let cal_only = describe_scope_warnings("google", &["https://www.googleapis.com/auth/calendar.readonly".into()]);
    assert!(cal_only.is_empty(), "read-only calendar should not trigger write warning: {cal_only:?}");
}

#[tokio::test]
async fn pkce_oauth_flow_exchanges_stores_in_vault_and_refreshes_expired_access_tokens() {
    let tmp = std::env::temp_dir().join(format!("icebow-oauth-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Spin up a hermetic mock OAuth token endpoint.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        for turn in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = req.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or_default();
            let payload = if turn == 0 {
                assert!(body.contains("grant_type=authorization_code"), "expected auth code exchange: {body}");
                assert!(body.contains("code_verifier="), "expected PKCE code_verifier: {body}");
                r#"{"access_token":"tok_initial_123456","refresh_token":"ref_secret_999999","expires_in":1,"scope":"https://www.googleapis.com/auth/calendar.readonly"}"#
            } else {
                assert!(body.contains("grant_type=refresh_token"), "expected refresh exchange: {body}");
                assert!(body.contains("refresh_token=ref_secret_999999"), "expected stored refresh token: {body}");
                r#"{"access_token":"tok_refreshed_789012","expires_in":3600}"#
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
        }
    });

    let conns = HostConnectors::open(&tmp).unwrap();
    conns
        .configure_app(
            "google",
            "my-byo-client-id",
            Some("my-byo-secret"),
            Some(&format!("http://127.0.0.1:{port}/auth")),
            Some(&format!("http://127.0.0.1:{port}/token")),
        )
        .unwrap();

    let started = conns
        .start_auth("google", vec!["https://www.googleapis.com/auth/calendar.readonly".into()], true, None)
        .await
        .unwrap();
    assert!(!started.loopback);
    assert_eq!(started.redirect_uri, MOBILE_REDIRECT_URI);
    assert!(started.authorize_url.contains("code_challenge_method=S256"));

    let summary = conns.finish_auth(&started.state, "auth_code_xyz", Some("work@acme.com")).await.unwrap();
    assert_eq!(summary.id, "google:work@acme.com");
    assert_eq!(summary.provider, "google");

    // Verify raw tokens NEVER appear in `state.json`.
    let disk_state = std::fs::read_to_string(tmp.join("connectors/state.json")).unwrap();
    assert!(!disk_state.contains("tok_initial_123456"), "access token must never be written to state.json");
    assert!(!disk_state.contains("ref_secret_999999"), "refresh token must never be written to state.json");
    assert!(!disk_state.contains("my-byo-secret"), "client secret must never be written to state.json");

    // Since expires_in=1s (< 60s skew), `get_access_token` automatically refreshes.
    let issued = conns
        .get_access_token(
            "google",
            Some("google:work@acme.com"),
            &["https://www.googleapis.com/auth/calendar.readonly".into()],
        )
        .await
        .unwrap();
    assert_eq!(issued.access_token, "tok_refreshed_789012");

    // Requesting an ungranted scope must fail closed.
    assert!(
        conns
            .get_access_token(
                "google",
                Some("google:work@acme.com"),
                &["https://www.googleapis.com/auth/gmail.compose".into()]
            )
            .await
            .is_err()
    );

    server.await.unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A token endpoint which answers each request with the next of `answers`, and keeps the bodies.
async fn token_endpoint(answers: Vec<(u16, serde_json::Value)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let kept = asked.clone();
    tokio::spawn(async move {
        for (status, answer) in answers {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            kept.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).into_owned());
            let answer = answer.to_string();
            let told = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            sock.write_all(told.as_bytes()).await.unwrap();
            let _ = sock.shutdown().await;
        }
    });
    (url, asked)
}

fn connections_for(name: &str, token_url: &str) -> (PathBuf, Arc<HostConnectors>) {
    let home = std::env::temp_dir().join(format!("icebow-oauth-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let conns = HostConnectors::open(&home).unwrap();
    conns.configure_app("acme", "client", None, Some("https://acme.example/auth"), Some(token_url)).unwrap();
    (home, conns)
}

async fn connect(conns: &Arc<HostConnectors>, label: Option<&str>) -> ConnectorAccountSummary {
    let started = conns.start_auth("acme", vec!["read".into()], true, None).await.unwrap();
    conns.finish_auth(&started.state, "code", label).await.unwrap()
}

#[tokio::test]
async fn tokens_asked_for_at_once_are_refreshed_once_and_not_kept_for_an_account_removed() {
    let first = serde_json::json!({ "access_token": "stale_token", "refresh_token": "refresh_1", "expires_in": 1 });
    let second = serde_json::json!({ "access_token": "fresh_token", "refresh_token": "refresh_2", "expires_in": 3600 });
    // A second use of `refresh_1` would find no answer left, and fail.
    let (url, asked) = token_endpoint(vec![(200, first), (200, second)]).await;
    let (home, conns) = connections_for("once", &url);
    let account = connect(&conns, Some("ada")).await;

    let read = ["read".to_owned()];
    let (a, b, c) = tokio::join!(
        conns.get_access_token("acme", None, &[]),
        conns.get_access_token("acme", Some(&account.id), &[]),
        conns.get_access_token("acme", None, &read),
    );
    for issued in [a, b, c] {
        assert_eq!(issued.unwrap().access_token, "fresh_token");
    }
    assert_eq!(asked.lock().unwrap().len(), 2);
    conns.remove_account(&account.id).unwrap();
    assert!(conns.get_access_token("acme", None, &[]).await.is_err());
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn only_a_revoked_grant_asks_to_sign_in_again_and_a_token_with_no_end_is_kept() {
    let endless = serde_json::json!({ "access_token": "endless_token" });
    let short = serde_json::json!({ "access_token": "short_token", "refresh_token": "refresh_1", "expires_in": "1" });
    let wrong_client = serde_json::json!({ "error": "invalid_client" });
    let revoked = serde_json::json!({ "error": "invalid_grant" });
    let (url, _) = token_endpoint(vec![(200, endless), (200, short), (401, wrong_client), (400, revoked)]).await;
    let (home, conns) = connections_for("revoked", &url);
    let endless = connect(&conns, None).await;
    let short = connect(&conns, None).await;
    assert_ne!(endless.id, short.id, "an account with no name does not replace another");

    let issued = conns.get_access_token("acme", Some(&endless.id), &[]).await.unwrap();
    assert_eq!((issued.access_token.as_str(), issued.expires_at_ms), ("endless_token", 0));

    let status = || conns.list_accounts().into_iter().find(|a| a.id == short.id).unwrap().status;
    assert!(conns.get_access_token("acme", Some(&short.id), &[]).await.is_err());
    assert_eq!(status(), ConnectorStatus::Expiring);
    assert!(conns.get_access_token("acme", Some(&short.id), &[]).await.is_err());
    assert_eq!(status(), ConnectorStatus::NeedsReauth);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn the_loopback_listener_waits_through_silent_and_stray_connections() {
    let granted = serde_json::json!({ "access_token": "loopback_token", "expires_in": 3600 });
    let (url, _) = token_endpoint(vec![(200, granted)]).await;
    let (home, conns) = connections_for("loopback", &url);
    let (tx, mut done) = tokio::sync::mpsc::unbounded_channel();
    let told = Arc::new(move || {
        let _ = tx.send(());
    });
    let started = conns.start_auth("acme", vec!["read".into()], false, Some(told)).await.unwrap();
    let at = started.redirect_uri.strip_prefix("http://").unwrap().split_once('/').unwrap().0.to_owned();
    let ask = async |path: &str| {
        let mut stream = TcpStream::connect(&at).await.unwrap();
        stream.write_all(format!("GET {path} HTTP/1.1\r\n").as_bytes()).await.unwrap();
        stream.write_all(b"Host: 127.0.0.1\r\n\r\n").await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    };

    let _silent = TcpStream::connect(&at).await.unwrap();
    assert!(ask("/favicon.ico").await.starts_with("HTTP/1.1 404"));
    assert!(ask("/oauth/callback?state=forged&code=x").await.starts_with("HTTP/1.1 404"));
    let back = format!("/oauth/callback?state={}&code=x", url_encode(&started.state));
    assert!(ask(&back).await.contains("Connected to Icebow."));
    done.recv().await.unwrap();
    assert_eq!(conns.list_accounts().len(), 1);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn builtin_providers_cover_popular_services() {
    for id in [
        "google",
        "microsoft",
        "github",
        "gitlab",
        "bitbucket",
        "codeberg",
        "linear",
        "slack",
        "notion",
        "atlassian",
        "figma",
        "discord",
        "cloudflare",
    ] {
        assert!(builtin_provider_endpoints(id).is_some(), "missing built-in endpoints for {id}");
    }
}

#[tokio::test]
async fn oauth_apps_and_accounts_sync_metadata_secrets_and_tombstones() {
    let granted = serde_json::json!({ "access_token": "tok_sync", "refresh_token": "ref_sync", "expires_in": 3600 });
    let (url, _) = token_endpoint(vec![(200, granted)]).await;
    let mac_home = std::env::temp_dir().join(format!("icebow-oauth-sync-mac-{}", std::process::id()));
    let pc_home = std::env::temp_dir().join(format!("icebow-oauth-sync-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mac_home);
    let _ = std::fs::remove_dir_all(&pc_home);
    let mac = HostConnectors::open(&mac_home).unwrap();
    let pc = HostConnectors::open(&pc_home).unwrap();

    mac.configure_app("linear", "lin-client", Some("lin-secret"), None, Some(&url)).unwrap();
    let started = mac.start_auth("linear", vec!["read".into()], true, None).await.unwrap();
    let acc = mac.finish_auth(&started.state, "code", Some("ada@acme.com")).await.unwrap();

    assert!(pc.apply_synced_apps(&mac.synced_apps()).unwrap());
    assert!(pc.apply_synced_accounts(&mac.synced_accounts()).unwrap());
    assert_eq!(pc.list_apps()[0].secret_version, 0);
    assert_eq!(pc.list_accounts()[0].secret_version, 0);

    let app_secs = mac.export_app_secrets(&["linear".into()]);
    let acc_secs = mac.export_account_secrets(std::slice::from_ref(&acc.id));
    assert!(pc.import_app_secrets(&app_secs).unwrap());
    assert!(pc.import_account_secrets(&acc_secs).unwrap());
    assert!(!pc.import_account_secrets(&acc_secs).unwrap());
    assert_ne!(pc.list_apps()[0].secret_version, 0);
    assert_eq!(pc.list_apps()[0].secret_version, mac.list_apps()[0].secret_version);
    assert_ne!(pc.list_accounts()[0].secret_version, 0);
    assert_eq!(pc.list_accounts()[0].secret_version, mac.list_accounts()[0].secret_version);
    assert_eq!(pc.get_access_token("linear", Some(&acc.id), &[]).await.unwrap().access_token, "tok_sync");

    pc.remove_account(&acc.id).unwrap();
    assert!(mac.apply_synced_accounts(&pc.synced_accounts()).unwrap());
    assert!(mac.list_accounts().is_empty());
    assert!(!mac.import_account_secrets(&acc_secs).unwrap());

    let _ = std::fs::remove_dir_all(&mac_home);
    let _ = std::fs::remove_dir_all(&pc_home);
}

#[tokio::test]
async fn a_pasted_api_key_is_issued_bare_with_every_permission_and_syncs_to_paired_hosts() {
    let mac_home = std::env::temp_dir().join(format!("icebow-key-mac-{}", std::process::id()));
    let pc_home = std::env::temp_dir().join(format!("icebow-key-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&mac_home);
    let _ = std::fs::remove_dir_all(&pc_home);
    let mac = HostConnectors::open(&mac_home).unwrap();
    let pc = HostConnectors::open(&pc_home).unwrap();

    assert!(mac.add_key("linear", "   ", None).is_err());
    let acc = mac.add_key("Linear", " lin_api_123 ", None).unwrap();
    assert!(acc.id.starts_with("linear:api_key"), "{}", acc.id);
    assert_eq!(acc.credential, ConnectorCredential::ApiKey);
    let issued = mac.get_access_token("linear", None, &["read".into(), "write".into()]).await.unwrap();
    assert_eq!(issued.access_token, "lin_api_123");
    assert_eq!(issued.credential, ConnectorCredential::ApiKey);
    assert_eq!(issued.expires_at_ms, 0);

    let again = mac.add_key("linear", "lin_api_456", None).unwrap();
    assert_eq!(again.id, acc.id, "a second key under the same name replaces the first");
    assert_eq!(mac.list_accounts().len(), 1);

    assert!(pc.apply_synced_accounts(&mac.synced_accounts()).unwrap());
    assert_eq!(pc.list_accounts()[0].credential, ConnectorCredential::ApiKey);
    assert!(pc.import_account_secrets(&mac.export_account_secrets(std::slice::from_ref(&acc.id))).unwrap());
    let synced = pc.get_access_token("linear", None, &["write".into()]).await.unwrap();
    assert_eq!(synced.access_token, "lin_api_456");
    assert_eq!(synced.credential, ConnectorCredential::ApiKey);

    let _ = std::fs::remove_dir_all(&mac_home);
    let _ = std::fs::remove_dir_all(&pc_home);
}

#[tokio::test]
async fn discover_oauth_reads_openid_configuration() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let body = serde_json::json!({
            "authorization_endpoint": "https://sso.example.com/authorize",
            "token_endpoint": "https://sso.example.com/token"
        })
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    });
    let (auth, token) = discover_oauth(&format!("http://{addr}")).await.unwrap();
    assert_eq!(auth, "https://sso.example.com/authorize");
    assert_eq!(token, "https://sso.example.com/token");
}

#[tokio::test]
async fn discover_oauth_rejects_redirects_oversized_bodies_and_non_test_loopback() {
    assert!(validate_oauth_endpoint_with_loopback("http://127.0.0.1:8080/auth", "issuer", false).is_err());
    assert!(validate_oauth_endpoint_with_loopback("https://169.254.169.254/latest", "issuer", false).is_err());
    assert!(validate_oauth_endpoint_with_loopback("https://sso.example.com/auth", "issuer", false).is_ok());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 2048];
        let _ = sock.read(&mut buf).await;
        let resp = "HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    });
    let err = discover_oauth(&format!("http://{addr}")).await.unwrap_err().to_string();
    assert!(err.contains("redirected"), "expected redirect refusal, got: {err}");
}

#[test]
fn grant_read_handles_slack_errors_and_authed_user_tokens() {
    assert!(Grant::read(&serde_json::json!({ "ok": false, "error": "invalid_code" }), false).is_err());
    let grant = Grant::read(
        &serde_json::json!({
            "ok": true,
            "authed_user": { "access_token": "xoxp-123", "scope": "channels:read,search:read" }
        }),
        false,
    )
    .unwrap();
    assert_eq!(grant.access_token, "xoxp-123");
    assert_eq!(grant.scopes.as_deref(), Some(&["channels:read".to_owned(), "search:read".to_owned()][..]));
}

#[tokio::test]
async fn broker_providers_drive_start_finish_and_refresh() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let responses = [
            serde_json::json!({ "providers": ["google", "notion"] }),
            serde_json::json!({ "access_token": "b_tok_1", "refresh_token": "b_ref_1", "expires_in": 1 }),
            serde_json::json!({ "access_token": "b_tok_2", "expires_in": 3600 }),
        ];
        for body in responses {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let text = body.to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    let home = std::env::temp_dir().join(format!("icebow-broker-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let conns = HostConnectors::open(&home).unwrap();
    *conns.broker_url_override.lock().unwrap() = Some(format!("http://{addr}"));
    assert!(conns.refresh_broker_providers().await);
    assert!(!conns.refresh_broker_providers().await, "cached within TTL");
    assert!(conns.builtin_ready_providers().contains(&"google".to_owned()));

    let started = conns.start_auth("google", vec!["openid".into()], true, None).await.unwrap();
    assert!(started.authorize_url.starts_with(&format!("http://{addr}/v1/start/google?")));
    assert!(started.authorize_url.contains("return_to="));
    assert!(!started.authorize_url.contains("client_id="));

    let acc = conns.finish_auth(&started.state, "code_1", Some("me@example.com")).await.unwrap();
    assert_eq!(acc.id, "google:me@example.com");
    let issued = conns.get_access_token("google", Some(&acc.id), &[]).await.unwrap();
    assert_eq!(issued.access_token, "b_tok_2");
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn slack_sign_in_asks_for_user_scopes_so_search_is_allowed() {
    let home = std::env::temp_dir().join(format!("icebow-oauth-slack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let conns = HostConnectors::open(&home).unwrap();
    conns.configure_app("slack", "slack-client", Some("slack-secret"), None, None).unwrap();
    let started =
        conns.start_auth("slack", vec!["channels:read".into(), "search:read".into()], true, None).await.unwrap();
    assert!(
        started.authorize_url.contains("user_scope=channels%3Aread%2Csearch%3Aread"),
        "Slack scopes go to the user token: {}",
        started.authorize_url
    );
    assert!(!started.authorize_url.contains("&scope="), "no bot scopes: {}", started.authorize_url);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_loopback_sign_in_turned_away_is_told_and_kept_with_why() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/token", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await.unwrap();
        let said = "HTTP/1.1 403 Forbidden\r\nContent-Length: 14\r\nConnection: close\r\n\r\nAccess denied.";
        sock.write_all(said.as_bytes()).await.unwrap();
        let _ = sock.shutdown().await;
    });
    let (home, conns) = connections_for("turned-away", &url);
    let (tx, mut done) = tokio::sync::mpsc::unbounded_channel();
    let told = Arc::new(move || {
        let _ = tx.send(());
    });
    let started = conns.start_auth("acme", vec!["read".into()], false, Some(told)).await.unwrap();
    let at = started.redirect_uri.strip_prefix("http://").unwrap().split_once('/').unwrap().0.to_owned();
    let mut stream = TcpStream::connect(&at).await.unwrap();
    let back = format!("GET /oauth/callback?state={}&code=x HTTP/1.1\r\n\r\n", url_encode(&started.state));
    stream.write_all(back.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).await.unwrap();
    assert!(answer.contains("Could not complete sign-in."));
    done.recv().await.unwrap();

    let failed = conns.failed_sign_ins();
    let why = failed.get(&started.state).expect("the failed sign-in is kept by its state");
    assert!(why.contains("403 Forbidden: Access denied."), "{why}");
    assert!(conns.list_accounts().is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn linear_oauth_userinfo_resolves_workspace_and_viewer_email_over_graphql() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/graphql", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let answers = [
            r#"{"data":{"viewer":{"email":"ada@linear.dev","name":"Ada Lovelace"},"organization":{"name":"Acme","urlKey":"acme"}}}"#,
            r#"{"data":{"viewer":{"email":"ada@linear.dev","name":"Ada Lovelace"},"organization":{"name":"Personal","urlKey":"personal"}}}"#,
        ];
        for body in answers {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.starts_with("POST /graphql "), "expected POST GraphQL viewer query: {req}");
            assert!(req.contains("organization { name urlKey }"), "expected org query: {req}");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    let client = http::client(OAUTH_HTTP_TIMEOUT).unwrap();
    let first = fetch_userinfo_label(&client, "linear", &url, "lin_tok_1").await.unwrap();
    let second = fetch_userinfo_label(&client, "linear", &url, "lin_tok_2").await.unwrap();
    assert_eq!(first, "acme · ada@linear.dev");
    assert_eq!(second, "personal · ada@linear.dev");
    assert_ne!(
        account_id_of("linear", &first),
        account_id_of("linear", &second),
        "same email across two Linear workspaces must produce distinct account IDs"
    );
}

#[test]
fn accounts_whose_names_differ_only_in_letters_an_id_cannot_hold_are_two() {
    let (home, conns) = connections_for("letters", "https://acme.example/token");
    for name in ["\u{5de5}\u{4f5c}", "\u{4e2a}\u{4eba}", "ada@acme.com", "Ada Lovelace", "ada_lovelace"] {
        conns.add_key("notion", "key", Some(name)).unwrap();
    }
    let long = "a".repeat(64);
    conns.add_key("notion", "key", Some(&format!("{long}1"))).unwrap();
    conns.add_key("notion", "key", Some(&format!("{long}2"))).unwrap();
    let ids: Vec<String> = conns.list_accounts().into_iter().map(|one| one.id).collect();
    assert_eq!(ids.len(), 7, "{ids:?}");
    assert!(ids.contains(&"notion:ada@acme.com".to_owned()), "{ids:?}");
    conns.add_key("notion", "key", Some("\u{5de5}\u{4f5c}")).unwrap();
    assert_eq!(conns.list_accounts().len(), 7, "the same name is the same account");
    let _ = std::fs::remove_dir_all(&home);
}

/// Gives `to` what `from` has of every account, as the app does once `to` is told a newer version.
fn relay_accounts(from: &HostConnectors, to: &HostConnectors) -> bool {
    to.apply_synced_accounts(&from.synced_accounts()).unwrap();
    let ids: Vec<String> = from.list_accounts().into_iter().map(|one| one.id).collect();
    to.import_account_secrets(&from.export_account_secrets(&ids)).unwrap()
}

#[tokio::test]
async fn a_key_or_app_secret_set_anew_replaces_the_old_one_on_a_computer_that_was_away() {
    let (mac_home, mac) = connections_for("anew-mac", "https://acme.example/token");
    let (pc_home, pc) = connections_for("anew-pc", "https://acme.example/token");
    let held = async || pc.get_access_token("linear", None, &[]).await.unwrap().access_token;
    let account = mac.add_key("linear", "first", None).unwrap();
    assert!(relay_accounts(&mac, &pc));

    mac.remove_account(&account.id).unwrap();
    mac.add_key("linear", "second", None).unwrap();
    assert!(relay_accounts(&mac, &pc), "removed and added");
    assert_eq!(held().await, "second");

    mac.add_key("linear", "of the mac", None).unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    pc.add_key("linear", "of the pc", None).unwrap();
    assert!(!relay_accounts(&mac, &pc) && relay_accounts(&pc, &mac), "changed on both");
    assert_eq!(mac.get_access_token("linear", None, &[]).await.unwrap().access_token, "of the pc");

    let app = |on: &HostConnectors, secret: &str| {
        let url = Some("https://acme.example/token");
        on.configure_app("acme", "client", Some(secret), Some("https://acme.example/auth"), url).unwrap();
    };
    let relay_app = || {
        pc.apply_synced_apps(&mac.synced_apps()).unwrap();
        pc.import_app_secrets(&mac.export_app_secrets(&["acme".into()])).unwrap()
    };
    app(&mac, "first");
    assert!(relay_app());
    app(&mac, "");
    app(&mac, "second");
    assert!(relay_app(), "cleared and set");
    assert_eq!(pc.vault.get(VAULT_NAMESPACE, &app_secret_key("acme")).unwrap().as_deref(), Some("second"));
    for home in [mac_home, pc_home] {
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[tokio::test]
async fn an_account_removed_stays_so_whatever_a_computer_that_was_away_did_with_it_by_itself() {
    let first = serde_json::json!({ "access_token": "first", "refresh_token": "refresh_1", "expires_in": 1 });
    let renewed = serde_json::json!({ "access_token": "second", "refresh_token": "refresh_2", "expires_in": 3600 });
    let refused = serde_json::json!({ "error": "invalid_grant" });
    for (name, answer) in [("renewed", (200, renewed)), ("refused", (400, refused))] {
        let (url, _) = token_endpoint(vec![(200, first.clone()), answer]).await;
        let (mac_home, mac) = connections_for(&format!("{name}-after-mac"), &url);
        let (pc_home, pc) = connections_for(&format!("{name}-after-pc"), &url);
        let account = connect(&mac, Some("ada")).await;
        assert!(relay_accounts(&mac, &pc));
        mac.remove_account(&account.id).unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(pc.get_access_token("acme", None, &[]).await.is_ok(), name == "renewed");

        assert!(!relay_accounts(&pc, &mac), "{name}");
        assert!(mac.list_accounts().is_empty(), "{name} by itself, it is no account connected again");
        relay_accounts(&mac, &pc);
        assert!(pc.list_accounts().is_empty(), "{name}");
        for home in [mac_home, pc_home] {
            let _ = std::fs::remove_dir_all(&home);
        }
    }
}

#[tokio::test]
async fn a_removal_and_refresh_at_the_same_timestamp_converge_to_deleted() {
    let first = serde_json::json!({ "access_token": "first", "refresh_token": "refresh_1", "expires_in": 1 });
    let renewed = serde_json::json!({ "access_token": "second", "refresh_token": "refresh_2", "expires_in": 3600 });
    let (url, _) = token_endpoint(vec![(200, first), (200, renewed)]).await;
    let (mac_home, mac) = connections_for("tie-delete-mac", &url);
    let (pc_home, pc) = connections_for("tie-delete-pc", &url);
    let account = connect(&mac, Some("ada")).await;
    assert!(relay_accounts(&mac, &pc));

    pc.get_access_token("acme", None, &[]).await.unwrap();
    let refreshed_ms = pc.synced_accounts()[&account.id].updated_ms;
    let tombstone = BTreeMap::from([(
        account.id.clone(),
        SyncedConnector { updated_ms: refreshed_ms, deleted: true, ..Default::default() },
    )]);
    assert!(pc.apply_synced_accounts(&tombstone).unwrap(), "same-ms tombstone removes live refreshed account");
    assert!(pc.list_accounts().is_empty());
    assert!(!pc.apply_synced_accounts(&tombstone).unwrap(), "repeated tombstone is a no-op");
    for home in [mac_home, pc_home] {
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[tokio::test]
async fn of_two_sign_ins_renewed_apart_each_computer_ends_with_the_later() {
    let token = |name: &str, lasts: u64| {
        (
            200,
            serde_json::json!({ "access_token": name, "refresh_token": format!("after {name}"), "expires_in": lasts }),
        )
    };
    let (url, _) = token_endpoint(vec![token("first", 1), token("of the mac", 3600), token("of the pc", 3600)]).await;
    let (mac_home, mac) = connections_for("apart-mac", &url);
    let (pc_home, pc) = connections_for("apart-pc", &url);
    connect(&mac, Some("ada")).await;
    assert!(relay_accounts(&mac, &pc));
    mac.get_access_token("acme", None, &[]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(5)).await;
    pc.get_access_token("acme", None, &[]).await.unwrap();
    for _ in 0..2 {
        relay_accounts(&mac, &pc);
        relay_accounts(&pc, &mac);
    }
    for on in [&mac, &pc] {
        assert_eq!(on.get_access_token("acme", None, &[]).await.unwrap().access_token, "of the pc");
    }
    for home in [mac_home, pc_home] {
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[test]
fn an_app_secret_that_was_taken_back_does_not_come_back_from_elsewhere() {
    let (mac_home, mac) = connections_for("taken-mac", "https://acme.example/token");
    let (pc_home, pc) = connections_for("taken-pc", "https://acme.example/token");
    let app = |secret: &str| {
        let url = Some("https://acme.example/token");
        mac.configure_app("acme", "client", Some(secret), Some("https://acme.example/auth"), url).unwrap();
        pc.apply_synced_apps(&mac.synced_apps()).unwrap();
    };
    app("leaked");
    let leaked = mac.export_app_secrets(&["acme".into()]);
    app("");
    assert!(!pc.import_app_secrets(&leaked).unwrap(), "it has none any more");
    app("new");
    assert!(!pc.import_app_secrets(&leaked).unwrap(), "it has another now");
    assert!(pc.import_app_secrets(&mac.export_app_secrets(&["acme".into()])).unwrap());
    for home in [mac_home, pc_home] {
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[tokio::test]
async fn a_key_pasted_again_replaces_the_account_that_goes_by_its_name_whatever_its_id() {
    let (home, conns) = connections_for("same-name", "https://acme.example/token");
    let made = conns.add_key("linear", "old", None).unwrap();
    {
        let mut state = conns.state.lock().unwrap();
        let mut account = state.accounts.remove(&made.id).unwrap();
        account.id = "linear:api_key".into();
        state.accounts.insert(account.id.clone(), account);
    }
    conns.add_key("linear", "new", Some(" API key ")).unwrap();
    let ids: Vec<String> = conns.list_accounts().into_iter().map(|one| one.id).collect();
    assert_eq!(ids, ["linear:api_key"]);
    assert_eq!(conns.get_access_token("linear", None, &[]).await.unwrap().access_token, "new");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn what_says_which_accounts_there_are_is_not_written_over_unread() {
    let (home, conns) = connections_for("shut", "https://acme.example/token");
    conns.add_key("linear", "key", None).unwrap();
    let shut = crate::machine::tests::Shut::new(&home.join("connectors").join(STATE_FILE));
    let unread = HostConnectors::open(&home).unwrap();
    drop(shut);
    assert!(unread.add_key("notion", "key", None).is_err());
    assert_eq!(HostConnectors::open(&home).unwrap().list_accounts().len(), 1);
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn a_token_renewed_on_another_computer_is_not_handed_out_past_its_own_end() {
    let short = serde_json::json!({ "access_token": "first", "refresh_token": "refresh_1", "expires_in": 63 });
    let renewed = serde_json::json!({ "access_token": "second", "refresh_token": "refresh_2", "expires_in": 3600 });
    let (url, asked) = token_endpoint(vec![(200, short), (200, renewed)]).await;
    let (mac_home, mac) = connections_for("renewed-mac", &url);
    let (pc_home, pc) = connections_for("renewed-pc", &url);
    connect(&mac, Some("ada")).await;
    assert!(relay_accounts(&mac, &pc));
    let on_pc = async || pc.get_access_token("acme", None, &[]).await.map(|issued| issued.access_token);
    assert_eq!(on_pc().await.unwrap(), "first");
    tokio::time::sleep(Duration::from_millis(3_300)).await;
    assert_eq!(mac.get_access_token("acme", None, &[]).await.unwrap().access_token, "second");

    let ends = pc.list_accounts()[0].expires_at_ms;
    pc.apply_synced_accounts(&mac.synced_accounts()).unwrap();
    let held = pc.export_account_secrets(&[pc.list_accounts()[0].id.clone()]);
    assert_eq!((held[0].access_token.as_str(), held[0].expires_at_ms), ("first", ends));
    let why = on_pc().await.expect_err("the one held here has ended").to_string();
    assert!(why.contains("another computer"), "{why}");
    assert_eq!(asked.lock().unwrap().len(), 2, "what the provider replaced is not sent to it again");
    assert_ne!(pc.list_accounts()[0].status, ConnectorStatus::NeedsReauth);
    assert!(relay_accounts(&mac, &pc));
    assert_eq!(on_pc().await.unwrap(), "second");
    for home in [mac_home, pc_home] {
        let _ = std::fs::remove_dir_all(&home);
    }
}

#[tokio::test]
async fn a_browser_that_comes_back_twice_at_once_is_signed_in() {
    let granted = serde_json::json!({ "access_token": "token", "expires_in": 3600 });
    let (url, _) = token_endpoint(vec![(200, granted)]).await;
    let (home, conns) = connections_for("twice", &url);
    let (tx, mut done) = tokio::sync::mpsc::unbounded_channel();
    let told = Arc::new(move || {
        let _ = tx.send(());
    });
    let started = conns.start_auth("acme", vec!["read".into()], false, Some(told)).await.unwrap();
    let at = started.redirect_uri.strip_prefix("http://").unwrap().split_once('/').unwrap().0.to_owned();
    let back = format!("GET /oauth/callback?state={}&code=x HTTP/1.1\r\n\r\n", url_encode(&started.state));
    let ask = async || {
        let mut stream = TcpStream::connect(&at).await.unwrap();
        stream.write_all(back.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer
    };
    let (one, other) = tokio::join!(ask(), ask());
    assert!(one.contains("Connected to Icebow.") && other.contains("Connected to Icebow."), "{one}\n{other}");
    done.recv().await.unwrap();
    assert_eq!(conns.list_accounts().len(), 1);
    assert!(conns.failed_sign_ins().is_empty());
    let _ = std::fs::remove_dir_all(&home);
}
