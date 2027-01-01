//! Host-owned forge host registry and write-only credential vault.
//!
//! Stores non-secret host entries (`kind`, `host`, `account`, LWW sync timestamps/versions) and
//! deletion tombstones in `<ICEBOW_HOME>/forges/connections.json`, and delegates secret storage to
//! Icebow's OS Keychain / DPAPI [`SecretVault`] under `<ICEBOW_HOME>/forges/secrets` (masked from
//! all plugin sandboxes; secrets are never written to `shared_config.json` and are only relayed
//! strictly in memory between paired hosts' vaults over encrypted `icebow/2`).

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{ForgeCliStatus, ForgeConnectionSummary, ForgeKind, ForgeSecretEntry, SyncedForge};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::rest::SignIn;
use crate::machine::vault::SecretVault;

const CONNECTIONS_FILE: &str = "connections.json";
const VERIFY_TIMEOUT: Duration = Duration::from_secs(12);
/// `gh auth status` asks GitHub, and may first renew its token: seconds through a slow proxy.
/// Apps wait a little longer than this for the answer.
const CLI_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const CLI_IMPORT_TIMEOUT: Duration = Duration::from_secs(5);
const CLI_LOGIN_CODE_TIMEOUT: Duration = Duration::from_secs(15);
const CLI_LOGIN_WAIT: Duration = Duration::from_secs(15 * 60);
const GITHUB_DEVICE_URL: &str = "https://github.com/login/device";
static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredForgeHost {
    kind: ForgeKind,
    host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    account: String,
    #[serde(default)]
    updated_ms: u64,
    /// When the newest of its keys was given, here or on another computer: 0 for none.
    #[serde(default)]
    secret_version: u64,
    /// The same of the key kept here.
    #[serde(default)]
    local_secret_version: u64,
}

impl StoredForgeHost {
    /// Notes that its key was given here at `now_ms`, or taken away. A key's version is its time, so
    /// that one given after another was removed is newer than that one wherever it still is.
    fn key_given(&mut self, now_ms: u64, given: bool) {
        let newer = now_ms.max(self.secret_version.max(self.local_secret_version).saturating_add(1));
        self.secret_version = if given { newer } else { 0 };
        self.local_secret_version = self.secret_version;
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ForgeRegistry {
    #[serde(default)]
    hosts: Vec<StoredForgeHost>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    tombstones: BTreeMap<String, u64>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1)).max(1)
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

/// The OAuth provider id a public code host signs in with through a browser, if it has one.
pub(crate) fn oauth_provider_for(kind: ForgeKind, host: &str) -> Option<&'static str> {
    let provider = match kind {
        ForgeKind::GitLab => "gitlab",
        ForgeKind::Bitbucket => "bitbucket",
        ForgeKind::Codeberg => "codeberg",
        ForgeKind::GitHub | ForgeKind::Gitea | ForgeKind::Plugin | ForgeKind::Unknown => return None,
    };
    (public_host(kind) == Some(host)).then_some(provider)
}

/// Hands out short-lived browser sign-in tokens for public code hosts; implemented by the host's
/// OAuth connection store so forge calls refresh expiring tokens without keeping them here.
pub(crate) trait ForgeOAuthSource: Send + Sync {
    /// The name of an account at `provider` that is signed in here, if there is one.
    fn account(&self, provider: &str) -> Option<String>;
    fn access_token<'a>(
        &'a self,
        provider: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>;
}

/// Thread-safe registry of configured forge hosts and their write-only credentials in OS Keychain.
pub(crate) struct ForgeConnectors {
    dir: PathBuf,
    vault: SecretVault,
    state: Mutex<ForgeRegistry>,
    oauth: std::sync::OnceLock<Arc<dyn ForgeOAuthSource>>,
    cli_login: Mutex<Option<tokio::task::AbortHandle>>,
    /// Who each forge CLI last said is signed in, for when a check cannot finish.
    cli_accounts: Mutex<BTreeMap<String, String>>,
}

impl ForgeConnectors {
    pub(crate) fn open(home: &Path) -> Result<Arc<Self>> {
        let dir = home.join("forges");
        std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        let vault = SecretVault::open(&dir)?;
        let registry: ForgeRegistry = crate::machine::read_json_or_set_aside(&dir.join(CONNECTIONS_FILE));
        Ok(Arc::new(Self {
            dir,
            vault,
            state: Mutex::new(registry),
            oauth: std::sync::OnceLock::new(),
            cli_login: Mutex::new(None),
            cli_accounts: Mutex::default(),
        }))
    }

    /// Lets public code hosts use accounts connected through browser sign-in.
    pub(crate) fn attach_oauth(&self, source: Arc<dyn ForgeOAuthSource>) {
        let _ = self.oauth.set(source);
    }

    /// The credential to send to `(kind, host)` and whether it came from OAuth (`true`) rather
    /// than a personal access token or environment variable (`false`).
    pub(crate) async fn credential_with_kind(&self, kind: ForgeKind, host: &str) -> Option<(String, bool)> {
        if let Some(tok) = self.token_for(kind, host) {
            return Some((tok, false));
        }
        let host = host.trim().to_ascii_lowercase();
        let provider = oauth_provider_for(kind, &host)?;
        self.oauth.get()?.access_token(provider).await.map(|tok| (tok, true))
    }

    /// The credential to send to `(kind, host)`: a saved sign-in key or environment token first,
    /// otherwise a fresh access token from an account connected through browser sign-in.
    pub(crate) async fn credential_for(&self, kind: ForgeKind, host: &str) -> Option<String> {
        self.credential_with_kind(kind, host).await.map(|(tok, _)| tok)
    }

