use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use icebow_proto::{Canvas, CanvasScope, CanvasShareResult, CloudflareAccount, build_standalone_canvas_html};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    host::plugins::{HostConnectors, parse_cloudflare_api_key},
    http,
};

const CLOUDFLARE_API_BASE: &str = "https://api.cloudflare.com/client/v4";
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(60);
const COMPATIBILITY_DATE: &str = "2026-01-01";
const USER_AGENT: &str = "Icebow";
const WORKER_PREFIX: &str = "icebow-canvas-";
const MAX_SLUG_LEN: usize = 30;

/// Lists the Cloudflare accounts accessible to the host's connected Cloudflare credential.
pub(super) async fn list_cloudflare_accounts(connectors: &HostConnectors) -> Result<Vec<CloudflareAccount>> {
    let (pinned_account, bearer_token) = resolve_cloudflare_credential(connectors).await?;
    list_accounts_at(CLOUDFLARE_API_BASE, &bearer_token, pinned_account.as_deref()).await
}

/// Publishes a standalone HTML snapshot of `canvas` directly to the user's connected Cloudflare
/// account via the Cloudflare Workers Static Assets API.
pub(super) async fn publish_canvas(
    connectors: &HostConnectors,
    canvas: &Canvas,
    theme: Option<&Value>,
    requested_account_id: Option<&str>,
) -> Result<CanvasShareResult> {
    let (pinned_account, bearer_token) = resolve_cloudflare_credential(connectors).await?;
    let standalone_html = build_standalone_canvas_html(&canvas.html, &canvas.title, &canvas.state, theme);
    let worker_name = worker_name_for(&canvas.scope, &canvas.producer, &canvas.id, &canvas.title);
    publish_to_cloudflare_api(
        CLOUDFLARE_API_BASE,
        &bearer_token,
        pinned_account.as_deref(),
        requested_account_id,
        &worker_name,
        &standalone_html,
    )
    .await
}

async fn resolve_cloudflare_credential(connectors: &HostConnectors) -> Result<(Option<String>, String)> {
    let has_account = connectors.list_accounts().iter().any(|acc| acc.provider.eq_ignore_ascii_case("cloudflare"));
    if !has_account {
        bail!("Cloudflare is not connected. Connect Cloudflare in Settings → Connectors first.");
    }
    let issued = connectors.get_access_token("cloudflare", None, &[]).await?;
    let (pinned_account, bearer_token) = if issued.credential.is_api_key() {
        let (acc, tok) = parse_cloudflare_api_key(&issued.access_token);
        (acc.map(str::to_owned), tok.to_owned())
    } else {
        (None, issued.access_token.trim().to_owned())
    };
    if bearer_token.is_empty() {
        bail!("Cloudflare credential is empty. Reconnect Cloudflare in Settings → Connectors.");
    }
    Ok((pinned_account, bearer_token))
}

async fn list_accounts_at(
    api_base: &str,
    bearer_token: &str,
    pinned_account: Option<&str>,
) -> Result<Vec<CloudflareAccount>> {
    let base = api_base.trim_end_matches('/');
    let client = http::client(PUBLISH_TIMEOUT)?;
    if let Some(acc_id) = pinned_account.map(str::trim).filter(|s| !s.is_empty()) {
        let acc = fetch_single_account(&client, base, bearer_token, acc_id).await?;
        return Ok(vec![acc]);
    }
    fetch_all_accounts(&client, base, bearer_token).await
}

async fn publish_to_cloudflare_api(
    api_base: &str,
    bearer_token: &str,
    pinned_account: Option<&str>,
    requested_account_id: Option<&str>,
    worker_name: &str,
    html: &str,
) -> Result<CanvasShareResult> {
    let base = api_base.trim_end_matches('/');
    let client = http::client(PUBLISH_TIMEOUT)?;

    let account = resolve_target_account(&client, base, bearer_token, pinned_account, requested_account_id).await?;
    let subdomain = fetch_workers_subdomain(&client, base, bearer_token, &account.id).await?;

    let html_bytes = html.as_bytes();
    let asset_hash = asset_content_hash(html_bytes);
    let session = create_assets_upload_session(
        &client,
        base,
        bearer_token,
        &account.id,
        worker_name,
        &asset_hash,
        html_bytes.len(),
    )
    .await?;

    let completion_jwt = if session.buckets.is_empty() {
        session.jwt
    } else {
        upload_asset_buckets(&client, base, &account.id, &session.jwt, &session.buckets, &asset_hash, html_bytes)
            .await?
    };

    deploy_static_worker(&client, base, bearer_token, &account.id, worker_name, &completion_jwt).await?;
    enable_workers_dev_route(&client, base, bearer_token, &account.id, worker_name).await?;

    Ok(CanvasShareResult { url: format!("https://{worker_name}.{subdomain}.workers.dev"), account_name: account.name })
}

