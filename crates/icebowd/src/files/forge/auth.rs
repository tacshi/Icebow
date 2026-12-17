//! Host-owned forge host registry and write-only Personal Access Token vault.
//!
//! Stores non-secret host entries (`kind`, `host`) in `<ICEBOW_HOME>/forges/connections.json` and
//! delegates PAT storage to Icebow's OS Keychain / DPAPI [`SecretVault`] under
//! `<ICEBOW_HOME>/forges/secrets` (masked from all plugin sandboxes; token values never cross
//! `icebow/2`).

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, bail};
use icebow_proto::{ForgeConnectionSummary, ForgeKind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::machine::vault::SecretVault;

const CONNECTIONS_FILE: &str = "connections.json";
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredForgeHost {
    kind: ForgeKind,
    host: String,
}

/// Normalizes a user-supplied forge hostname (strips scheme/trailing slash, lowercases, validates).
pub(crate) fn normalize_host(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if without_scheme.is_empty()
        || without_scheme.len() > 253
        || without_scheme.contains('/')
        || without_scheme.contains('?')
        || without_scheme.contains('#')
        || without_scheme.contains('@')
        || without_scheme.contains("..")
        || without_scheme.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        bail!("Invalid forge host `{raw}`.");
    }
    let lower = without_scheme.to_ascii_lowercase();
    if !lower.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':')) {
        bail!("Invalid forge host `{raw}`.");
    }
    Ok(lower)
}

fn vault_namespace(kind: ForgeKind) -> String {
    format!("forge-{}", kind.as_str())
}