    /// Registers `(kind, host)` and optionally stores (`Some(non_empty)`) or clears (`Some("")`)
    /// its sign-in key in the OS Keychain. Passing `token: None` registers the host without
    /// altering any existing secret.
    pub(crate) fn set(
        &self,
        kind: ForgeKind,
        raw_host: &str,
        token: Option<&str>,
        account: Option<&str>,
    ) -> Result<Vec<ForgeConnectionSummary>> {
        let host = normalize_host(raw_host)?;
        ensure_kind_serves(kind, &host)?;
        let key = host_secret_key(&host);
        let token_written = token.map(|t| !t.trim().is_empty());
        if let Some(tok) = token {
            let cleaned = tok.trim();
            self.vault.set(&vault_namespace(kind), &key, (!cleaned.is_empty()).then_some(cleaned))?;
        }
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let prev_tomb = guard.tombstones.remove(&host).unwrap_or(0);
            if let Some(existing) = guard.hosts.iter_mut().find(|h| h.host == host) {
                let ts = bump_ms(existing.updated_ms.max(prev_tomb));
                let before = std::mem::replace(&mut existing.kind, kind);
                if before != kind {
                    let _ = self.vault.set(&vault_namespace(before), &key, None);
                    if token.is_none() {
                        existing.key_given(ts, false);
                    }
                }
                existing.updated_ms = ts;
                if let Some(acc) = account {
                    existing.account = acc.trim().to_owned();
                }
                if let Some(given) = token_written {
                    existing.key_given(ts, given);
                }
            } else {
                let ts = bump_ms(prev_tomb);
                let mut added = StoredForgeHost {
                    kind,
                    host,
                    account: account.map(|a| a.trim().to_owned()).unwrap_or_default(),
                    updated_ms: ts,
                    secret_version: 0,
                    local_secret_version: 0,
                };
                added.key_given(ts, token_written == Some(true));
                guard.hosts.push(added);
                guard.hosts.sort_by(|a, b| a.kind.as_str().cmp(b.kind.as_str()).then(a.host.cmp(&b.host)));
            }
            self.save_locked(&guard)?;
        }
        Ok(self.list())
    }

    /// Removes `(kind, host)` from the registry and deletes any stored key from the Keychain,
    /// recording a tombstone so paired hosts remove it too.
    pub(crate) fn remove(&self, kind: ForgeKind, raw_host: &str) -> Result<Vec<ForgeConnectionSummary>> {
        let host = normalize_host(raw_host)?;
        let ns = vault_namespace(kind);
        let key = host_secret_key(&host);
        let _ = self.vault.set(&ns, &key, None);
        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let prev_ts = guard
                .hosts
                .iter()
                .find(|h| h.kind == kind && h.host == host)
                .map(|h| h.updated_ms)
                .unwrap_or(0)
                .max(guard.tombstones.get(&host).copied().unwrap_or(0));
            guard.hosts.retain(|h| !(h.kind == kind && h.host == host));
            guard.tombstones.insert(host, bump_ms(prev_ts));
            self.save_locked(&guard)?;
        }
        Ok(self.list())
    }

    /// Lists all configured forge hosts with write-only `configured` status (never exposing tokens).
    pub(crate) fn list(&self) -> Vec<ForgeConnectionSummary> {
        let hosts = self.state.lock().unwrap_or_else(|p| p.into_inner()).hosts.clone();
        hosts
            .into_iter()
            .map(|entry| {
                let has_vault = self.vault.is_configured(&vault_namespace(entry.kind), &host_secret_key(&entry.host));
                let configured = has_vault || self.env_token(entry.kind, &entry.host).is_some();
                ForgeConnectionSummary {
                    kind: entry.kind,
                    host: entry.host,
                    configured,
                    account: entry.account,
                    secret_version: if has_vault { entry.local_secret_version.max(1) } else { 0 },
                }
            })
            .collect()
    }

    /// The code hosts something can be asked of here, GitHub aside: those with a sign-in key, and
    /// the public ones with an account connected through browser sign-in or a token in the
    /// environment, which [`Self::list`] does not know of.
    pub(crate) fn connected(&self) -> Vec<ForgeConnectionSummary> {
        let mut all: Vec<_> = self.list().into_iter().filter(|on| on.configured).collect();
        for kind in [ForgeKind::GitLab, ForgeKind::Codeberg, ForgeKind::Bitbucket] {
            let Some(host) = public_host(kind).filter(|host| all.iter().all(|on| on.host != *host)) else { continue };
            let signed_in = || self.oauth.get()?.account(oauth_provider_for(kind, host)?);
            let in_env = || self.env_token(kind, host).map(|_| String::new());
            if let Some(account) = in_env().or_else(signed_in) {
                let host = host.to_owned();
                all.push(ForgeConnectionSummary { kind, host, configured: true, account, secret_version: 0 });
            }
        }
        all
    }

    pub(crate) async fn github_status(&self) -> ForgeCliStatus {
        self.remembering_account(probe_one_cli(ForgeKind::GitHub, "github.com", "gh").await)
    }

    /// Notes who `status` says is signed in, or says who last was when its check could not finish.
    fn remembering_account(&self, mut status: ForgeCliStatus) -> ForgeCliStatus {
        let mut known = self.cli_accounts.lock().unwrap_or_else(|p| p.into_inner());
        match status.signed_in() {
            Some(true) => {
                known.insert(status.cli.clone(), status.account.clone());
            }
            Some(false) => {
                known.remove(&status.cli);
            }
            None if status.account.is_empty() => {
                status.account = known.get(&status.cli).cloned().unwrap_or_default();
            }
            None => {}
        }
        status
    }

    /// GitHub, which is signed in to through its CLI, unless that is missing or says no one is.
    pub(crate) async fn github(&self) -> Option<ForgeConnectionSummary> {
        let gh = self.github_status().await;
        let signed_in = gh.signed_in() != Some(false);
        let ForgeCliStatus { kind, host, account, .. } = gh;
        signed_in.then_some(ForgeConnectionSummary { kind, host, configured: true, account, secret_version: 0 })
    }

    /// Reads the token for `(kind, host)` from the OS Keychain, falling back to environment vars.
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

    /// Builds the non-secret LWW snapshot included in `SharedConfig`.
    pub(crate) fn synced_snapshot(&self) -> BTreeMap<String, SyncedForge> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = BTreeMap::new();
        for entry in &guard.hosts {
            out.insert(
                entry.host.clone(),
                SyncedForge {
                    updated_ms: entry.updated_ms.max(1),
                    kind: entry.kind,
                    account: entry.account.clone(),
                    has_secret: entry.secret_version > 0,
                    secret_version: entry.secret_version,
                    deleted: false,
                },
            );
        }
        for (host, ts) in &guard.tombstones {
            if !out.contains_key(host) && *ts > 0 {
                out.insert(host.clone(), SyncedForge { updated_ms: *ts, deleted: true, ..Default::default() });
            }
        }
        out
    }

    /// Applies incoming non-secret forge metadata and tombstones using LWW timestamps.
    /// Returns `true` if local registry state changed.
    pub(crate) fn apply_synced(&self, incoming: &BTreeMap<String, SyncedForge>) -> Result<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for (raw_host, entry) in incoming {
            if entry.updated_ms == 0 {
                continue;
            }
            let Ok(host) = normalize_host(raw_host) else { continue };
            let local_idx = guard.hosts.iter().position(|h| h.host == host);
            let local_ts = local_idx
                .map(|i| guard.hosts[i].updated_ms)
                .unwrap_or(0)
                .max(guard.tombstones.get(&host).copied().unwrap_or(0));
            if entry.updated_ms <= local_ts {
                continue;
            }
            if entry.deleted {
                if let Some(idx) = local_idx {
                    let removed = guard.hosts.remove(idx);
                    let _ = self.vault.set(&vault_namespace(removed.kind), &host_secret_key(&host), None);
                }
                guard.tombstones.insert(host, entry.updated_ms);
                changed = true;
                continue;
            }
            if ensure_kind_serves(entry.kind, &host).is_err() {
                continue;
            }
            guard.tombstones.remove(&host);
            let next_sv = if entry.has_secret { entry.secret_version } else { 0 };
            if let Some(idx) = local_idx {
                let existing = &mut guard.hosts[idx];
                if existing.kind != entry.kind {
                    let _ = self.vault.set(&vault_namespace(existing.kind), &host_secret_key(&host), None);
                    existing.kind = entry.kind;
                    existing.local_secret_version = 0;
                }
                if !entry.has_secret {
                    let _ = self.vault.set(&vault_namespace(existing.kind), &host_secret_key(&host), None);
                    existing.local_secret_version = 0;
                }
                existing.account = entry.account.clone();
                existing.updated_ms = entry.updated_ms;
                existing.secret_version = next_sv;
            } else {
                guard.hosts.push(StoredForgeHost {
                    kind: entry.kind,
                    host,
                    account: entry.account.clone(),
                    updated_ms: entry.updated_ms,
                    secret_version: next_sv,
                    local_secret_version: 0,
                });
            }
            changed = true;
        }
        if changed {
            guard.hosts.sort_by(|a, b| a.kind.as_str().cmp(b.kind.as_str()).then(a.host.cmp(&b.host)));
            self.save_locked(&guard)?;
        }
        Ok(changed)
    }

    /// Exports requested vault-stored forge tokens for encrypted in-memory sync to a paired host.
    /// Environment-variable tokens are intentionally excluded (they stay machine-local).
    pub(crate) fn export_secrets(&self, hosts: &[String]) -> Vec<ForgeSecretEntry> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::new();
        for raw in hosts {
            let Ok(host) = normalize_host(raw) else { continue };
            let Some(entry) = guard.hosts.iter().find(|h| h.host == host) else { continue };
            if entry.local_secret_version == 0 {
                continue;
            }
            let Ok(Some(token)) = self.vault.get(&vault_namespace(entry.kind), &host_secret_key(&host)) else {
                continue;
            };
            if token.trim().is_empty() {
                continue;
            }
            out.push(ForgeSecretEntry {
                kind: entry.kind,
                host,
                secret_version: entry.local_secret_version,
                token,
                account: entry.account.clone(),
            });
        }
        out
    }

    /// Imports forge tokens received from a paired host into this host's OS Keychain when newer
    /// than the locally stored version and matching an active (non-tombstoned) synced host.
    pub(crate) fn import_secrets(&self, entries: &[ForgeSecretEntry]) -> Result<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for entry in entries {
            if entry.secret_version == 0 || entry.token.trim().is_empty() {
                continue;
            }
            let Ok(host) = normalize_host(&entry.host) else { continue };
            if ensure_kind_serves(entry.kind, &host).is_err() || guard.tombstones.contains_key(&host) {
                continue;
            }
            let Some(local) = guard.hosts.iter_mut().find(|h| h.host == host && h.kind == entry.kind) else {
                continue;
            };
            // One taken away since, by who did so on any computer, does not come back from another, nor does
            // one that another is known to have taken the place of.
            let is_here = entry.secret_version <= local.local_secret_version;
            if local.secret_version == 0 || is_here || entry.secret_version < local.secret_version {
                continue;
            }
            self.vault.set(&vault_namespace(entry.kind), &host_secret_key(&host), Some(entry.token.trim()))?;
            local.local_secret_version = entry.secret_version;
            local.secret_version = local.secret_version.max(entry.secret_version);
            if local.account.is_empty() && !entry.account.trim().is_empty() {
                local.account = entry.account.trim().to_owned();
            }
            changed = true;
        }
        if changed {
            self.save_locked(&guard)?;
        }
        Ok(changed)
    }

    /// Verifies a forge sign-in key against the service's user endpoint and returns the verified
    /// account username/label.
    pub(crate) async fn verify_connection(
        &self,
        kind: ForgeKind,
        raw_host: &str,
        token: Option<&str>,
    ) -> Result<String> {
        let host = normalize_host(raw_host)?;
        ensure_kind_serves(kind, &host)?;
        let tok = match token.map(str::trim).filter(|s| !s.is_empty()) {
            Some(t) => t.to_owned(),
            None => self.token_for(kind, &host).context("No sign-in key is saved for this service.")?,
        };
        let client = crate::http::client(VERIFY_TIMEOUT)?;
        let (at, sign_in) = match kind {
            ForgeKind::GitLab => (format!("https://{host}/api/v4/user"), SignIn::Bearer(tok)),
            ForgeKind::Codeberg | ForgeKind::Gitea => (format!("https://{host}/api/v1/user"), SignIn::Token(tok)),
            ForgeKind::Bitbucket => ("https://api.bitbucket.org/2.0/user".to_owned(), SignIn::pair_or_bearer(&tok)),
            ForgeKind::GitHub | ForgeKind::Plugin | ForgeKind::Unknown => {
                bail!("Icebow cannot verify {} keys here.", kind.display_name());
            }
        };
        let req = sign_in.on(client.get(at).header("User-Agent", "Icebow"));
        let resp = req
            .send()
            .await
            .with_context(|| format!("Could not reach {host}. Check the server address and try again."))?;
        let status = resp.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            bail!("That sign-in key was rejected. Check that it is valid and has the required access.");
        }
        if !status.is_success() {
            bail!("Could not verify with {host} (HTTP {status}).");
        }
        let body: serde_json::Value = resp.json().await.context("Unexpected response from server.")?;
        let account = match kind {
            ForgeKind::GitLab => body["username"].as_str().or_else(|| body["name"].as_str()),
            ForgeKind::Codeberg | ForgeKind::Gitea => {
                body["login"].as_str().or_else(|| body["username"].as_str()).or_else(|| body["full_name"].as_str())
            }
            ForgeKind::Bitbucket => body["username"].as_str().or_else(|| body["display_name"].as_str()),
            ForgeKind::GitHub | ForgeKind::Plugin | ForgeKind::Unknown => None,
        }
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&host)
        .to_owned();

        if token.is_none() {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(existing) = guard.hosts.iter_mut().find(|h| h.kind == kind && h.host == host)
                && existing.account != account
            {
                existing.account = account.clone();
                let _ = self.save_locked(&guard);
            }
        }
        Ok(account)
    }

    /// Probes locally installed forge CLIs (`gh`, `glab`) and reports whether they are signed in.
    pub(crate) async fn probe_cli(&self) -> Vec<ForgeCliStatus> {
        let (gh, glab) = tokio::join!(self.github_status(), probe_one_cli(ForgeKind::GitLab, "gitlab.com", "glab"));
        vec![gh, self.remembering_account(glab)]
    }

    /// Imports an authenticated CLI login (currently `glab auth token`) into the forge vault.
    pub(crate) async fn import_cli(
        &self,
        kind: ForgeKind,
        raw_host: &str,
    ) -> Result<(Vec<ForgeConnectionSummary>, String)> {
        if kind != ForgeKind::GitLab {
            bail!("CLI sign-in import is only available for GitLab.");
        }
        let host = normalize_host(raw_host)?;
        ensure_kind_serves(kind, &host)?;
        let mut cmd = cli_command("glab");
        cmd.args(["auth", "token", "--hostname", &host]);
        let output = tokio::time::timeout(CLI_IMPORT_TIMEOUT, cmd.output())
            .await
            .context("Timed out waiting for GitLab CLI.")?
            .context("GitLab CLI (`glab`) is not installed on this computer.")?;
        if !output.status.success() {
            bail!("GitLab CLI is not signed in to {host}. Run `glab auth login` first.");
        }
        let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if token.is_empty() {
            bail!("GitLab CLI did not return a sign-in credential for {host}.");
        }
        let account = self.verify_connection(kind, &host, Some(&token)).await?;
        let list = self.set(kind, &host, Some(&token), Some(&account))?;
        Ok((list, account))
    }

    /// Starts `gh auth login --web` and returns its one-time device code and the page to enter it
    /// on, which any device can open. The CLI keeps waiting in the background for approval.
    pub(crate) async fn start_cli_login(&self, kind: ForgeKind) -> Result<(String, String)> {
        if kind != ForgeKind::GitHub {
            bail!("Browser sign-in through a CLI is only available for GitHub.");
        }
        use tokio::io::{AsyncBufReadExt, BufReader};
        if let Some(prev) = self.cli_login.lock().unwrap_or_else(|p| p.into_inner()).take() {
            prev.abort();
        }
        let mut cmd = cli_command("gh");
        // No `--git-protocol`: it would change how Git talks to GitHub for every account here.
        cmd.args(["auth", "login", "--web", "--hostname", "github.com"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("GitHub CLI is not installed on this computer.")
            } else {
                anyhow::anyhow!("Could not start GitHub sign-in: {err}")
            }
        })?;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        for pipe in [
            child.stdout.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
            child.stderr.take().map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
        ]
        .into_iter()
        .flatten()
        {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let _ = tx.send(line);
                }
            });
        }
        drop(tx);
        let mut stdin = child.stdin.take();
        let found = tokio::time::timeout(CLI_LOGIN_CODE_TIMEOUT, async {
            let mut code = None;
            let mut url = None;
            while let Some(line) = rx.recv().await {
                if code.is_none() {
                    code = parse_device_code(&line);
                }
                if url.is_none() {
                    url = line.split_whitespace().find(|w| w.starts_with("https://")).map(str::to_owned);
                }
                if line.to_ascii_lowercase().contains("press enter")
                    && let Some(input) = stdin.as_mut()
                {
                    use tokio::io::AsyncWriteExt as _;
                    let _ = input.write_all(b"\n").await;
                }
                if let Some(code) = &code
                    && (url.is_some() || line.to_ascii_lowercase().contains("press enter"))
                {
                    return Some((code.clone(), url.clone()));
                }
            }
            code.map(|c| (c, url))
        })
        .await;
        let Ok(Some((code, url))) = found else {
            let _ = child.start_kill();
            bail!("GitHub CLI did not give a sign-in code. Try again.");
        };
        let task = tokio::spawn(async move {
            let _keep_stdin = stdin;
            // Drain the remaining output so the CLI never blocks on a full pipe.
            let drain = async { while rx.recv().await.is_some() {} };
            let _ = tokio::time::timeout(CLI_LOGIN_WAIT, async { tokio::join!(drain, child.wait()) }).await;
        });
        *self.cli_login.lock().unwrap_or_else(|p| p.into_inner()) = Some(task.abort_handle());
        Ok((code, url.unwrap_or_else(|| GITHUB_DEVICE_URL.to_owned())))
    }

    /// Signs GitHub CLI out of github.com on this computer (the signed-in account, so it works
    /// non-interactively even when `gh` knows several accounts) and stops any sign-in in progress.
    pub(crate) async fn cli_logout(&self, kind: ForgeKind) -> Result<()> {
        if kind != ForgeKind::GitHub {
            bail!("Signing out through a CLI is only available for GitHub.");
        }
        if let Some(prev) = self.cli_login.lock().unwrap_or_else(|p| p.into_inner()).take() {
            prev.abort();
        }
        let status = self.github_status().await;
        if status.signed_in() == Some(false) {
            return Ok(());
        }
        let mut cmd = cli_command("gh");
        cmd.args(["auth", "logout", "--hostname", "github.com"]);
        if !status.account.is_empty() {
            cmd.args(["--user", &status.account]);
        }
        let output = tokio::time::timeout(CLI_IMPORT_TIMEOUT, cmd.output())
            .await
            .context("Timed out waiting for GitHub CLI.")?
            .context("GitHub CLI is not installed on this computer.")?;
        if !output.status.success() {
            let why = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            if why.is_empty() {
                bail!("GitHub CLI could not sign out.");
            }
            bail!("GitHub CLI could not sign out: {why}");
        }
        Ok(())
    }

    /// A token from the environment names no host, so it is only sent to the one it must be for: the
    /// forge's own, or the single Gitea host there is.
    fn env_token(&self, kind: ForgeKind, host: &str) -> Option<String> {
        let meant = match public_host(kind) {
            Some(public) => host == public,
            None => {
                let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let mut of_kind = guard.hosts.iter().filter(|h| h.kind == kind);
                of_kind.next().is_some_and(|only| only.host == host) && of_kind.next().is_none()
            }
        };
        meant.then(|| env_token_for(kind)).flatten()
    }

    /// Returns the registered `ForgeKind` for a custom/self-hosted domain, if configured.
    pub(crate) fn kind_for_host(&self, host: &str) -> Option<ForgeKind> {
        let lower = host.trim().to_ascii_lowercase();
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.hosts.iter().find(|h| h.host == lower).map(|h| h.kind)
    }

    fn save_locked(&self, registry: &ForgeRegistry) -> Result<()> {
        std::fs::create_dir_all(&self.dir).with_context(|| format!("could not create {}", self.dir.display()))?;
        let dst = self.dir.join(CONNECTIONS_FILE);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!("connections.tmp.{}.{seq}", std::process::id()));
        let text = serde_json::to_string_pretty(registry)?;
        std::fs::write(&tmp, format!("{text}\n"))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }
}

