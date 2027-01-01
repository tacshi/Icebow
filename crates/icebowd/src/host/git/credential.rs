//! Host-side git credential helper (`icebowd git-credential --home <dir> <op>`).
//!
//! Resolves short-lived or stored forge credentials from `ForgeConnectors` (including OAuth tokens
//! via `HostConnectors` and `gh auth token` for GitHub) without embedding secrets in git remote URLs.

use std::{
    io::{BufRead, Write},
    path::Path,
    process::Stdio,
};

use anyhow::{Result, bail};
use icebow_proto::ForgeKind;

use crate::{
    files::forge::ForgeConnectors,
    host::plugins::{HostConnectors, enabled_plugin_forge_for_host},
};

fn parse_credential_input(reader: impl BufRead) -> (String, String) {
    let mut protocol = String::new();
    let mut host = String::new();
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            match key {
                "protocol" => protocol = value.to_owned(),
                "host" => host = value.to_owned(),
                _ => {}
            }
        }
    }
    (protocol, host)
}

async fn gh_cli_token(host: &str) -> Option<String> {
    let gh = std::env::var_os("ICEBOW_GH").filter(|v| !v.is_empty()).unwrap_or_else(|| "gh".into());
    let output = tokio::process::Command::new(gh)
        .args(["auth", "token", "--hostname", host])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!token.is_empty()).then_some(token)
}

async fn resolve_git_credential(home: &Path, protocol: &str, raw_host: &str) -> Result<Option<(String, String)>> {
    let host_lower = raw_host.trim().to_ascii_lowercase();
    let host_no_port = host_lower.split(':').next().unwrap_or(&host_lower);
    let allowed_proto = protocol.eq_ignore_ascii_case("https")
        || (protocol.eq_ignore_ascii_case("http") && matches!(host_no_port, "127.0.0.1" | "localhost"));
    if !allowed_proto || host_lower.is_empty() {
        return Ok(None);
    }

    let forges = ForgeConnectors::open(home)?;
    let connectors = HostConnectors::open(home).ok();
    if let Some(conns) = &connectors {
        forges.attach_oauth(conns.clone());
    }

    // Try exact `host` (e.g. `127.0.0.1:12345` or `git.corp:8443`) first, then host without port.
    let (lookup_host, kind) = if let Some(kind) = forges.kind_for_host(&host_lower) {
        (host_lower.as_str(), Some(kind))
    } else if let Some(kind) = forges.kind_for_host(host_no_port) {
        (host_no_port, Some(kind))
    } else if host_no_port == "github.com" {
        ("github.com", Some(ForgeKind::GitHub))
    } else if let Some((provider, git_user, scopes)) =
        enabled_plugin_forge_for_host(home, &host_lower).or_else(|| enabled_plugin_forge_for_host(home, host_no_port))
    {
        let Some(conns) = &connectors else { return Ok(None) };
        let Ok(issued) = conns.get_access_token(&provider, None, &scopes).await else {
            return Ok(None);
        };
        if git_user.contains(['\r', '\n']) || issued.access_token.contains(['\r', '\n']) {
            bail!("invalid newline in resolved git credential");
        }
        return Ok(Some((git_user, issued.access_token)));
    } else {
        return Ok(None);
    };

    let Some(kind) = kind else { return Ok(None) };
    let account = forges
        .connected()
        .into_iter()
        .find(|entry| entry.host.eq_ignore_ascii_case(lookup_host))
        .map(|entry| entry.account)
        .unwrap_or_default();

    let pair = match kind {
        ForgeKind::GitHub => {
            if let Some((tok, _)) = forges.credential_with_kind(ForgeKind::GitHub, lookup_host).await {
                Some(("x-access-token".to_owned(), tok))
            } else {
                gh_cli_token(lookup_host).await.map(|tok| ("x-access-token".to_owned(), tok))
            }
        }
        ForgeKind::GitLab => {
            forges.credential_with_kind(ForgeKind::GitLab, lookup_host).await.map(|(tok, _)| ("oauth2".to_owned(), tok))
        }
        ForgeKind::Bitbucket => {
            forges.credential_with_kind(ForgeKind::Bitbucket, lookup_host).await.map(|(tok, is_oauth)| {
                // An app password is kept with the name it goes with.
                if let Some((name, password)) = tok.split_once(':').filter(|_| !is_oauth) {
                    return (name.to_owned(), password.to_owned());
                }
                let user = if is_oauth || account.is_empty() { "x-token-auth".to_owned() } else { account.clone() };
                (user, tok)
            })
        }
        ForgeKind::Codeberg | ForgeKind::Gitea => {
            forges.credential_with_kind(kind, lookup_host).await.map(|(tok, _)| {
                let user = if account.is_empty() { "git".to_owned() } else { account.clone() };
                (user, tok)
            })
        }
        ForgeKind::Plugin | ForgeKind::Unknown => None,
    };

    let Some((user, pass)) = pair else { return Ok(None) };
    if user.contains(['\r', '\n']) || pass.contains(['\r', '\n']) {
        bail!("invalid newline in resolved git credential");
    }
    Ok(Some((user, pass)))
}

/// Entry point for `icebowd git-credential --home <path> <get|store|erase>`.
pub async fn run_git_credential(home: &Path, op: &str) -> Result<()> {
    if op != "get" {
        return Ok(());
    }
    let (protocol, host) = parse_credential_input(std::io::stdin().lock());
    if let Some((user, pass)) = resolve_git_credential(home, &protocol, &host).await? {
        let mut stdout = std::io::stdout().lock();
        writeln!(stdout, "username={user}")?;
        writeln!(stdout, "password={pass}")?;
        writeln!(stdout)?;
        stdout.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bitbucket_app_password_goes_to_git_as_the_name_and_password_it_holds() {
        let home = std::env::temp_dir().join(format!("icebow-credential-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let forges = ForgeConnectors::open(&home).unwrap();
        let asked = async || resolve_git_credential(&home, "https", "bitbucket.org").await.unwrap();
        forges.set(ForgeKind::Bitbucket, "bitbucket.org", Some("ada:app-pass"), Some("ada-lovelace")).unwrap();
        assert_eq!(asked().await, Some(("ada".to_owned(), "app-pass".to_owned())));
        forges.set(ForgeKind::Bitbucket, "bitbucket.org", Some("a-token"), Some("ada-lovelace")).unwrap();
        assert_eq!(asked().await, Some(("ada-lovelace".to_owned(), "a-token".to_owned())));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn parses_protocol_and_host_until_blank_line() {
        let input = b"protocol=https\nhost=github.com\npath=acme/web.git\n\nhost=ignored.example\n";
        let (proto, host) = parse_credential_input(&input[..]);
        assert_eq!(proto, "https");
        assert_eq!(host, "github.com");
    }
}
