//! Provider-specific HTTP auth header formatting and personal API key verification.

use anyhow::{Context, Result, bail};
use icebow_proto::{Bytes, ConnectorCredential};

use super::{OAUTH_HTTP_TIMEOUT, normalize_provider};
use crate::http;

/// Parses a Cloudflare API key input, accepting either a bare API token (`<token>`) or an
/// account-pinned `<account_id>:<token>` pair (useful for Account-scoped API tokens or
/// multi-account Cloudflare users).
pub(crate) fn parse_cloudflare_api_key(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim();
    if let Some((account_id, tok)) = trimmed.split_once(':') {
        let (account_id, tok) = (account_id.trim(), tok.trim());
        if !account_id.is_empty()
            && !tok.is_empty()
            && account_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return (Some(account_id), tok);
        }
    }
    (None, trimmed)
}

/// HTTP auth header `(name, value)` for a connector credential.
pub(crate) fn auth_header_for(provider: &str, credential: ConnectorCredential, token: &str) -> (&'static str, String) {
    let token = token.trim();
    match (credential, normalize_provider(provider).as_str()) {
        (ConnectorCredential::ApiKey, "linear") => ("Authorization", token.to_owned()),
        (ConnectorCredential::ApiKey, "figma") => ("X-Figma-Token", token.to_owned()),
        (ConnectorCredential::ApiKey, "discord") => {
            let raw = token.strip_prefix("Bot ").map_or(token, str::trim);
            ("Authorization", format!("Bot {raw}"))
        }
        (ConnectorCredential::ApiKey, "atlassian") => {
            if let Some((email, tok)) = token.split_once(':') {
                let encoded = Bytes(format!("{}:{}", email.trim(), tok.trim()).into_bytes()).base64();
                ("Authorization", format!("Basic {encoded}"))
            } else {
                ("Authorization", format!("Bearer {token}"))
            }
        }
        (ConnectorCredential::ApiKey, "cloudflare") => {
            let (_, tok) = parse_cloudflare_api_key(token);
            ("Authorization", format!("Bearer {tok}"))
        }
        _ => ("Authorization", format!("Bearer {token}")),
    }
}

/// Asks `provider` whose personal API key `key` is, so a mistyped key fails at once instead of on
/// first use, and the account is named after its owner. `Ok(None)` for services Icebow cannot ask
/// without a site URL (such as bare Atlassian Data Center tokens) or unknown providers.
pub(crate) async fn identify_key(provider: &str, key: &str) -> Result<Option<String>> {
    identify_key_at(&normalize_provider(provider), None, key).await
}

pub(crate) async fn identify_key_at(provider: &str, url: Option<&str>, key: &str) -> Result<Option<String>> {
    if provider == "atlassian" {
        if let Some((email, tok)) = key.trim().split_once(':') {
            let (email, tok) = (email.trim(), tok.trim());
            if email.is_empty() || tok.is_empty() {
                bail!("Paste your Atlassian API token as email:token.");
            }
            return Ok(Some(email.to_owned()));
        }
        return Ok(None);
    }
    if provider == "cloudflare" {
        return identify_cloudflare_key_at(url, key).await;
    }
    let (name, default_url) = match provider {
        "linear" => ("Linear", "https://api.linear.app/graphql"),
        "notion" => ("Notion", "https://api.notion.com/v1/users/me"),
        "figma" => ("Figma", "https://api.figma.com/v1/me"),
        "slack" => ("Slack", "https://slack.com/api/auth.test"),
        "discord" => ("Discord", "https://discord.com/api/v10/users/@me"),
        _ => return Ok(None),
    };
    let (hdr, val) = auth_header_for(provider, ConnectorCredential::ApiKey, key);
    let client = http::client(OAUTH_HTTP_TIMEOUT)?;
    let target = url.unwrap_or(default_url);
    let req = match provider {
        "linear" => client
            .post(target)
            .json(&serde_json::json!({ "query": "{ viewer { email name } organization { name urlKey } }" })),
        "slack" => client.post(target),
        "notion" => client.get(target).header("Notion-Version", "2022-06-28"),
        _ => client.get(target),
    };
    let resp = req
        .header("User-Agent", "Icebow")
        .header(hdr, val)
        .send()
        .await
        .with_context(|| format!("Could not reach {name} to check the key."))?;
    let (ok, json) = (resp.status().is_success(), resp.json::<serde_json::Value>().await.unwrap_or_default());
    let rejected = !ok
        || (provider == "linear" && json["errors"].is_array())
        || (provider == "slack" && json["ok"].as_bool() != Some(true));
    if rejected {
        bail!("{name} did not accept that key. Check that you copied all of it.");
    }
    if provider == "linear" {
        return Ok(format_linear_account_label(&json));
    }
    let fields: &[Option<&str>] = match provider {
        "notion" => &[json["person"]["email"].as_str(), json["bot"]["workspace_name"].as_str(), json["name"].as_str()],
        "figma" => &[json["email"].as_str(), json["handle"].as_str()],
        "slack" => &[json["user"].as_str(), json["team"].as_str()],
        "discord" => &[json["email"].as_str(), json["username"].as_str(), json["global_name"].as_str()],
        _ => &[],
    };
    Ok(fields.iter().flatten().map(|s| s.trim()).find(|s| !s.is_empty()).map(str::to_owned))
}