fn host_secret_key(host: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(host.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::from("host_");
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Thread-safe registry of configured forge hosts and their write-only PATs in the OS Keychain.
pub(crate) struct ForgeConnections {
    dir: PathBuf,
    vault: SecretVault,
    hosts: Mutex<Vec<StoredForgeHost>>,
}

impl ForgeConnections {
    pub(crate) fn open(home: &Path) -> Result<Arc<Self>> {
        let dir = home.join("forges");
        std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        let vault = SecretVault::open(&dir)?;
        let hosts: Vec<StoredForgeHost> = crate::machine::read_json_or_set_aside(&dir.join(CONNECTIONS_FILE));
        Ok(Arc::new(Self { dir, vault, hosts: Mutex::new(hosts) }))
    }

    /// Registers `(kind, host)` and optionally stores (`Some(non_empty)`) or clears (`Some("")`)
    /// its token in the OS Keychain. Passing `token: None` registers the host without altering any
    /// existing token.
    pub(crate) fn set(
        &self,
        kind: ForgeKind,
        raw_host: &str,
        token: Option<&str>,
    ) -> Result<Vec<ForgeConnectionSummary>> {
        let host = normalize_host(raw_host)?;
        ensure_kind_serves(kind, &host)?;
        let key = host_secret_key(&host);
        if let Some(tok) = token {
            let cleaned = tok.trim();
            self.vault.set(&vault_namespace(kind), &key, (!cleaned.is_empty()).then_some(cleaned))?;
        }
        {
            let mut guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = guard.iter_mut().find(|h| h.host == host) {
                let before = std::mem::replace(&mut existing.kind, kind);
                if before != kind {
                    let _ = self.vault.set(&vault_namespace(before), &key, None);
                }
            } else {
                guard.push(StoredForgeHost { kind, host });
                guard.sort_by(|a, b| a.kind.as_str().cmp(b.kind.as_str()).then(a.host.cmp(&b.host)));
            }
            self.save_hosts(&guard)?;
        }
        Ok(self.list())
    }

    /// Removes `(kind, host)` from the registry and deletes any stored token from the Keychain.
    pub(crate) fn remove(&self, kind: ForgeKind, raw_host: &str) -> Result<Vec<ForgeConnectionSummary>> {
        let host = normalize_host(raw_host)?;
        let ns = vault_namespace(kind);
        let key = host_secret_key(&host);
        let _ = self.vault.set(&ns, &key, None);
        {
            let mut guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
            guard.retain(|h| !(h.kind == kind && h.host == host));
            self.save_hosts(&guard)?;
        }
        Ok(self.list())
    }

    /// Lists all configured forge hosts with write-only `configured` status (never exposing tokens).
    pub(crate) fn list(&self) -> Vec<ForgeConnectionSummary> {
        // Looking for a token locks the hosts as well.
        let hosts = self.hosts.lock().unwrap_or_else(|p| p.into_inner()).clone();
        hosts
            .into_iter()
            .map(|StoredForgeHost { kind, host }| ForgeConnectionSummary {
                kind,
                configured: self.has_token(kind, &host),
                host,
            })
            .collect()
    }

    /// Returns whether a token is stored (or available via environment fallback) for `(kind, host)`.
    pub(crate) fn has_token(&self, kind: ForgeKind, host: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        self.vault.is_configured(&vault_namespace(kind), &host_secret_key(&host))
            || self.env_token(kind, &host).is_some()
    }

    /// Reads the PAT for `(kind, host)` from the OS Keychain, falling back to environment variables.
    pub(crate) fn token_for(&self, kind: ForgeKind, host: &str) -> Option<String> {
        let host = host.trim().to_ascii_lowercase();
        let ns = vault_namespace(kind);
        let key = host_secret_key(&host);
        if let Ok(Some(tok)) = self.vault.get(&ns, &key)
            && !tok.trim().is_empty()
        {
            return Some(tok);
        }
        self.env_token(kind, &host)
    }

    /// A token from the environment names no host, so it is only sent to the one it must be for: the
    /// forge's own, or the single Gitea host there is.
    fn env_token(&self, kind: ForgeKind, host: &str) -> Option<String> {
        let meant = match public_host(kind) {
            Some(public) => host == public,
            None => {
                let guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
                let mut of_kind = guard.iter().filter(|h| h.kind == kind);
                of_kind.next().is_some_and(|only| only.host == host) && of_kind.next().is_none()
            }
        };
        meant.then(|| env_token_for(kind)).flatten()
    }

    /// Returns the registered `ForgeKind` for a custom/self-hosted domain, if configured.
    pub(crate) fn kind_for_host(&self, host: &str) -> Option<ForgeKind> {
        let lower = host.trim().to_ascii_lowercase();
        let guard = self.hosts.lock().unwrap_or_else(|p| p.into_inner());
        guard.iter().find(|h| h.host == lower).map(|h| h.kind)
    }

    fn save_hosts(&self, hosts: &[StoredForgeHost]) -> Result<()> {
        std::fs::create_dir_all(&self.dir).with_context(|| format!("could not create {}", self.dir.display()))?;
        let dst = self.dir.join(CONNECTIONS_FILE);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!("connections.tmp.{}.{seq}", std::process::id()));
        let text = serde_json::to_string_pretty(hosts)?;
        std::fs::write(&tmp, format!("{text}\n"))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }
}

/// The host everyone's repositories of `kind` are on; none for Gitea, which people run themselves.
fn public_host(kind: ForgeKind) -> Option<&'static str> {
    match kind {
        ForgeKind::GitHub => Some("github.com"),
        ForgeKind::GitLab => Some("gitlab.com"),
        ForgeKind::Codeberg => Some("codeberg.org"),
        ForgeKind::Bitbucket => Some("bitbucket.org"),
        ForgeKind::Gitea | ForgeKind::Unknown => None,
    }
}

/// Refuses a host that `kind` does not serve, which would be sent a token meant for another.
fn ensure_kind_serves(kind: ForgeKind, host: &str) -> Result<()> {
    if matches!(kind, ForgeKind::GitHub | ForgeKind::Unknown) {
        bail!("Icebow signs in to {} without a token here.", kind.display_name());
    }
    let known = [ForgeKind::GitHub, ForgeKind::GitLab, ForgeKind::Codeberg, ForgeKind::Bitbucket];
    if let Some(of) = known.into_iter().find(|known| public_host(*known) == Some(host))
        && of != kind
    {
        bail!("{host} is {}, not {}.", of.display_name(), kind.display_name());
    }
    if let (ForgeKind::Codeberg | ForgeKind::Bitbucket, Some(only)) = (kind, public_host(kind))
        && host != only
    {
        bail!("{} is only at {only}. Add a server of your own as Gitea or GitLab.", kind.display_name());
    }
    Ok(())
}

