//! Host-owned OAuth 2.0 PKCE Connections Vault (`<ICEBOW_HOME>/connections/`).
//!
//! Accounts (such as `google:work@acme.com`) belong to the host rather than individual plugins so
//! one account can serve multiple plugins (e.g. Calendar + Gmail + Drive) and refresh tokens never
//! leave `icebowd` or cross `icebow/2`.
//!
//! Supports both:
//! - **Desktop loopback PKCE** (`http://127.0.0.1:<ephemeral>/oauth/callback` hosted by `icebowd`)
//! - **Remote mobile callback PKCE** (`icebow://oauth/callback` where `ASWebAuthenticationSession`
//!   or Android Custom Tabs forwards only the one-time `(code, state)` back over encrypted `icebow/2`
//!   via `Call::FinishConnectionAuth`).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    ConnectionAccountSummary, ConnectionStatus, OAuthAppSummary, StartedConnectionAuth, valid_plugin_id,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use super::plugins::SecretVault;
use crate::http;

const STATE_FILE: &str = "state.json";
const VAULT_NAMESPACE: &str = "host_connections";
const MOBILE_REDIRECT_URI: &str = "icebow://oauth/callback";
const AUTH_FLOW_TTL_MS: u64 = 10 * 60 * 1000;
const REFRESH_SKEW_MS: u64 = 60 * 1000;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Short-lived access token returned to a plugin subprocess (`auth.get_token`) or remote HTTP MCP
/// client. Refresh tokens never leave [`HostConnections`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IssuedAccessToken {
    pub(crate) account_id: String,
    pub(crate) access_token: String,
    pub(crate) expires_at_ms: u64,
    pub(crate) scopes: Vec<String>,
}

/// Truthful capability descriptions for sensitive OAuth scopes, surfaced in install/update/consent
/// flows so broad scopes (such as `gmail.compose`, which permits sending as well as drafting) are
/// never understated.
pub(crate) fn describe_scope_warnings(provider: &str, scopes: &[String]) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut push_unique = |msg: &str| {
        if !warnings.iter().any(|existing: &String| existing == msg) {
            warnings.push(msg.to_owned());
        }
    };
    let prov = provider.trim().to_ascii_lowercase();
    for raw in scopes {
        let s = raw.trim().to_ascii_lowercase();
        if s.contains("gmail.compose") || s.contains("gmail.send") || s == "https://mail.google.com/" {
            push_unique("Can create drafts and send email as you.");
        }
        if s.contains("gmail.modify") || s == "https://mail.google.com/" {
            push_unique("Can read, label, archive, and delete email in your mailbox.");
        } else if s.contains("gmail.readonly") {
            push_unique("Can read messages in your mailbox.");
        }
        if s.contains("/auth/calendar") && !s.contains("readonly") {
            push_unique("Can create, modify, and delete events on your calendar.");
        }
        if prov != "google"
            && (s == "write"
                || s.ends_with(":write")
                || s.contains("admin")
                || s.contains("delete")
                || s == "repo")
        {
            push_unique(&format!("Grants write or administrative scope `{raw}`."));
        }
    }
    warnings
}

#[derive(Debug, Clone)]
struct ProviderEndpoints {
    authorize_url: String,
    token_url: String,
    userinfo_url: Option<String>,
    extra_authorize_params: &'static [(&'static str, &'static str)],
}