fn find_cli_binary(name: &str) -> OsString {
    if name == "gh" {
        if let Some(explicit) = crate::current_host_overrides().and_then(|o| o.gh.clone()) {
            return explicit.into_os_string();
        }
        if let Some(explicit) = std::env::var_os("ICEBOW_GH").filter(|v| !v.is_empty()) {
            return explicit;
        }
    }
    #[cfg(unix)]
    {
        for dir in ["/opt/homebrew/bin", "/usr/local/bin"] {
            let candidate = Path::new(dir).join(name);
            if candidate.is_file() {
                return candidate.into_os_string();
            }
        }
    }
    #[cfg(windows)]
    {
        let exe = format!("{name}.exe");
        let mut fallbacks = Vec::new();
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            if name == "gh" {
                fallbacks.push(PathBuf::from(&pf).join("GitHub CLI").join(&exe));
            }
            fallbacks.push(PathBuf::from(&pf).join(name).join(&exe));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            fallbacks.push(PathBuf::from(local).join("Programs").join(name).join(&exe));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            fallbacks.push(PathBuf::from(profile).join("scoop").join("shims").join(&exe));
        }
        fallbacks.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin").join(&exe));
        if let Some(found) = fallbacks.into_iter().find(|p| p.is_file()) {
            return found.into_os_string();
        }
    }
    OsString::from(name)
}