fn env_token_for(kind: ForgeKind) -> Option<String> {
    let vars: &[&str] = match kind {
        ForgeKind::GitLab => &["ICEBOW_GITLAB_TOKEN", "GITLAB_TOKEN"],
        ForgeKind::Gitea => &["ICEBOW_GITEA_TOKEN", "GITEA_TOKEN"],
        ForgeKind::Codeberg => &["ICEBOW_CODEBERG_TOKEN", "CODEBERG_TOKEN"],
        ForgeKind::Bitbucket => &["ICEBOW_BITBUCKET_TOKEN", "BITBUCKET_TOKEN"],
        ForgeKind::GitHub | ForgeKind::Unknown => &[],
    };
    for name in vars {
        if let Ok(val) = std::env::var(name)
            && !val.trim().is_empty()
        {
            return Some(val.trim().to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_connections_normalizes_hosts_persists_entries_and_hides_tokens_in_summaries() {
        let home = std::env::temp_dir().join(format!("icebow-forge-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnections::open(&home).unwrap();

        let list = conns.set(ForgeKind::GitLab, "https://Git.Corp.Internal/", Some("glpat-secret-123")).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, ForgeKind::GitLab);
        assert_eq!(list[0].host, "git.corp.internal");
        assert!(list[0].configured);
        assert_eq!(conns.kind_for_host("git.corp.internal"), Some(ForgeKind::GitLab));
        assert_eq!(conns.token_for(ForgeKind::GitLab, "git.corp.internal").as_deref(), Some("glpat-secret-123"));

        // connections.json must never contain the token value.
        let on_disk = std::fs::read_to_string(home.join("forges/connections.json")).unwrap();
        assert!(!on_disk.contains("glpat-secret-123"));

        // Reopening reloads both host registry and stored token.
        let reloaded = ForgeConnections::open(&home).unwrap();
        assert_eq!(reloaded.kind_for_host("git.corp.internal"), Some(ForgeKind::GitLab));
        assert_eq!(reloaded.token_for(ForgeKind::GitLab, "git.corp.internal").as_deref(), Some("glpat-secret-123"));

        // Removing clears both host entry and token.
        let after = reloaded.remove(ForgeKind::GitLab, "git.corp.internal").unwrap();
        assert!(after.is_empty());
        assert_eq!(reloaded.kind_for_host("git.corp.internal"), None);
        assert_eq!(reloaded.token_for(ForgeKind::GitLab, "git.corp.internal"), None);

        // A host is served by one kind: changing it forgets the token kept for the other.
        reloaded.set(ForgeKind::GitLab, "git.corp.internal", Some("glpat-secret-123")).unwrap();
        reloaded.set(ForgeKind::Gitea, "git.corp.internal", None).unwrap();
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.token_for(ForgeKind::GitLab, "git.corp.internal"), None);
        assert!(reloaded.set(ForgeKind::GitHub, "github.com", Some("t")).is_err());
        assert!(reloaded.set(ForgeKind::Gitea, "gitlab.com", Some("t")).is_err());
        assert!(reloaded.set(ForgeKind::Bitbucket, "git.corp.internal", Some("t")).is_err());

        // A registry that cannot be read is kept aside, not overwritten by the next save.
        std::fs::write(home.join("forges/connections.json"), "{ not json").unwrap();
        assert!(ForgeConnections::open(&home).unwrap().list().is_empty());
        let aside = std::fs::read_to_string(home.join("forges/connections.json.unreadable")).unwrap();
        assert_eq!(aside, "{ not json");

        assert!(normalize_host("https://bad host/path").is_err());
        assert!(normalize_host("../etc").is_err());

        let _ = std::fs::remove_dir_all(&home);
    }
}
