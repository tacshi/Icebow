use anyhow::{Context, Result, bail};

use super::OAUTH_HTTP_TIMEOUT;
use crate::http;

const MAX_DISCOVERY_BYTES: usize = 64 * 1024;

/// Discovers OAuth 2.0 `authorization_endpoint` and `token_endpoint` from an issuer URL or domain
/// via `/.well-known/openid-configuration`.
pub(crate) async fn discover_oauth(issuer: &str) -> Result<(String, String)> {
    let trimmed = issuer.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        bail!("Enter a server address or issuer domain first.");
    }
    let base = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    validate_oauth_endpoint(&base, "issuer")?;
    let url = if base.ends_with("/.well-known/openid-configuration") {
        base
    } else {
        format!("{base}/.well-known/openid-configuration")
    };
    let parsed = reqwest::Url::parse(&url).context("Invalid OAuth discovery URL.")?;
    let pinned = resolve_safe_oauth_addrs(&parsed).await?;
    let client = http::client_no_redirect_pinned(
        OAUTH_HTTP_TIMEOUT,
        pinned.as_ref().map(|(host, addrs)| (host.as_str(), addrs.as_slice())),
    )?;
    let mut resp = client
        .get(&url)
        .header("Accept", "application/json")
        .header("User-Agent", "Icebow")
        .send()
        .await
        .with_context(|| format!("Could not reach {url}."))?;
    if resp.status().is_redirection() {
        bail!("OAuth discovery endpoint redirected ({}). Enter the sign-in URLs manually.", resp.status());
    }
    if !resp.status().is_success() {
        bail!("Could not auto-detect sign-in URLs (HTTP {}). You can enter them manually.", resp.status());
    }
    if let Some(len) = resp.content_length()
        && len as usize > MAX_DISCOVERY_BYTES
    {
        bail!("Discovery document exceeds {} KB limit.", MAX_DISCOVERY_BYTES / 1024);
    }
    let mut raw = Vec::new();
    while let Some(chunk) = resp.chunk().await.context("Failed reading discovery response.")? {
        if raw.len().saturating_add(chunk.len()) > MAX_DISCOVERY_BYTES {
            bail!("Discovery document exceeds {} KB limit.", MAX_DISCOVERY_BYTES / 1024);
        }
        raw.extend_from_slice(&chunk);
    }
    let body: serde_json::Value = serde_json::from_slice(&raw).context("Discovery response was not valid JSON.")?;
    let auth_url = body["authorization_endpoint"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Discovery document is missing `authorization_endpoint`.")?
        .to_owned();
    let token_url = body["token_endpoint"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("Discovery document is missing `token_endpoint`.")?
        .to_owned();
    validate_oauth_endpoint(&auth_url, "authorize_url")?;
    validate_oauth_endpoint(&token_url, "token_url")?;
    Ok((auth_url, token_url))
}

fn allow_loopback_oauth() -> bool {
    cfg!(test)
        || crate::current_host_overrides().is_some_and(|o| o.allow_local_oauth)
        || std::env::var("ICEBOW_ALLOW_LOCAL_OAUTH").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

async fn resolve_safe_oauth_addrs(url: &reqwest::Url) -> Result<Option<(String, Vec<std::net::SocketAddr>)>> {
    let host =
        url.host_str().context("OAuth discovery URL is missing a host")?.trim_start_matches('[').trim_end_matches(']');
    if allow_loopback_oauth() && matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return Ok(None);
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if http::is_blocked_ip(ip) {
            bail!("Refusing OAuth discovery against private/local address `{ip}`.");
        }
        return Ok(None);
    }
    if icebow_link::proxy().mode != icebow_proto::ProxyMode::None {
        return Ok(None);
    }
    let port = url.port_or_known_default().unwrap_or(443);
    let resolved: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("Could not resolve OAuth host `{host}`."))?
        .collect();
    if resolved.is_empty() {
        bail!("Could not resolve OAuth host `{host}`.");
    }
    for addr in &resolved {
        if http::is_blocked_ip(addr.ip()) {
            bail!("Refusing OAuth discovery against private/local address `{}`.", addr.ip());
        }
    }
    Ok(Some((host.to_owned(), resolved)))
}

pub(super) fn validate_oauth_endpoint(url: &str, field: &str) -> Result<()> {
    validate_oauth_endpoint_with_loopback(url, field, allow_loopback_oauth())
}

pub(super) fn validate_oauth_endpoint_with_loopback(url: &str, field: &str, allow_loopback: bool) -> Result<()> {
    let trimmed = url.trim();
    let authority_has_userinfo = trimmed
        .split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|auth| auth.contains('@'));
    if !authority_has_userinfo
        && let Ok(parsed) = reqwest::Url::parse(trimmed)
        && parsed.username().is_empty()
        && parsed.password().is_none()
    {
        let host = parsed.host_str().map(|h| h.trim_start_matches('[').trim_end_matches(']'));
        let allowed = match parsed.scheme() {
            "https" => match host {
                Some(h) if !allow_loopback => h.parse::<std::net::IpAddr>().map_or(true, |ip| !http::is_blocked_ip(ip)),
                Some(_) => true,
                None => false,
            },
            "http" => allow_loopback && matches!(host, Some("127.0.0.1" | "localhost" | "::1")),
            _ => false,
        };
        if allowed {
            return Ok(());
        }
    }
    bail!("OAuth `{field}` must use `https://` without embedded credentials.");
}