fn cli_command(name: &str) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(find_cli_binary(name));
    crate::http::apply_proxy_env(&mut cmd);
    cmd.env("GH_PROMPT_DISABLED", "1").env("GLAB_CHECK_UPDATE", "false").env("NO_COLOR", "1");
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

async fn probe_one_cli(kind: ForgeKind, host: &str, cli: &str) -> ForgeCliStatus {
    let mut cmd = cli_command(cli);
    cmd.args(["auth", "status", "--hostname", host]);
    let status = |installed, authenticated, signed_out, account| ForgeCliStatus {
        kind,
        host: host.to_owned(),
        cli: cli.to_owned(),
        installed,
        authenticated,
        signed_out,
        account,
    };
    match tokio::time::timeout(CLI_PROBE_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => {
            let combined =
                format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            let authenticated = out.status.success();
            let signed_out = !authenticated && says_signed_out(&combined);
            let account = if signed_out { String::new() } else { parse_cli_account(&combined) };
            status(true, authenticated, signed_out, account)
        }
        Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => status(false, false, false, String::new()),
        // The CLI started but did not answer in time (it checks its token over the network).
        Err(_) => status(true, false, false, String::new()),
        Ok(Err(_)) => status(false, false, false, String::new()),
    }
}

/// Whether failed `auth status` output says no account is signed in or the forge refused the
/// token, rather than that the check itself failed (no network, a timeout, a proxy error). `gh`
/// says "The token in keyring is invalid" for all of these, so only the reason it gives counts.
fn says_signed_out(output: &str) -> bool {
    let told = output.to_ascii_lowercase();
    [
        "not logged in",
        "no token found",
        "bad credentials",
        "401 unauthorized",
        "refresh token is no longer valid",
        "refresh token is invalid or expired",
    ]
    .iter()
    .any(|says| told.contains(says))
}