async fn resolve_target_account(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
    pinned_account: Option<&str>,
    requested_account_id: Option<&str>,
) -> Result<CloudflareAccount> {
    let pinned = pinned_account.map(str::trim).filter(|s| !s.is_empty());
    let requested = requested_account_id.map(str::trim).filter(|s| !s.is_empty());

    if let Some(pinned_id) = pinned {
        if let Some(req_id) = requested
            && req_id != pinned_id
        {
            bail!("Connected Cloudflare API token is pinned to account `{pinned_id}`, not `{req_id}`.");
        }
        return fetch_single_account(client, api_base, bearer_token, pinned_id).await;
    }

    if let Some(req_id) = requested {
        if !req_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
            bail!("Invalid Cloudflare account ID.");
        }
        return fetch_single_account(client, api_base, bearer_token, req_id).await;
    }

    let accounts = fetch_all_accounts(client, api_base, bearer_token).await?;
    match accounts.as_slice() {
        [] => bail!(
            "No Cloudflare accounts were accessible with this credential. Make sure your Cloudflare token has \
             Account Settings: Read and Workers Scripts: Edit permissions, or paste account_id:token."
        ),
        [only] => Ok(only.clone()),
        many => {
            let names = many.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            bail!(
                "Multiple Cloudflare accounts are accessible ({names}). Choose which account to publish to in the \
                 Share panel, or connect with account_id:token."
            );
        }
    }
}