async fn identify_cloudflare_key_at(url: Option<&str>, key: &str) -> Result<Option<String>> {
    let trimmed = key.trim();
    if trimmed.contains(':') {
        let (acc, tok) = trimmed.split_once(':').unwrap_or(("", ""));
        if acc.trim().is_empty() || tok.trim().is_empty() {
            bail!("Paste your Cloudflare API token, or account_id:token.");
        }
    }
    let (pinned_account, _) = parse_cloudflare_api_key(trimmed);
    let default_url = match pinned_account {
        Some(acc_id) => format!("https://api.cloudflare.com/client/v4/accounts/{acc_id}"),
        None => "https://api.cloudflare.com/client/v4/accounts?per_page=5".to_owned(),
    };
    let target = url.unwrap_or(&default_url);
    let (hdr, val) = auth_header_for("cloudflare", ConnectorCredential::ApiKey, trimmed);
    let client = http::client(OAUTH_HTTP_TIMEOUT)?;
    let resp = client
        .get(target)
        .header("User-Agent", "Icebow")
        .header(hdr, val.clone())
        .send()
        .await
        .context("Could not reach Cloudflare to check the API token.")?;
    let (ok, json) = (resp.status().is_success(), resp.json::<serde_json::Value>().await.unwrap_or_default());
    if !ok || json["success"].as_bool() != Some(true) {
        bail!("Cloudflare did not accept that API token. Check that it is active and copied in full.");
    }
    let (account_id, label) = if let Some(accounts) = json["result"].as_array() {
        let Some(first) = accounts.first() else {
            bail!(
                "That Cloudflare token could not list any accounts. Use the \"Edit Cloudflare Workers\" template \
                 (Workers Scripts: Edit and Account Settings: Read), or paste account_id:token."
            );
        };
        let id = first["id"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let label = first["name"]
            .as_str()
            .or_else(|| first["id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        (id, label)
    } else {
        let id = json["result"]["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| pinned_account.map(str::to_owned));
        let label = json["result"]["name"]
            .as_str()
            .or_else(|| json["result"]["id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        (id, label)
    };

    // Best-effort check against the Workers Scripts endpoint (when calling the real Cloudflare API)
    // so tokens without Workers permissions fail immediately on connect rather than later on publish.
    if url.is_none()
        && let Some(acc_id) = account_id
    {
        verify_cloudflare_workers_access(&client, "https://api.cloudflare.com/client/v4", &acc_id, hdr, &val).await?;
    }

    Ok(label)
}

pub(super) async fn verify_cloudflare_workers_access(
    client: &reqwest::Client,
    api_base: &str,
    account_id: &str,
    auth_header: &str,
    auth_value: &str,
) -> Result<()> {
    let base = api_base.trim_end_matches('/');
    let resp = client
        .get(format!("{base}/accounts/{account_id}/workers/scripts"))
        .header("User-Agent", "Icebow")
        .header(auth_header, auth_value)
        .send()
        .await
        .context("Could not reach Cloudflare to check Workers permissions.")?;
    let (status, json) = (resp.status(), resp.json::<serde_json::Value>().await.unwrap_or_default());
    if !status.is_success() || json["success"].as_bool() != Some(true) {
        bail!(
            "Cloudflare accepted the token, but it cannot access Workers Scripts on this account. \
             Use the \"Edit Cloudflare Workers\" template (Workers Scripts: Edit and Account Settings: Read)."
        );
    }
    Ok(())
}

/// Formats a Linear account label with its workspace name/slug so connecting two workspaces under
/// the same email produces distinct account IDs instead of overwriting the first token.
pub(super) fn format_linear_account_label(json: &serde_json::Value) -> Option<String> {
    let who = json["data"]["viewer"]["email"]
        .as_str()
        .or_else(|| json["data"]["viewer"]["name"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let org = json["data"]["organization"]["urlKey"]
        .as_str()
        .or_else(|| json["data"]["organization"]["name"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (org, who) {
        (Some(org), Some(who)) => Some(format!("{org} · {who}")),
        (None, Some(who)) => Some(who.to_owned()),
        (Some(org), None) => Some(org.to_owned()),
        (None, None) => None,
    }
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    async fn serve_status(status: &'static str, body: &'static str) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes()).await;
            let _ = stream.shutdown().await;
            req
        });
        (format!("http://{addr}"), task)
    }

    #[tokio::test]
    async fn cloudflare_workers_access_check_accepts_200_and_rejects_403() {
        let client = http::client(OAUTH_HTTP_TIMEOUT).unwrap();
        let (base, task) = serve_status("200 OK", r#"{"success":true,"result":[]}"#).await;
        verify_cloudflare_workers_access(&client, &base, "acc_1", "Authorization", "Bearer cf_ok").await.unwrap();
        let req = task.await.unwrap();
        assert!(req.starts_with("GET /accounts/acc_1/workers/scripts "), "{req}");

        let (base, task) = serve_status(
            "403 Forbidden",
            r#"{"success":false,"errors":[{"code":10000,"message":"Authentication error"}]}"#,
        )
        .await;
        let err = verify_cloudflare_workers_access(&client, &base, "acc_1", "Authorization", "Bearer cf_ro")
            .await
            .unwrap_err()
            .to_string();
        task.await.unwrap();
        assert!(err.contains("Workers Scripts"), "{err}");
    }
}