fn builtin_provider_endpoints(provider: &str) -> Option<ProviderEndpoints> {
    match provider {
        "google" => Some(ProviderEndpoints {
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_url: "https://oauth2.googleapis.com/token".to_owned(),
            userinfo_url: Some("https://openidconnect.googleapis.com/v1/userinfo".to_owned()),
            extra_authorize_params: &[("access_type", "offline"), ("prompt", "consent")],
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOAuthApp {
    provider: String,
    client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    authorize_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    token_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAccount {
    id: String,
    provider: String,
    label: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    status: ConnectionStatus,
    #[serde(default)]
    expires_at_ms: u64,
    /// Stable secret key suffix inside `SecretVault` (alphanumeric + `_` only).
    vault_slug: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConnectionsFile {
    #[serde(default)]
    apps: BTreeMap<String, StoredOAuthApp>,
    #[serde(default)]
    accounts: BTreeMap<String, StoredAccount>,
}

#[derive(Debug, Clone)]
struct PendingAuthFlow {
    provider: String,
    client_id: String,
    token_url: String,
    userinfo_url: Option<String>,
    redirect_uri: String,
    code_verifier: String,
    scopes: Vec<String>,
    created_at_ms: u64,
}

pub(crate) struct HostConnections {
    root: PathBuf,
    vault: SecretVault,
    state: Mutex<ConnectionsFile>,
    pending: Mutex<HashMap<String, PendingAuthFlow>>,
}

impl HostConnections {
    pub(crate) fn open(home: &Path) -> Result<Arc<Self>> {
        let root = home.join("connections");
        std::fs::create_dir_all(&root).with_context(|| format!("could not create {}", root.display()))?;
        let vault = SecretVault::open_with_sealer(&root, None)?;
        let path = root.join(STATE_FILE);
        let state =
            std::fs::read_to_string(&path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        Ok(Arc::new(Self { root, vault, state: Mutex::new(state), pending: Mutex::new(HashMap::new()) }))
    }

    pub(crate) fn list_accounts(&self) -> Vec<ConnectionAccountSummary> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.accounts.values().map(account_summary).collect()
    }

    pub(crate) fn list_accounts_for_provider(&self, provider: &str) -> Vec<ConnectionAccountSummary> {
        let prov = normalize_provider(provider);
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.accounts.values().filter(|a| a.provider == prov).map(account_summary).collect()
    }

    pub(crate) fn list_apps(&self) -> Vec<OAuthAppSummary> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .apps
            .values()
            .map(|app| OAuthAppSummary {
                provider: app.provider.clone(),
                client_id: app.client_id.clone(),
                has_client_secret: self.vault.is_configured(VAULT_NAMESPACE, &app_secret_key(&app.provider)),
                authorize_url: app.authorize_url.clone(),
                token_url: app.token_url.clone(),
            })
            .collect()
    }

    /// Configures (or clears, when `client_id` is empty) a user-supplied OAuth 2.0 client app.
    pub(crate) fn configure_app(
        &self,
        provider: &str,
        client_id: &str,
        client_secret: Option<&str>,
        authorize_url: Option<&str>,
        token_url: Option<&str>,
    ) -> Result<Vec<OAuthAppSummary>> {
        let prov = normalize_provider(provider);
        if !valid_plugin_id(&prov) {
            bail!("Invalid OAuth provider id `{provider}`.");
        }
        let cid = client_id.trim();
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if cid.is_empty() {
            guard.apps.remove(&prov);
            let _ = self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), None);
            self.save_locked(&guard)?;
            drop(guard);
            return Ok(self.list_apps());
        }
        let auth_url = authorize_url.map(str::trim).unwrap_or_default().to_owned();
        let tok_url = token_url.map(str::trim).unwrap_or_default().to_owned();
        if builtin_provider_endpoints(&prov).is_none() && (auth_url.is_empty() || tok_url.is_empty()) {
            bail!("Custom OAuth provider `{prov}` requires both `authorize_url` and `token_url`.");
        }
        if !auth_url.is_empty() {
            validate_oauth_endpoint(&auth_url, "authorize_url")?;
        }
        if !tok_url.is_empty() {
            validate_oauth_endpoint(&tok_url, "token_url")?;
        }
        if let Some(sec) = client_secret {
            self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), Some(sec))?;
        }
        guard.apps.insert(
            prov.clone(),
            StoredOAuthApp { provider: prov, client_id: cid.to_owned(), authorize_url: auth_url, token_url: tok_url },
        );
        self.save_locked(&guard)?;
        drop(guard);
        Ok(self.list_apps())
    }

    /// Starts a PKCE OAuth 2.0 authorization flow for `provider`.
    ///
    /// When `mobile_callback` is `false`, binds a temporary `127.0.0.1` callback listener on this
    /// host so the desktop browser finishes automatically. When `mobile_callback` is `true`, uses
    /// `icebow://oauth/callback` so a remote phone/tablet intercepts the code and calls
    /// [`Self::finish_auth`] over encrypted `icebow/2`.
    pub(crate) async fn start_auth(
        self: &Arc<Self>,
        provider: &str,
        scopes: Vec<String>,
        mobile_callback: bool,
        on_completed: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<StartedConnectionAuth> {
        let prov = normalize_provider(provider);
        let (client_id, endpoints) = self.resolve_provider(&prov)?;
        let normalized_scopes: Vec<String> = scopes
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let scope_warnings = describe_scope_warnings(&prov, &normalized_scopes);

        let code_verifier = random_base64url(32)?;
        let code_challenge = pkce_s256_challenge(&code_verifier);
        let state = random_base64url(24)?;
        let auth_id = format!("auth_{}", &state[..12.min(state.len())]);

        let (redirect_uri, listener_opt) = if mobile_callback {
            (MOBILE_REDIRECT_URI.to_owned(), None)
        } else {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .context("could not bind local OAuth loopback callback listener")?;
            let port = listener.local_addr()?.port();
            (format!("http://127.0.0.1:{port}/oauth/callback"), Some(listener))
        };

        let mut query_pairs: Vec<(&str, String)> = vec![
            ("response_type", "code".to_owned()),
            ("client_id", client_id.clone()),
            ("redirect_uri", redirect_uri.clone()),
            ("state", state.clone()),
            ("code_challenge", code_challenge),
            ("code_challenge_method", "S256".to_owned()),
        ];
        if !normalized_scopes.is_empty() {
            query_pairs.push(("scope", normalized_scopes.join(" ")));
        }
        for (k, v) in endpoints.extra_authorize_params {
            query_pairs.push((*k, (*v).to_owned()));
        }
        let authorize_url = append_query_params(&endpoints.authorize_url, &query_pairs);

        let flow = PendingAuthFlow {
            provider: prov.clone(),
            client_id,
            token_url: endpoints.token_url,
            userinfo_url: endpoints.userinfo_url,
            redirect_uri: redirect_uri.clone(),
            code_verifier,
            scopes: normalized_scopes,
            created_at_ms: now_ms(),
        };
        {
            let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            let cutoff = now_ms().saturating_sub(AUTH_FLOW_TTL_MS);
            pending.retain(|_, f| f.created_at_ms >= cutoff);
            pending.insert(state.clone(), flow);
        }

        if let Some(listener) = listener_opt {
            let conns = Arc::clone(self);
            let expected_state = state.clone();
            tokio::spawn(async move {
                let _ = run_loopback_callback(conns, listener, expected_state, on_completed).await;
            });
        }

        Ok(StartedConnectionAuth {
            auth_id,
            provider: prov,
            authorize_url,
            state,
            redirect_uri,
            loopback: !mobile_callback,
            scope_warnings,
        })
    }

    /// Completes a pending PKCE OAuth flow on the host, storing tokens exclusively in OS Keychain.
    pub(crate) async fn finish_auth(
        &self,
        state: &str,
        code: &str,
        label_override: Option<&str>,
    ) -> Result<ConnectionAccountSummary> {
        let state = state.trim();
        let code = code.trim();
        if state.is_empty() || code.is_empty() {
            bail!("OAuth completion requires non-empty `state` and `code`.");
        }
        let flow = {
            let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
            pending.remove(state).context("Unknown or already completed OAuth `state`.")?
        };
        if now_ms().saturating_sub(flow.created_at_ms) > AUTH_FLOW_TTL_MS {
            bail!("OAuth sign-in flow expired. Please start sign-in again.");
        }

        let client_secret = self.vault.get(VAULT_NAMESPACE, &app_secret_key(&flow.provider))?;
        let mut form: Vec<(&str, String)> = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("code", code.to_owned()),
            ("redirect_uri", flow.redirect_uri.clone()),
            ("client_id", flow.client_id.clone()),
            ("code_verifier", flow.code_verifier.clone()),
        ];
        if let Some(sec) = client_secret.filter(|s| !s.is_empty()) {
            form.push(("client_secret", sec));
        }

        let client = http::client(OAUTH_HTTP_TIMEOUT)?;
        let resp = client
            .post(&flow.token_url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_form(&form))
            .send()
            .await
            .context("OAuth token exchange request failed")?;
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.context("invalid JSON from OAuth token endpoint")?;
        if !status.is_success() {
            let err = body["error_description"]
                .as_str()
                .or_else(|| body["error"].as_str())
                .unwrap_or("token exchange rejected");
            bail!("OAuth token exchange failed ({status}): {err}");
        }

        let access_token = body["access_token"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("OAuth token response missing `access_token`")?
            .to_owned();
        let refresh_token: Option<String> =
            body["refresh_token"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let expires_in = body["expires_in"].as_u64().unwrap_or(3600);
        let expires_at_ms = now_ms().saturating_add(expires_in.saturating_mul(1000));
        let granted_scopes: Vec<String> = body["scope"]
            .as_str()
            .map(|s| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| flow.scopes.clone());

        let fetched_label = match (label_override.map(str::trim).filter(|s| !s.is_empty()), flow.userinfo_url.as_deref()) {
            (Some(explicit), _) => Some(explicit.to_owned()),
            (None, Some(url)) => fetch_userinfo_label(&client, url, &access_token).await,
            (None, None) => None,
        };
        let label = fetched_label.unwrap_or_else(|| format!("{} account", flow.provider));
        let account_id = format!("{}:{}", flow.provider, sanitize_account_segment(&label));
        let vault_slug = make_vault_slug(&account_id);

        self.vault.set(VAULT_NAMESPACE, &access_key(&vault_slug), Some(&access_token))?;
        if let Some(ref rt) = refresh_token {
            self.vault.set(VAULT_NAMESPACE, &refresh_key(&vault_slug), Some(rt))?;
        }

        let account = StoredAccount {
            id: account_id.clone(),
            provider: flow.provider,
            label,
            scopes: granted_scopes,
            status: ConnectionStatus::Connected,
            expires_at_ms,
            vault_slug,
        };
        let summary = account_summary(&account);
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.accounts.insert(account_id, account);
        self.save_locked(&guard)?;
        Ok(summary)
    }

    /// Removes a connected account and wipes its access and refresh tokens from Keychain.
    pub(crate) fn remove_account(&self, id: &str) -> Result<Vec<ConnectionAccountSummary>> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(removed) = guard.accounts.remove(id.trim()) {
            let _ = self.vault.set(VAULT_NAMESPACE, &access_key(&removed.vault_slug), None);
            let _ = self.vault.set(VAULT_NAMESPACE, &refresh_key(&removed.vault_slug), None);
            self.save_locked(&guard)?;
        }
        Ok(guard.accounts.values().map(account_summary).collect())
    }

    /// Returns a fresh short-lived `access_token` for `provider` (refreshing via the Keychain
    /// `refresh_token` if expiring within 60 seconds). Refresh tokens never leave this method.
    pub(crate) async fn get_access_token(
        &self,
        provider: &str,
        account_id: Option<&str>,
        required_scopes: &[String],
    ) -> Result<IssuedAccessToken> {
        let prov = normalize_provider(provider);
        let account = {
            let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let found = match account_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(explicit) => guard.accounts.get(explicit).filter(|a| a.provider == prov).cloned(),
                None => guard.accounts.values().find(|a| a.provider == prov).cloned(),
            };
            found.with_context(|| {
                format!("No connected `{prov}` account found. Connect one in Settings → Connections first.")
            })?
        };

        for scope in required_scopes {
            let trimmed = scope.trim();
            if !trimmed.is_empty() && !account.scopes.iter().any(|s| s == trimmed) {
                bail!(
                    "Connected `{}` account `{}` was not granted required scope `{trimmed}`.",
                    account.provider,
                    account.label
                );
            }
        }

        let current_access = self.vault.get(VAULT_NAMESPACE, &access_key(&account.vault_slug))?;
        let now = now_ms();
        let needs_refresh = account.expires_at_ms > 0 && now.saturating_add(REFRESH_SKEW_MS) >= account.expires_at_ms;
        if !needs_refresh
            && let Some(token) = current_access.filter(|t| !t.is_empty())
        {
            return Ok(IssuedAccessToken {
                account_id: account.id,
                access_token: token,
                expires_at_ms: account.expires_at_ms,
                scopes: account.scopes,
            });
        }

        // Refresh using stored refresh_token without exposing it outside `icebowd`.
        let refresh_token = self
            .vault
            .get(VAULT_NAMESPACE, &refresh_key(&account.vault_slug))?
            .filter(|s| !s.is_empty())
            .with_context(|| {
                format!("Token for `{}` expired and has no refresh token; please reconnect.", account.id)
            })?;
        let (client_id, endpoints) = self.resolve_provider(&account.provider)?;
        let client_secret = self.vault.get(VAULT_NAMESPACE, &app_secret_key(&account.provider))?;

        let mut form: Vec<(&str, String)> = vec![
            ("grant_type", "refresh_token".to_owned()),
            ("refresh_token", refresh_token),
            ("client_id", client_id),
        ];
        if let Some(sec) = client_secret.filter(|s| !s.is_empty()) {
            form.push(("client_secret", sec));
        }

        let client = http::client(OAUTH_HTTP_TIMEOUT)?;
        let resp = client
            .post(&endpoints.token_url)
            .header("Accept", "application/json")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(encode_form(&form))
            .send()
            .await
            .context("OAuth token refresh request failed")?;
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.context("invalid JSON from OAuth refresh endpoint")?;
        if !status.is_success() {
            let err_code = body["error"].as_str().unwrap_or_default();
            if err_code == "invalid_grant" || status.as_u16() == 400 || status.as_u16() == 401 {
                let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(entry) = guard.accounts.get_mut(&account.id) {
                    entry.status = ConnectionStatus::NeedsReauth;
                    let _ = self.save_locked(&guard);
                }
            }
            let detail = body["error_description"].as_str().or(Some(err_code)).unwrap_or("refresh rejected");
            bail!("OAuth token refresh failed ({status}): {detail}");
        }

        let new_access = body["access_token"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("OAuth refresh response missing `access_token`")?
            .to_owned();
        if let Some(rotated_rt) = body["refresh_token"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            self.vault.set(VAULT_NAMESPACE, &refresh_key(&account.vault_slug), Some(rotated_rt))?;
        }
        let expires_in = body["expires_in"].as_u64().unwrap_or(3600);
        let new_expires_at = now_ms().saturating_add(expires_in.saturating_mul(1000));
        self.vault.set(VAULT_NAMESPACE, &access_key(&account.vault_slug), Some(&new_access))?;

        {
            let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = guard.accounts.get_mut(&account.id) {
                entry.expires_at_ms = new_expires_at;
                entry.status = ConnectionStatus::Connected;
                let _ = self.save_locked(&guard);
            }
        }

        Ok(IssuedAccessToken {
            account_id: account.id,
            access_token: new_access,
            expires_at_ms: new_expires_at,
            scopes: account.scopes,
        })
    }

    fn resolve_provider(&self, provider: &str) -> Result<(String, ProviderEndpoints)> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let app = guard.apps.get(provider).cloned();
        drop(guard);

        let builtin = builtin_provider_endpoints(provider);
        let Some(app) = app else {
            bail!(
                "No OAuth client app is configured for `{provider}`. Add your OAuth client ID in Settings → Connections first."
            );
        };
        let endpoints = match builtin {
            Some(mut b) => {
                if !app.authorize_url.is_empty() {
                    b.authorize_url = app.authorize_url;
                }
                if !app.token_url.is_empty() {
                    b.token_url = app.token_url;
                }
                b
            }
            None => ProviderEndpoints {
                authorize_url: app.authorize_url,
                token_url: app.token_url,
                userinfo_url: None,
                extra_authorize_params: &[],
            },
        };
        if endpoints.authorize_url.is_empty() || endpoints.token_url.is_empty() {
            bail!("OAuth provider `{provider}` is missing `authorize_url` or `token_url`.");
        }
        Ok((app.client_id, endpoints))
    }

    fn save_locked(&self, state: &ConnectionsFile) -> Result<()> {
        let dst = self.root.join(STATE_FILE);
        let tmp = self.root.join(format!("state.json.tmp.{}", std::process::id()));
        let text = serde_json::to_string_pretty(state)?;
        std::fs::write(&tmp, format!("{text}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }
}

async fn run_loopback_callback(
    conns: Arc<HostConnections>,
    listener: TcpListener,
    expected_state: String,
    on_completed: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<()> {
    let accept_res = tokio::time::timeout(Duration::from_secs(300), listener.accept()).await;
    let Ok(Ok((mut stream, _))) = accept_res else {
        return Ok(());
    };
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or_default();
    let params = parse_query_string(target.split_once('?').map(|(_, q)| q).unwrap_or_default());
    let state = params.get("state").map(String::as_str).unwrap_or_default();
    let code = params.get("code").map(String::as_str).unwrap_or_default();

    let (status_line, body_html) = if state != expected_state || code.is_empty() {
        (
            "HTTP/1.1 400 Bad Request",
            "<html><body><h3>Icebow sign-in cancelled or invalid callback.</h3><p>You may close this tab.</p></body></html>",
        )
    } else {
        match conns.finish_auth(state, code, None).await {
            Ok(_) => {
                if let Some(cb) = on_completed {
                    cb();
                }
                (
                    "HTTP/1.1 200 OK",
                    "<html><body><h3>Connected to Icebow.</h3><p>You may close this tab and return to Icebow.</p></body></html>",
                )
            }
            Err(_) => (
                "HTTP/1.1 500 Internal Server Error",
                "<html><body><h3>Could not complete sign-in.</h3><p>Check Icebow settings and try again.</p></body></html>",
            ),
        }
    };
    let response = format!(
        "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_html}",
        body_html.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    Ok(())
}

async fn fetch_userinfo_label(client: &reqwest::Client, url: &str, access_token: &str) -> Option<String> {
    let resp = client.get(url).bearer_auth(access_token).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: serde_json::Value = resp.json().await.ok()?;
    val["email"]
        .as_str()
        .or_else(|| val["name"].as_str())
        .or_else(|| val["sub"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn account_summary(acc: &StoredAccount) -> ConnectionAccountSummary {
    let status = if acc.status == ConnectionStatus::Connected
        && acc.expires_at_ms > 0
        && now_ms().saturating_add(REFRESH_SKEW_MS) >= acc.expires_at_ms
    {
        ConnectionStatus::Expiring
    } else {
        acc.status
    };
    ConnectionAccountSummary {
        id: acc.id.clone(),
        provider: acc.provider.clone(),
        label: acc.label.clone(),
        scopes: acc.scopes.clone(),
        scope_warnings: describe_scope_warnings(&acc.provider, &acc.scopes),
        status,
        expires_at_ms: acc.expires_at_ms,
    }
}

fn normalize_provider(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn app_secret_key(provider: &str) -> String {
    format!("APP_SECRET_{}", sanitize_vault_key_part(provider))
}

fn access_key(slug: &str) -> String {
    format!("ACC_ACCESS_{slug}")
}

fn refresh_key(slug: &str) -> String {
    format!("ACC_REFRESH_{slug}")
}

fn sanitize_vault_key_part(raw: &str) -> String {
    raw.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect()
}

fn sanitize_account_segment(label: &str) -> String {
    let out: String = label
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_') { c } else { '_' })
        .take(64)
        .collect();
    if out.is_empty() { "default".to_owned() } else { out }
}

fn make_vault_slug(account_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(account_id.as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in &digest[..16] {
        hex.push_str(&format!("{b:02X}"));
    }
    hex
}

fn validate_oauth_endpoint(url: &str, field: &str) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://")
        || lower.starts_with("http://127.0.0.1:")
        || lower.starts_with("http://localhost:")
    {
        return Ok(());
    }
    bail!("OAuth `{field}` must use `https://` (or `http://127.0.0.1` for local testing).");
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn random_base64url(num_bytes: usize) -> Result<String> {
    let mut bytes = vec![0u8; num_bytes];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("CSPRNG failure: {e}"))?;
    Ok(base64url_encode(&bytes))
}

fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url_encode(&digest)
}

fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 1 < input.len() {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if i + 2 < input.len() {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
        i += 3;
    }
    out
}

fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn url_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn append_query_params(base: &str, params: &[(&str, String)]) -> String {
    let mut out = base.to_owned();
    let mut sep = if base.contains('?') { '&' } else { '?' };
    for (k, v) in params {
        out.push(sep);
        sep = '&';
        out.push_str(&url_encode(k));
        out.push('=');
        out.push_str(&url_encode(v));
    }
    out
}

fn encode_form(params: &[(&str, String)]) -> String {
    params.iter().map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v))).collect::<Vec<_>>().join("&")
}

fn parse_query_string(qs: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in qs.split('&').filter(|p| !p.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(url_decode(k), url_decode(v));
        }
    }
    map
}

#[cfg(test)]
mod tests {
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

        let conns = HostConnections::open(&tmp).unwrap();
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
        let disk_state = std::fs::read_to_string(tmp.join("connections/state.json")).unwrap();
        assert!(!disk_state.contains("tok_initial_123456"), "access token must never be written to state.json");
        assert!(!disk_state.contains("ref_secret_999999"), "refresh token must never be written to state.json");
        assert!(!disk_state.contains("my-byo-secret"), "client secret must never be written to state.json");

        // Since expires_in=1s (< 60s skew), `get_access_token` automatically refreshes.
        let issued = conns
            .get_access_token("google", Some("google:work@acme.com"), &["https://www.googleapis.com/auth/calendar.readonly".into()])
            .await
            .unwrap();
        assert_eq!(issued.access_token, "tok_refreshed_789012");

        // Requesting an ungranted scope must fail closed.
        assert!(
            conns
                .get_access_token("google", Some("google:work@acme.com"), &["https://www.googleapis.com/auth/gmail.compose".into()])
                .await
                .is_err()
        );

        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