/// Finds a GitHub device code such as `ABCD-1234` in a line of `gh auth login --web` output.
fn parse_device_code(line: &str) -> Option<String> {
    line.split(|c: char| c.is_whitespace() || matches!(c, ':' | '`' | '"' | '\'' | '(' | ')' | '[' | ']' | ','))
        .find(|word| {
            let bytes = word.as_bytes();
            bytes.len() == 9
                && bytes[4] == b'-'
                && bytes.iter().enumerate().all(|(i, b)| i == 4 || b.is_ascii_uppercase() || b.is_ascii_digit())
        })
        .map(str::to_owned)
}

/// Extracts the username from `gh auth status` (`Logged in to ... account <user>`, or `Failed to
/// log in to ... account <user>`) or `glab auth status` (`Logged in to ... as <user>`).
fn parse_cli_account(output: &str) -> String {
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        if !lower.contains("logged in to") && !lower.contains("log in to") {
            continue;
        }
        for marker in [" account ", " as "] {
            if let Some(idx) = lower.find(marker) {
                let rest = &line[idx + marker.len()..];
                let user = rest
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .trim_matches(|c: char| matches!(c, '(' | ')' | ',' | '.' | '`' | '\'' | '"'));
                if !user.is_empty() {
                    return user.to_owned();
                }
            }
        }
    }
    String::new()
}

