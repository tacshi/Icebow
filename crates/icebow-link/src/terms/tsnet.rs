//! How built-in Tailscale is set up. A page in a browser sets up that of its host.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Persisted built-in Tailscale configuration stored at `<ICEBOW_HOME>/tsnet/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsnetConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
}

impl TsnetConfig {
    /// Validates an optional Headscale / custom Tailscale control URL.
    /// Empty input returns `Ok(None)`; otherwise requires `http://` or `https://` with a non-empty
    /// host and no embedded userinfo credentials or whitespace/control characters.
    pub(crate) fn checked_control_url(raw: &str) -> Result<Option<String>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            bail!("control URL must not contain whitespace or control characters");
        }
        let parsed = url::Url::parse(trimmed).context("control URL must be a valid http:// or https:// URL")?;
        if !matches!(parsed.scheme(), "http" | "https") {
            bail!("control URL must start with http:// or https://");
        }
        if parsed.host_str().is_none_or(str::is_empty) {
            bail!("control URL must include a host name");
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            bail!("control URL must not embed credentials");
        }
        Ok(Some(trimmed.to_owned()))
    }

    /// Validates an optional Tailscale node hostname (single DNS label, <= 63 chars).
    pub(crate) fn checked_hostname(raw: &str) -> Result<Option<String>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        if trimmed.len() > 63
            || trimmed.starts_with('-')
            || trimmed.ends_with('-')
            || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            bail!("hostname must be 1-63 letters, digits, or hyphens (not starting or ending with a hyphen)");
        }
        Ok(Some(trimmed.to_ascii_lowercase()))
    }
}

pub fn validate_tsnet_control_url(raw: &str) -> Result<Option<String>> {
    TsnetConfig::checked_control_url(raw)
}

pub fn validate_tsnet_hostname(raw: &str) -> Result<Option<String>> {
    TsnetConfig::checked_hostname(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_node_is_set_up_by_is_checked_and_nothing_stands_for_the_usual() {
        for usual in ["", "  \n"] {
            assert_eq!(validate_tsnet_control_url(usual).unwrap(), None);
            assert_eq!(validate_tsnet_hostname(usual).unwrap(), None);
        }
        let url = validate_tsnet_control_url(" https://headscale.example.com:8443/ ").unwrap();
        assert_eq!(url.as_deref(), Some("https://headscale.example.com:8443/"));
        for wrong in
            ["headscale.example.com", "ftp://example.com", "https://", "https://me:pw@example.com", "https://a b"]
        {
            assert!(validate_tsnet_control_url(wrong).is_err(), "{wrong}");
        }
        assert_eq!(validate_tsnet_hostname(" Icebow-Mac ").unwrap().as_deref(), Some("icebow-mac"));
        for wrong in ["-mac", "mac-", "my mac", "mac.local", &"a".repeat(64)] {
            assert!(validate_tsnet_hostname(wrong).is_err(), "{wrong}");
        }
    }
}
