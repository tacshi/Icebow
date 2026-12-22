//! Provider-specific HTTP auth header formatting and personal API key verification.

use anyhow::{Context, Result, bail};
use icebow_proto::{Bytes, ConnectorCredential};

use super::{OAUTH_HTTP_TIMEOUT, normalize_provider};
use crate::http;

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