async fn fetch_single_account(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
    account_id: &str,
) -> Result<CloudflareAccount> {
    let resp = client
        .get(format!("{api_base}/accounts/{account_id}"))
        .header("User-Agent", USER_AGENT)
        .bearer_auth(bearer_token)
        .send()
        .await
        .context("Could not reach Cloudflare to read your account")?;
    let body = read_cf_json(resp, "Could not read Cloudflare account").await?;
    let id = body["result"]["id"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(account_id).to_owned();
    let name = body["result"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&id).to_owned();
    Ok(CloudflareAccount { id, name })
}

async fn fetch_all_accounts(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
) -> Result<Vec<CloudflareAccount>> {
    let resp = client
        .get(format!("{api_base}/accounts?per_page=50"))
        .header("User-Agent", USER_AGENT)
        .bearer_auth(bearer_token)
        .send()
        .await
        .context("Could not reach Cloudflare to look up your accounts")?;
    let body = read_cf_json(resp, "Could not list Cloudflare accounts").await?;
    let accounts = body["result"].as_array().context("Unexpected Cloudflare accounts response")?;
    Ok(accounts
        .iter()
        .filter_map(|acc| {
            let id = acc["id"].as_str().map(str::trim).filter(|s| !s.is_empty())?.to_owned();
            let name = acc["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&id).to_owned();
            Some(CloudflareAccount { id, name })
        })
        .collect())
}

async fn fetch_workers_subdomain(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
    account_id: &str,
) -> Result<String> {
    let resp = client
        .get(format!("{api_base}/accounts/{account_id}/workers/subdomain"))
        .header("User-Agent", USER_AGENT)
        .bearer_auth(bearer_token)
        .send()
        .await
        .context("Could not reach Cloudflare to read your workers.dev subdomain")?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or_default();
    let missing_subdomain = status == reqwest::StatusCode::NOT_FOUND
        || body["errors"].as_array().is_some_and(|errs| errs.iter().any(|e| e["code"].as_u64() == Some(10007)));
    if missing_subdomain {
        bail!(
            "Your Cloudflare account does not have a workers.dev subdomain yet. Open Workers & Pages in the \
             Cloudflare dashboard once to choose one, then try again."
        );
    }
    if !status.is_success() || body["success"].as_bool() != Some(true) {
        bail!("Could not read your Cloudflare workers.dev subdomain: {}", cf_error_detail(status, &body));
    }
    body["result"]["subdomain"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .context("Cloudflare did not return a workers.dev subdomain name")
}

struct UploadSession {
    jwt: String,
    buckets: Vec<Vec<String>>,
}

async fn create_assets_upload_session(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
    account_id: &str,
    worker_name: &str,
    asset_hash: &str,
    asset_size: usize,
) -> Result<UploadSession> {
    let payload = json!({
        "manifest": {
            "/index.html": {
                "hash": asset_hash,
                "size": asset_size,
            }
        }
    });
    let resp = client
        .post(format!("{api_base}/accounts/{account_id}/workers/scripts/{worker_name}/assets-upload-session"))
        .header("User-Agent", USER_AGENT)
        .bearer_auth(bearer_token)
        .json(&payload)
        .send()
        .await
        .context("Could not start Cloudflare asset upload session")?;
    let body = read_cf_json(resp, "Could not start Cloudflare asset upload session").await?;
    let jwt = body["result"]["jwt"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Cloudflare asset upload session response is missing `jwt`")?
        .to_owned();
    let buckets = body["result"]["buckets"]
        .as_array()
        .map(|groups| {
            groups
                .iter()
                .filter_map(|group| {
                    let hashes: Vec<String> = group
                        .as_array()?
                        .iter()
                        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                        .collect();
                    (!hashes.is_empty()).then_some(hashes)
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(UploadSession { jwt, buckets })
}

async fn upload_asset_buckets(
    client: &reqwest::Client,
    api_base: &str,
    account_id: &str,
    upload_jwt: &str,
    buckets: &[Vec<String>],
    asset_hash: &str,
    html_bytes: &[u8],
) -> Result<String> {
    let encoded_html = BASE64.encode(html_bytes);
    let mut completion_jwt: Option<String> = None;

    for bucket in buckets {
        let mut parts = Vec::with_capacity(bucket.len());
        for wanted in bucket {
            if wanted != asset_hash {
                bail!("Cloudflare requested unexpected asset hash `{wanted}`.");
            }
            parts.push(MultipartPart {
                name: wanted.as_str(),
                filename: Some(wanted.as_str()),
                content_type: "text/html; charset=utf-8",
                body: encoded_html.as_bytes(),
            });
        }
        let (content_type, body) = build_multipart(&parts)?;
        let resp = client
            .post(format!("{api_base}/accounts/{account_id}/workers/assets/upload?base64=true"))
            .header("User-Agent", USER_AGENT)
            .header("Content-Type", content_type)
            .bearer_auth(upload_jwt)
            .body(body)
            .send()
            .await
            .context("Could not upload canvas HTML to Cloudflare")?;
        let json = read_cf_json(resp, "Could not upload canvas HTML to Cloudflare").await?;
        if let Some(jwt) = json["result"]["jwt"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            completion_jwt = Some(jwt.to_owned());
        }
    }

    completion_jwt.context("Cloudflare did not return an asset completion token after upload")
}

async fn deploy_static_worker(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
    account_id: &str,
    worker_name: &str,
    completion_jwt: &str,
) -> Result<()> {
    let metadata = json!({
        "compatibility_date": COMPATIBILITY_DATE,
        "assets": {
            "jwt": completion_jwt,
            "config": {
                "html_handling": "auto-trailing-slash"
            }
        }
    });
    let metadata_bytes = serde_json::to_vec(&metadata)?;
    let (content_type, body) = build_multipart(&[MultipartPart {
        name: "metadata",
        filename: None,
        content_type: "application/json",
        body: &metadata_bytes,
    }])?;

    let resp = client
        .put(format!("{api_base}/accounts/{account_id}/workers/scripts/{worker_name}"))
        .header("User-Agent", USER_AGENT)
        .header("Content-Type", content_type)
        .bearer_auth(bearer_token)
        .body(body)
        .send()
        .await
        .context("Could not deploy canvas Worker on Cloudflare")?;
    let _ = read_cf_json(resp, "Could not deploy canvas Worker on Cloudflare").await?;
    Ok(())
}

async fn enable_workers_dev_route(
    client: &reqwest::Client,
    api_base: &str,
    bearer_token: &str,
    account_id: &str,
    worker_name: &str,
) -> Result<()> {
    let resp = client
        .post(format!("{api_base}/accounts/{account_id}/workers/scripts/{worker_name}/subdomain"))
        .header("User-Agent", USER_AGENT)
        .bearer_auth(bearer_token)
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .context("Could not enable workers.dev route on Cloudflare")?;
    let _ = read_cf_json(resp, "Could not enable workers.dev route on Cloudflare").await?;
    Ok(())
}

async fn read_cf_json(resp: reqwest::Response, action: &str) -> Result<Value> {
    let status = resp.status();
    let text = resp.text().await.with_context(|| format!("{action} (unreadable HTTP {status} response)"))?;
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() || body["success"].as_bool() == Some(false) {
        let detail = if body.is_null() {
            let trimmed: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(180).collect();
            if trimmed.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {trimmed}") }
        } else {
            cf_error_detail(status, &body)
        };
        bail!("{action}: {detail}");
    }
    Ok(body)
}

fn cf_error_detail(status: reqwest::StatusCode, body: &Value) -> String {
    if let Some(errs) = body["errors"].as_array() {
        let msgs: Vec<&str> =
            errs.iter().filter_map(|e| e["message"].as_str().map(str::trim).filter(|s| !s.is_empty())).collect();
        if !msgs.is_empty() {
            return msgs.join("; ");
        }
    }
    if let Some(msg) = body["error_description"].as_str().or_else(|| body["error"].as_str())
        && !msg.trim().is_empty()
    {
        return msg.trim().to_owned();
    }
    format!("HTTP {status}")
}

struct MultipartPart<'a> {
    name: &'a str,
    filename: Option<&'a str>,
    content_type: &'a str,
    body: &'a [u8],
}

fn build_multipart(parts: &[MultipartPart<'_>]) -> Result<(String, Vec<u8>)> {
    let mut rand_bytes = [0u8; 16];
    getrandom::fill(&mut rand_bytes).map_err(|e| anyhow::anyhow!("CSPRNG failure: {e}"))?;
    let mut boundary = String::from("----IcebowCfBoundary");
    for b in rand_bytes {
        boundary.push_str(&format!("{b:02x}"));
    }

    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(b"--");
        out.extend_from_slice(boundary.as_bytes());
        out.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
        out.extend_from_slice(part.name.as_bytes());
        out.push(b'"');
        if let Some(filename) = part.filename {
            out.extend_from_slice(b"; filename=\"");
            out.extend_from_slice(filename.as_bytes());
            out.push(b'"');
        }
        out.extend_from_slice(b"\r\nContent-Type: ");
        out.extend_from_slice(part.content_type.as_bytes());
        out.extend_from_slice(b"\r\n\r\n");
        out.extend_from_slice(part.body);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"--");
    out.extend_from_slice(boundary.as_bytes());
    out.extend_from_slice(b"--\r\n");

    Ok((format!("multipart/form-data; boundary={boundary}"), out))
}

/// First 16 bytes (32 lowercase hex characters) of the SHA-256 digest of `bytes`, matching
/// Cloudflare Workers Direct Upload manifest hash expectations.
fn asset_content_hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Derives a collision-resistant Cloudflare Worker name scoped to `(scope, producer, id)` under
/// the dedicated `icebow-canvas-` prefix so publishing a canvas can never overwrite unrelated
/// Workers (such as `icebow-auth` or `icebow-push`) or collide across sessions, punctuation
/// variants (`a_b` vs `a-b`), or long truncated IDs, while keeping the same URL on republish.
fn worker_name_for(scope: &CanvasScope, producer: &str, id: &str, title: &str) -> String {
    let scope_key = match scope.session_id() {
        None => "host".to_owned(),
        Some(session_id) => format!("session:{}", session_id.0),
    };
    let mut hasher = Sha256::new();
    hasher.update(scope_key.as_bytes());
    hasher.update([0]);
    hasher.update(producer.trim().as_bytes());
    hasher.update([0]);
    hasher.update(id.trim().as_bytes());
    let digest = hasher.finalize();
    let mut hash10 = String::with_capacity(10);
    for b in &digest[..5] {
        hash10.push_str(&format!("{b:02x}"));
    }

    let source = if !id.trim().is_empty() { id.trim() } else { title.trim() };
    let mut slug = String::with_capacity(MAX_SLUG_LEN);
    let mut last_dash = false;
    for ch in source.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            slug.push(c);
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-');
    let stripped = trimmed
        .strip_prefix(WORKER_PREFIX)
        .or_else(|| trimmed.strip_prefix("icebow-"))
        .unwrap_or(trimmed)
        .trim_matches('-');
    let capped: String = stripped.chars().take(MAX_SLUG_LEN).collect();
    let capped = capped.trim_matches('-');

    if capped.is_empty() { format!("{WORKER_PREFIX}{hash10}") } else { format!("{WORKER_PREFIX}{capped}-{hash10}") }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use icebow_proto::SessionId;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        method: String,
        path: String,
        headers: String,
        body: String,
    }

    async fn mock_cloudflare_server(
        responses: Vec<(&'static str, String)>,
    ) -> (String, Arc<Mutex<Vec<RecordedRequest>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = recorded.clone();
        let task = tokio::spawn(async move {
            for (status, resp_body) in responses {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                loop {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none()
                        && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&raw[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && raw.len() >= end + content_len
                    {
                        break;
                    }
                }
                let end = header_end.unwrap_or(raw.len());
                let head = String::from_utf8_lossy(&raw[..end]).into_owned();
                let body = String::from_utf8_lossy(&raw[end..]).into_owned();
                let first_line = head.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("").to_owned();
                let path = parts.next().unwrap_or("").to_owned();
                recorded_bg.lock().unwrap().push(RecordedRequest { method, path, headers: head, body });

                let wire = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                let _ = stream.write_all(wire.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://{addr}"), recorded, task)
    }

    #[test]
    fn worker_names_isolate_services_sessions_punctuation_and_long_ids() {
        let s1 = CanvasScope::session(SessionId("sess-1".into()));
        let s2 = CanvasScope::session(SessionId("sess-2".into()));

        let auth = worker_name_for(&s1, "agent", "auth", "Auth");
        let push = worker_name_for(&s1, "agent", "push", "Push");
        assert!(auth.starts_with("icebow-canvas-auth-"), "{auth}");
        assert!(push.starts_with("icebow-canvas-push-"), "{push}");
        assert_ne!(auth, "icebow-auth");
        assert_ne!(push, "icebow-push");

        // Same id across two sessions must not collide, and republishing the same canvas is stable.
        let d1 = worker_name_for(&s1, "agent", "dashboard", "Dashboard");
        let d1_again = worker_name_for(&s1, "agent", "dashboard", "Renamed Dashboard");
        let d2 = worker_name_for(&s2, "agent", "dashboard", "Dashboard");
        assert_eq!(d1, d1_again);
        assert_ne!(d1, d2);

        // Punctuation variants and long truncated IDs must not collide.
        let under = worker_name_for(&s1, "agent", "a_b", "AB");
        let dash = worker_name_for(&s1, "agent", "a-b", "AB");
        assert_ne!(under, dash);

        let long_a = worker_name_for(&s1, "agent", "very-long-canvas-identifier-exceeding-limit-alpha", "");
        let long_b = worker_name_for(&s1, "agent", "very-long-canvas-identifier-exceeding-limit-beta", "");
        assert_ne!(long_a, long_b);
        assert!(long_a.len() <= 63, "len {} for {long_a}", long_a.len());
        assert!(long_b.len() <= 63, "len {} for {long_b}", long_b.len());

        // Host scope differs from session scope and handles punctuation-only names.
        let host = worker_name_for(&CanvasScope::Host, "plugin", "???", "???");
        assert!(host.starts_with("icebow-canvas-"));
        assert!(host.len() <= 63);
    }

    #[test]
    fn asset_hash_is_32_lowercase_hex_chars() {
        let hash = asset_content_hash(b"<h1>hello</h1>");
        assert_eq!(hash.len(), 32);
        assert!(hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[tokio::test]
    async fn publishes_canvas_via_workers_static_assets_api_for_single_account() {
        let html = "<!doctype html><h1>Hello Canvas</h1>";
        let expected_hash = asset_content_hash(html.as_bytes());
        let expected_b64 = BASE64.encode(html.as_bytes());
        let (base, recorded, task) = mock_cloudflare_server(vec![
            (
                "200 OK",
                json!({
                    "success": true,
                    "result": [{ "id": "acc_ada", "name": "Ada's Account" }]
                })
                .to_string(),
            ),
            ("200 OK", json!({ "success": true, "result": { "subdomain": "ada-dev" } }).to_string()),
            (
                "200 OK",
                json!({
                    "success": true,
                    "result": { "jwt": "upload_jwt_1", "buckets": [[expected_hash]] }
                })
                .to_string(),
            ),
            ("201 Created", json!({ "success": true, "result": { "jwt": "completion_jwt_2" } }).to_string()),
            ("200 OK", json!({ "success": true, "result": { "id": "icebow-canvas-demo-1234567890" } }).to_string()),
            ("200 OK", json!({ "success": true, "result": { "enabled": true } }).to_string()),
        ])
        .await;

        let shared = publish_to_cloudflare_api(&base, "cf_token_99", None, None, "icebow-canvas-demo-1234567890", html)
            .await
            .expect("publish succeeds");
        task.await.unwrap();

        assert_eq!(shared.url, "https://icebow-canvas-demo-1234567890.ada-dev.workers.dev");
        assert_eq!(shared.account_name, "Ada's Account");

        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 6);
        assert_eq!((reqs[0].method.as_str(), reqs[0].path.as_str()), ("GET", "/accounts?per_page=50"));
        assert!(reqs[0].headers.to_ascii_lowercase().contains("authorization: bearer cf_token_99"));

        assert_eq!((reqs[1].method.as_str(), reqs[1].path.as_str()), ("GET", "/accounts/acc_ada/workers/subdomain"));

        assert_eq!(
            (reqs[2].method.as_str(), reqs[2].path.as_str()),
            ("POST", "/accounts/acc_ada/workers/scripts/icebow-canvas-demo-1234567890/assets-upload-session")
        );
        let manifest: Value = serde_json::from_str(&reqs[2].body).unwrap();
        assert_eq!(manifest["manifest"]["/index.html"]["hash"], expected_hash);
        assert_eq!(manifest["manifest"]["/index.html"]["size"], html.len());

        assert_eq!(
            (reqs[3].method.as_str(), reqs[3].path.as_str()),
            ("POST", "/accounts/acc_ada/workers/assets/upload?base64=true")
        );
        assert!(reqs[3].headers.to_ascii_lowercase().contains("authorization: bearer upload_jwt_1"));
        assert!(reqs[3].body.contains(&expected_b64));
        assert!(reqs[3].body.contains("Content-Type: text/html; charset=utf-8"));

        assert_eq!(
            (reqs[4].method.as_str(), reqs[4].path.as_str()),
            ("PUT", "/accounts/acc_ada/workers/scripts/icebow-canvas-demo-1234567890")
        );
        assert!(reqs[4].headers.to_ascii_lowercase().contains("authorization: bearer cf_token_99"));
        assert!(reqs[4].body.contains("completion_jwt_2"));
        assert!(!reqs[4].body.contains("main_module"));

        assert_eq!(
            (reqs[5].method.as_str(), reqs[5].path.as_str()),
            ("POST", "/accounts/acc_ada/workers/scripts/icebow-canvas-demo-1234567890/subdomain")
        );
        assert!(reqs[5].body.contains("\"enabled\":true"));
    }

    #[tokio::test]
    async fn refuses_to_guess_when_multiple_accounts_exist_without_explicit_selection() {
        let (base, _, task) = mock_cloudflare_server(vec![(
            "200 OK",
            json!({
                "success": true,
                "result": [
                    { "id": "acc_work", "name": "Acme Work" },
                    { "id": "acc_personal", "name": "Ada Personal" }
                ]
            })
            .to_string(),
        )])
        .await;

        let err =
            publish_to_cloudflare_api(&base, "cf_tok", None, None, "icebow-canvas-demo-1234567890", "<h1>hi</h1>")
                .await
                .unwrap_err()
                .to_string();
        task.await.unwrap();
        assert!(err.contains("Multiple Cloudflare accounts"), "{err}");
        assert!(err.contains("Acme Work") && err.contains("Ada Personal"), "{err}");
    }

    #[tokio::test]
    async fn skips_asset_upload_when_cloudflare_deduplicates_and_uses_explicit_account() {
        let html = "<!doctype html><p>Cached</p>";
        let (base, recorded, task) = mock_cloudflare_server(vec![
            ("200 OK", json!({ "success": true, "result": { "id": "acc_chosen", "name": "Personal" } }).to_string()),
            ("200 OK", json!({ "success": true, "result": { "subdomain": "personal-sub" } }).to_string()),
            (
                "200 OK",
                json!({
                    "success": true,
                    "result": { "jwt": "direct_completion_jwt", "buckets": [] }
                })
                .to_string(),
            ),
            ("200 OK", json!({ "success": true, "result": { "id": "icebow-canvas-cached-0123456789" } }).to_string()),
            ("200 OK", json!({ "success": true, "result": { "enabled": true } }).to_string()),
        ])
        .await;

        let shared = publish_to_cloudflare_api(
            &base,
            "cf_tok",
            None,
            Some("acc_chosen"),
            "icebow-canvas-cached-0123456789",
            html,
        )
        .await
        .expect("deduplicated publish succeeds");
        task.await.unwrap();

        assert_eq!(shared.url, "https://icebow-canvas-cached-0123456789.personal-sub.workers.dev");
        assert_eq!(shared.account_name, "Personal");
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 5);
        assert_eq!((reqs[0].method.as_str(), reqs[0].path.as_str()), ("GET", "/accounts/acc_chosen"));
        assert_eq!((reqs[1].method.as_str(), reqs[1].path.as_str()), ("GET", "/accounts/acc_chosen/workers/subdomain"));
        assert_eq!(
            (reqs[3].method.as_str(), reqs[3].path.as_str()),
            ("PUT", "/accounts/acc_chosen/workers/scripts/icebow-canvas-cached-0123456789")
        );
        assert!(reqs[3].body.contains("direct_completion_jwt"));
    }

    #[tokio::test]
    async fn guides_user_when_workers_dev_subdomain_is_not_initialized() {
        let (base, _, task) = mock_cloudflare_server(vec![
            ("200 OK", json!({ "success": true, "result": { "id": "acc_1", "name": "Ada" } }).to_string()),
            (
                "404 Not Found",
                json!({
                    "success": false,
                    "errors": [{ "code": 10007, "message": "workers.api.error.subdomain_not_found" }]
                })
                .to_string(),
            ),
        ])
        .await;

        let err = publish_to_cloudflare_api(
            &base,
            "cf_tok",
            Some("acc_1"),
            None,
            "icebow-canvas-a-0123456789",
            "<h1>hi</h1>",
        )
        .await
        .unwrap_err()
        .to_string();
        task.await.unwrap();
        assert!(err.contains("workers.dev subdomain"), "{err}");
    }

    #[tokio::test]
    async fn preserves_real_token_errors_when_cloudflare_account_exists() {
        let home = std::env::temp_dir().join(format!("icebow-cf-share-err-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = HostConnectors::open(&home).unwrap();

        // No account -> clear "not connected" message.
        let err = resolve_cloudflare_credential(&conns).await.unwrap_err().to_string();
        assert!(err.contains("Cloudflare is not connected"), "{err}");

        // Existing account with missing local secret -> surfaces actual error, not "not connected".
        let mut synced = std::collections::BTreeMap::new();
        synced.insert(
            "cloudflare:ada@acme.com".to_owned(),
            icebow_proto::SyncedConnector {
                provider: "cloudflare".to_owned(),
                label: "ada@acme.com".to_owned(),
                scopes: vec!["account.read".into(), "workers-scripts.write".into()],
                status: icebow_proto::ConnectorStatus::Connected,
                credential: icebow_proto::ConnectorCredential::OAuth,
                expires_at_ms: 0,
                updated_ms: 100,
                secret_version: 1,
                deleted: false,
                ..Default::default()
            },
        );
        conns.apply_synced_accounts(&synced).unwrap();
        let err = resolve_cloudflare_credential(&conns).await.unwrap_err().to_string();
        assert!(!err.contains("Cloudflare is not connected"), "should preserve real error, got: {err}");
        let _ = std::fs::remove_dir_all(&home);
    }
}