/// The host everyone's repositories of `kind` are on; none for Gitea, which people run themselves.
fn public_host(kind: ForgeKind) -> Option<&'static str> {
    match kind {
        ForgeKind::GitHub => Some("github.com"),
        ForgeKind::GitLab => Some("gitlab.com"),
        ForgeKind::Codeberg => Some("codeberg.org"),
        ForgeKind::Bitbucket => Some("bitbucket.org"),
        ForgeKind::Gitea | ForgeKind::Plugin | ForgeKind::Unknown => None,
    }
}

/// Refuses a host that `kind` does not serve, which would be sent a token meant for another.
fn ensure_kind_serves(kind: ForgeKind, host: &str) -> Result<()> {
    if matches!(kind, ForgeKind::GitHub | ForgeKind::Plugin | ForgeKind::Unknown) {
        bail!("Icebow signs in to {} without a sign-in key here.", kind.display_name());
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
        ForgeKind::GitHub | ForgeKind::Plugin | ForgeKind::Unknown => &[],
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
    fn forge_connectors_normalizes_hosts_persists_entries_and_hides_tokens_in_summaries() {
        let home = std::env::temp_dir().join(format!("icebow-forge-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();

        let list = conns
            .set(ForgeKind::GitLab, "https://Git.Corp.Internal/", Some("glpat-secret-123"), Some("alice"))
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].kind, ForgeKind::GitLab);
        assert_eq!(list[0].host, "git.corp.internal");
        assert_eq!(list[0].account, "alice");
        assert!(list[0].configured);
        assert!(list[0].secret_version > 0);
        assert_eq!(conns.kind_for_host("git.corp.internal"), Some(ForgeKind::GitLab));
        assert_eq!(conns.token_for(ForgeKind::GitLab, "git.corp.internal").as_deref(), Some("glpat-secret-123"));

        // connections.json must never contain the token value.
        let on_disk = std::fs::read_to_string(home.join("forges/connections.json")).unwrap();
        assert!(!on_disk.contains("glpat-secret-123"));

        // Reopening reloads both host registry and stored token.
        let reloaded = ForgeConnectors::open(&home).unwrap();
        assert_eq!(reloaded.kind_for_host("git.corp.internal"), Some(ForgeKind::GitLab));
        assert_eq!(reloaded.token_for(ForgeKind::GitLab, "git.corp.internal").as_deref(), Some("glpat-secret-123"));

        // Removing clears both host entry and token.
        let after = reloaded.remove(ForgeKind::GitLab, "git.corp.internal").unwrap();
        assert!(after.is_empty());
        assert_eq!(reloaded.kind_for_host("git.corp.internal"), None);
        assert_eq!(reloaded.token_for(ForgeKind::GitLab, "git.corp.internal"), None);

        // A host is served by one kind: changing it forgets the token kept for the other.
        reloaded.set(ForgeKind::GitLab, "git.corp.internal", Some("glpat-secret-123"), None).unwrap();
        reloaded.set(ForgeKind::Gitea, "git.corp.internal", None, None).unwrap();
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.token_for(ForgeKind::GitLab, "git.corp.internal"), None);
        assert!(reloaded.set(ForgeKind::GitHub, "github.com", Some("t"), None).is_err());
        assert!(reloaded.set(ForgeKind::Gitea, "gitlab.com", Some("t"), None).is_err());
        assert!(reloaded.set(ForgeKind::Bitbucket, "git.corp.internal", Some("t"), None).is_err());

        // A registry that cannot be read is kept aside, not overwritten by the next save.
        std::fs::write(home.join("forges/connections.json"), "{ not json").unwrap();
        assert!(ForgeConnectors::open(&home).unwrap().list().is_empty());
        let aside = std::fs::read_to_string(home.join("forges/connections.json.unreadable")).unwrap();
        assert_eq!(aside, "{ not json");

        assert!(normalize_host("https://bad host/path").is_err());
        assert!(normalize_host("../etc").is_err());

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_key_put_in_the_place_of_another_reaches_a_computer_that_missed_the_one_being_removed() {
        let home = std::env::temp_dir().join(format!("icebow-forge-replaced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let [here, there] = ["here", "there"].map(|name| ForgeConnectors::open(&home.join(name)).unwrap());
        let host = "git.corp.internal";
        let tell = || {
            there.apply_synced(&here.synced_snapshot()).unwrap();
            there.import_secrets(&here.export_secrets(&[host.to_owned()])).unwrap();
            there.token_for(ForgeKind::GitLab, host)
        };
        here.set(ForgeKind::GitLab, host, Some("first"), None).unwrap();
        here.set(ForgeKind::GitLab, host, Some("second"), None).unwrap();
        assert_eq!(tell().as_deref(), Some("second"));

        here.remove(ForgeKind::GitLab, host).unwrap();
        here.set(ForgeKind::GitLab, host, Some("third"), None).unwrap();
        assert_eq!(tell().as_deref(), Some("third"), "added again");
        here.set(ForgeKind::GitLab, host, Some(""), None).unwrap();
        here.set(ForgeKind::GitLab, host, Some("fourth"), None).unwrap();
        assert_eq!(tell().as_deref(), Some("fourth"), "cleared and given again");

        there.set(ForgeKind::GitLab, host, Some("theirs"), None).unwrap();
        let theirs_ms = there.synced_snapshot()[host].updated_ms;
        while now_ms() <= theirs_ms {
            std::thread::sleep(Duration::from_millis(1));
        }
        here.set(ForgeKind::GitLab, host, Some("newest"), None).unwrap();
        assert_eq!(tell().as_deref(), Some("newest"), "given on both");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_key_that_comes_late_is_not_taken_for_the_one_put_in_its_place() {
        let home = std::env::temp_dir().join(format!("icebow-forge-late-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let [here, there] = ["here", "there"].map(|name| ForgeConnectors::open(&home.join(name)).unwrap());
        let (kind, host) = (ForgeKind::GitLab, "git.corp.internal");
        let keys = || here.export_secrets(&[host.to_owned()]);
        here.set(kind, host, Some("first"), None).unwrap();
        there.apply_synced(&here.synced_snapshot()).unwrap();
        there.import_secrets(&keys()).unwrap();
        here.set(kind, host, Some("second"), None).unwrap();
        let late = keys();
        here.remove(kind, host).unwrap();
        there.apply_synced(&here.synced_snapshot()).unwrap();
        here.set(kind, host, Some("third"), None).unwrap();
        there.apply_synced(&here.synced_snapshot()).unwrap();

        assert!(!there.import_secrets(&late).unwrap(), "a newer one is known to be there");
        assert_eq!(there.token_for(kind, host), None);
        assert!(there.import_secrets(&keys()).unwrap());
        assert_eq!(there.token_for(kind, host).as_deref(), Some("third"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_key_of_the_highest_version_there_is_comes_once_and_nothing_takes_its_place() {
        let home = std::env::temp_dir().join(format!("icebow-forge-highest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let [here, there] = ["here", "there"].map(|name| ForgeConnectors::open(&home.join(name)).unwrap());
        let (kind, host) = (ForgeKind::GitLab, "git.corp.internal");
        here.set(kind, host, Some("highest"), None).unwrap();
        let mut told = here.synced_snapshot();
        told.values_mut().for_each(|forge| forge.secret_version = u64::MAX);
        there.apply_synced(&told).unwrap();
        let key = |secret_version: u64, token: &str| ForgeSecretEntry {
            secret_version,
            token: token.into(),
            ..here.export_secrets(&[host.to_owned()]).remove(0)
        };
        assert!(!there.import_secrets(&[key(u64::MAX - 1, "older")]).unwrap());
        assert!(there.import_secrets(&[key(u64::MAX, "highest")]).unwrap());
        for late in [key(u64::MAX, "again"), key(u64::MAX - 1, "older"), key(1, "first")] {
            assert!(!there.import_secrets(&[late]).unwrap());
        }
        assert_eq!(there.token_for(kind, host).as_deref(), Some("highest"));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn hosts_signed_in_to_through_a_browser_count_as_connected_and_ones_without_a_key_do_not() {
        struct Signed;
        impl ForgeOAuthSource for Signed {
            fn account(&self, provider: &str) -> Option<String> {
                (provider == "codeberg").then(|| "rockyshi".to_owned())
            }
            fn access_token<'a>(
                &'a self,
                provider: &'a str,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
                Box::pin(async move { self.account(provider).map(|_| "oauth-secret".to_owned()) })
            }
        }
        let home = std::env::temp_dir().join(format!("icebow-forge-connected-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        conns.set(ForgeKind::Gitea, "git.home.lan", Some("gt-secret"), Some("ada")).unwrap();
        conns.set(ForgeKind::GitLab, "git.corp.internal", None, Some("ada")).unwrap();
        let of = |host: &str| conns.connected().into_iter().find(|on| on.host == host);
        assert_eq!(of("git.home.lan").unwrap().account, "ada");
        assert!(of("git.corp.internal").is_none(), "it has no key here");
        conns.attach_oauth(Arc::new(Signed));
        assert_eq!(of("codeberg.org").unwrap().account, "rockyshi");
        // Every host told of is one a credential is found for.
        for on in conns.connected() {
            assert!(conns.credential_with_kind(on.kind, &on.host).await.is_some(), "{}", on.host);
        }
        assert!(!serde_json::to_string(&conns.connected()).unwrap().contains("secret\""));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn forge_connections_sync_metadata_secrets_and_tombstones() {
        let mac_home = std::env::temp_dir().join(format!("icebow-forge-mac-{}", std::process::id()));
        let pc_home = std::env::temp_dir().join(format!("icebow-forge-pc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&mac_home);
        let _ = std::fs::remove_dir_all(&pc_home);

        let mac = ForgeConnectors::open(&mac_home).unwrap();
        let pc = ForgeConnectors::open(&pc_home).unwrap();

        mac.set(ForgeKind::GitLab, "gitlab.com", Some("glpat-mac"), Some("alice")).unwrap();
        assert!(pc.apply_synced(&mac.synced_snapshot()).unwrap());
        assert_eq!(pc.list()[0].account, "alice");
        assert_eq!(pc.list()[0].secret_version, 0);

        let exported = mac.export_secrets(&["gitlab.com".into()]);
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].token, "glpat-mac");
        assert!(pc.import_secrets(&exported).unwrap());
        assert!(!pc.import_secrets(&exported).unwrap());
        assert_eq!(pc.list()[0].secret_version, mac.list()[0].secret_version);
        assert_eq!(pc.token_for(ForgeKind::GitLab, "gitlab.com").as_deref(), Some("glpat-mac"));

        // Removing on PC removes host and wipes vault on Mac via tombstone.
        pc.remove(ForgeKind::GitLab, "gitlab.com").unwrap();
        assert!(mac.apply_synced(&pc.synced_snapshot()).unwrap());
        assert!(mac.list().is_empty());
        assert_eq!(mac.token_for(ForgeKind::GitLab, "gitlab.com"), None);

        // Stale secret export cannot resurrect a tombstoned host.
        assert!(!mac.import_secrets(&exported).unwrap());

        let _ = std::fs::remove_dir_all(&mac_home);
        let _ = std::fs::remove_dir_all(&pc_home);
    }

    #[test]
    fn parse_device_code_reads_gh_web_login_output() {
        assert_eq!(parse_device_code("! First copy your one-time code: 1A2B-C3D4").as_deref(), Some("1A2B-C3D4"));
        // gh 2.108 when stdin/stdout are not a terminal.
        assert_eq!(parse_device_code("! One-time code (867E-4CE5) copied to clipboard").as_deref(), Some("867E-4CE5"));
        assert_eq!(parse_device_code("Open this URL to continue: https://github.com/login/device"), None);
        assert_eq!(parse_device_code("code: abcd-1234"), None);
        assert_eq!(
            oauth_provider_for(ForgeKind::GitLab, "gitlab.com"),
            Some("gitlab"),
            "public GitLab signs in through the browser"
        );
        assert_eq!(oauth_provider_for(ForgeKind::GitLab, "git.corp.internal"), None);
        assert_eq!(oauth_provider_for(ForgeKind::Gitea, "gitea.example"), None);
    }

    #[test]
    fn auth_status_tells_signed_out_from_a_check_that_could_not_finish() {
        assert!(says_signed_out("You are not logged into any GitHub hosts. To log in, run: gh auth login"));
        // What gh 2.108 says of a token GitHub refused, and of a proxy that is not running.
        let failed = "github.com\n  X Failed to log in to github.com account ada (keyring)\n  - Active account: true\n  \
                      - The token in keyring is invalid.\n  - Error: ";
        assert!(says_signed_out(&format!(
            "{failed}non-200 OK status code: 401 Unauthorized body: \"Bad credentials\""
        )));
        let offline = format!(
            "{failed}Get \"https://api.github.com/\": proxyconnect tcp: dial tcp 127.0.0.1:1: connect: connection refused"
        );
        assert!(!says_signed_out(&offline));
        assert_eq!(parse_cli_account(&offline), "ada");
        assert!(!says_signed_out(
            "github.com\n  X Timeout trying to log in to github.com account ada (keyring)\n  - Active account: true"
        ));
        assert!(!says_signed_out("error connecting to api.github.com\ncheck your internet connection"));
    }

    #[test]
    fn a_check_that_could_not_finish_still_says_who_was_signed_in_until_signed_out() {
        let home = std::env::temp_dir().join(format!("icebow-forge-cli-account-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let conns = ForgeConnectors::open(&home).unwrap();
        let status = |authenticated, signed_out, account: &str| ForgeCliStatus {
            kind: ForgeKind::GitHub,
            host: "github.com".into(),
            cli: "gh".into(),
            installed: true,
            authenticated,
            signed_out,
            account: account.into(),
        };
        let timed_out = || conns.remembering_account(status(false, false, ""));
        assert_eq!(timed_out().account, "");
        conns.remembering_account(status(true, false, "ada"));
        assert_eq!(timed_out().account, "ada");
        assert_eq!(timed_out().signed_in(), None);
        conns.remembering_account(status(false, true, ""));
        assert_eq!(timed_out().account, "");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn parse_cli_account_handles_gh_and_glab_output() {
        assert_eq!(parse_cli_account("github.com\n  ✓ Logged in to github.com account tacshi (keyring)\n"), "tacshi");
        assert_eq!(
            parse_cli_account("gitlab.com\n  ✓ Logged in to gitlab.com as alice (/home/alice/.config/glab)\n"),
            "alice"
        );
        assert_eq!(parse_cli_account("not logged in"), "");
    }
}
