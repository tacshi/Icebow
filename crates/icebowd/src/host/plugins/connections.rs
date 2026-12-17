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
    net::{TcpListener, TcpStream},
};

use crate::{http, machine::vault::SecretVault};

const STATE_FILE: &str = "state.json";
const VAULT_NAMESPACE: &str = "host_connections";
const MOBILE_REDIRECT_URI: &str = "icebow://oauth/callback";
const AUTH_FLOW_TTL_MS: u64 = 10 * 60 * 1000;
const REFRESH_SKEW_MS: u64 = 60 * 1000;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CALLBACK_REQUEST: usize = 16 * 1024;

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
            && (s == "write" || s.ends_with(":write") || s.contains("admin") || s.contains("delete") || s == "repo")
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
    /// Asked for along with what the person wants, to know whose account it is.
    identity_scopes: &'static [&'static str],
}

fn builtin_provider_endpoints(provider: &str) -> Option<ProviderEndpoints> {
    match provider {
        "google" => Some(ProviderEndpoints {
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".to_owned(),
            token_url: "https://oauth2.googleapis.com/token".to_owned(),
            userinfo_url: Some("https://openidconnect.googleapis.com/v1/userinfo".to_owned()),
            extra_authorize_params: &[("access_type", "offline"), ("prompt", "consent")],
            identity_scopes: &["openid", "email"],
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
    /// Held by account while its tokens are being replaced: a provider that rotates refresh tokens
    /// takes a second use of the same one for a theft, and revokes them all.
    replacing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

/// What a token endpoint grants.
struct Grant {
    access_token: String,
    refresh_token: Option<String>,
    expires_at_ms: u64,
    scopes: Option<Vec<String>>,
}

impl Grant {
    /// Reads a token response; `renewable` when a refresh token is already held for the account.
    fn read(body: &serde_json::Value, renewable: bool) -> Result<Grant> {
        let text = |key: &str| body[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let access_token = text("access_token").context("OAuth token response missing `access_token`")?;
        let refresh_token = text("refresh_token");
        let lasts = body["expires_in"].as_u64().or_else(|| body["expires_in"].as_str()?.trim().parse().ok());
        // A token not said to expire is renewed now and then when it can be, and otherwise kept (0).
        let lasts = lasts.or((renewable || refresh_token.is_some()).then_some(3600));
        let expires_at_ms = lasts.map_or(0, |secs| now_ms().saturating_add(secs.saturating_mul(1000)));
        let scopes = text("scope").map(|told| told.split_whitespace().map(str::to_owned).collect());
        Ok(Grant { access_token, refresh_token, expires_at_ms, scopes })
    }
}

/// Whether scope `granted` is the one `wanted`: Google grants some under a longer name.
fn same_scope(granted: &str, wanted: &str) -> bool {
    let full = |scope: &str| match scope {
        "email" => "https://www.googleapis.com/auth/userinfo.email".to_owned(),
        "profile" => "https://www.googleapis.com/auth/userinfo.profile".to_owned(),
        other => other.to_owned(),
    };
    granted == wanted || full(granted) == full(wanted)
}

impl StoredAccount {
    fn is_granted(&self, wanted: &str) -> bool {
        wanted.trim().is_empty() || self.scopes.iter().any(|granted| same_scope(granted, wanted.trim()))
    }

    fn is_stale(&self) -> bool {
        self.expires_at_ms > 0 && now_ms().saturating_add(REFRESH_SKEW_MS) >= self.expires_at_ms
    }

    fn issue(&self, access_token: String) -> IssuedAccessToken {
        IssuedAccessToken {
            account_id: self.id.clone(),
            access_token,
            expires_at_ms: self.expires_at_ms,
            scopes: self.scopes.clone(),
        }
    }
}

impl HostConnections {
    pub(crate) fn open(home: &Path) -> Result<Arc<Self>> {
        let root = home.join("connections");
        std::fs::create_dir_all(&root).with_context(|| format!("could not create {}", root.display()))?;
        let vault = SecretVault::open(&root)?;
        let state = crate::machine::read_json_or_set_aside(&root.join(STATE_FILE));
        Ok(Arc::new(Self {
            root,
            vault,
            state: Mutex::new(state),
            pending: Mutex::default(),
            replacing: Mutex::default(),
        }))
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
        let normalized_scopes: Vec<String> =
            scopes.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
        let scope_warnings = describe_scope_warnings(&prov, &normalized_scopes);
        let mut asked_scopes = normalized_scopes;
        for scope in endpoints.identity_scopes {
            if !asked_scopes.iter().any(|asked| same_scope(asked, scope)) {
                asked_scopes.push((*scope).to_owned());
            }
        }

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
        if !asked_scopes.is_empty() {
            query_pairs.push(("scope", asked_scopes.join(" ")));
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
            scopes: asked_scopes,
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
                run_loopback_callback(conns, listener, expected_state, on_completed).await;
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

        let (status, body) = ask_for_token(&flow.token_url, &form).await?;
        if !status.is_success() {
            let err = body["error_description"]
                .as_str()
                .or_else(|| body["error"].as_str())
                .unwrap_or("token exchange rejected");
            bail!("OAuth token exchange failed ({status}): {err}");
        }

        let grant = Grant::read(&body, false)?;
        let told_label = match (label_override.map(str::trim).filter(|s| !s.is_empty()), flow.userinfo_url.as_deref()) {
            (Some(explicit), _) => Some(explicit.to_owned()),
            (None, Some(url)) => {
                fetch_userinfo_label(&http::client(OAUTH_HTTP_TIMEOUT)?, url, &grant.access_token).await
            }
            (None, None) => None,
        };
        let label = told_label.unwrap_or_else(|| self.free_label(&flow.provider));
        let account_id = account_id_of(&flow.provider, &label);
        let vault_slug = make_vault_slug(&account_id);

        let gate = self.replacing_of(&account_id);
        let _replacing = gate.lock().await;
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.vault.set(VAULT_NAMESPACE, &access_key(&vault_slug), Some(&grant.access_token))?;
        if let Some(rt) = &grant.refresh_token {
            self.vault.set(VAULT_NAMESPACE, &refresh_key(&vault_slug), Some(rt))?;
        }
        let account = StoredAccount {
            id: account_id.clone(),
            provider: flow.provider,
            label,
            scopes: grant.scopes.unwrap_or(flow.scopes),
            status: ConnectionStatus::Connected,
            expires_at_ms: grant.expires_at_ms,
            vault_slug,
        };
        let summary = account_summary(&account);
        guard.accounts.insert(account_id, account);
        self.save_locked(&guard)?;
        Ok(summary)
    }

    /// A name for an account whose provider does not say whose it is, so that it does not take the
    /// place of another that still works.
    fn free_label(&self, provider: &str) -> String {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let taken = |label: &str| {
            let known = guard.accounts.get(&account_id_of(provider, label));
            known.is_some_and(|account| account.status == ConnectionStatus::Connected)
        };
        let first = format!("{provider} account");
        if !taken(&first) {
            return first;
        }
        (2..).map(|n| format!("{first} {n}")).find(|label| !taken(label)).unwrap_or(first)
    }

    fn replacing_of(&self, account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut gates = self.replacing.lock().unwrap_or_else(|p| p.into_inner());
        gates.entry(account_id.to_owned()).or_default().clone()
    }

    fn needs_reauth(&self, account_id: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(entry) = guard.accounts.get_mut(account_id) {
            entry.status = ConnectionStatus::NeedsReauth;
            let _ = self.save_locked(&guard);
        }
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
        let account = self.account_for(&prov, account_id, required_scopes)?;
        if let Some(missing) = required_scopes.iter().find(|scope| !account.is_granted(scope)) {
            bail!(
                "Connected `{}` account `{}` was not granted required scope `{}`.",
                account.provider,
                account.label,
                missing.trim()
            );
        }
        if let Some(token) = self.kept_token(&account)? {
            return Ok(account.issue(token));
        }

        // Whoever had the account's tokens replaced while this waited did it for both.
        let gate = self.replacing_of(&account.id);
        let _replacing = gate.lock().await;
        let account = self.account_for(&prov, Some(&account.id), &[])?;
        if let Some(token) = self.kept_token(&account)? {
            return Ok(account.issue(token));
        }
        self.refresh(account).await
    }

    /// The account asked for, or else one of `provider` that works and is granted `scopes`.
    fn account_for(&self, provider: &str, id: Option<&str>, scopes: &[String]) -> Result<StoredAccount> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let of_provider = || guard.accounts.values().filter(|a| a.provider == provider);
        let found = match id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => of_provider().find(|a| a.id == explicit),
            None => of_provider()
                .find(|a| a.status == ConnectionStatus::Connected && scopes.iter().all(|s| a.is_granted(s)))
                .or_else(|| of_provider().next()),
        };
        found.cloned().with_context(|| {
            format!("No connected `{provider}` account found. Connect one in Settings → Connections first.")
        })
    }

    /// The access token kept for `account`, unless it is about to expire.
    fn kept_token(&self, account: &StoredAccount) -> Result<Option<String>> {
        if account.is_stale() {
            return Ok(None);
        }
        Ok(self.vault.get(VAULT_NAMESPACE, &access_key(&account.vault_slug))?.filter(|token| !token.is_empty()))
    }

    /// Has the provider replace the tokens of `account`, without showing its refresh token outside
    /// `icebowd`. Only one at a time may, by [`Self::replacing_of`].
    async fn refresh(&self, mut account: StoredAccount) -> Result<IssuedAccessToken> {
        let refresh_token =
            self.vault.get(VAULT_NAMESPACE, &refresh_key(&account.vault_slug))?.filter(|s| !s.is_empty());
        let Some(refresh_token) = refresh_token else {
            self.needs_reauth(&account.id);
            bail!("Token for `{}` expired and has no refresh token; please reconnect.", account.id);
        };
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

        let (status, body) = ask_for_token(&endpoints.token_url, &form).await?;
        if !status.is_success() {
            let err_code = body["error"].as_str().unwrap_or_default();
            // Anything else, such as a wrong client secret, is not mended by signing in again.
            if err_code == "invalid_grant" {
                self.needs_reauth(&account.id);
            }
            let detail = body["error_description"].as_str().or(Some(err_code)).unwrap_or("refresh rejected");
            bail!("OAuth token refresh failed ({status}): {detail}");
        }
        let grant = Grant::read(&body, true)?;

        // Removing the account wipes its tokens under the same lock, so none are kept for one gone.
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = guard.accounts.get_mut(&account.id) else {
            bail!("`{}` was disconnected.", account.id);
        };
        entry.expires_at_ms = grant.expires_at_ms;
        entry.status = ConnectionStatus::Connected;
        if let Some(scopes) = grant.scopes {
            entry.scopes = scopes;
        }
        account = entry.clone();
        if let Some(rotated) = &grant.refresh_token {
            self.vault.set(VAULT_NAMESPACE, &refresh_key(&account.vault_slug), Some(rotated))?;
        }
        self.vault.set(VAULT_NAMESPACE, &access_key(&account.vault_slug), Some(&grant.access_token))?;
        self.save_locked(&guard)?;
        Ok(account.issue(grant.access_token))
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
                identity_scopes: &[],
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

/// Posts `form` to a token endpoint, and gives its answer. Redirects are not followed, which could
/// carry the client secret elsewhere.
async fn ask_for_token(url: &str, form: &[(&str, String)]) -> Result<(reqwest::StatusCode, serde_json::Value)> {
    let resp = http::client_no_redirect_pinned(OAUTH_HTTP_TIMEOUT, None)?
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(encode_form(form))
        .send()
        .await
        .context("OAuth token request failed")?;
    let status = resp.status();
    let body = resp.json().await.with_context(|| format!("invalid JSON from OAuth token endpoint ({status})"))?;
    Ok((status, body))
}

/// Waits for the browser to come back from signing in. It may open connections it says nothing on, or
/// ask for an icon first, so all it opens are answered until one brings the sign-in's `state`.
async fn run_loopback_callback(
    conns: Arc<HostConnections>,
    listener: TcpListener,
    expected_state: String,
    on_completed: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let until = tokio::time::sleep(Duration::from_millis(AUTH_FLOW_TTL_MS));
    tokio::pin!(until);
    let mut answering = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            () = &mut until => return,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { return };
                answering.spawn(answer_callback(conns.clone(), stream, expected_state.clone()));
            }
            Some(answered) = answering.join_next() => match answered {
                Ok(Callback::Connected) => {
                    if let Some(told) = on_completed {
                        told();
                    }
                    return;
                }
                Ok(Callback::Refused) => return,
                Ok(Callback::Other) | Err(_) => {}
            },
        }
    }
}

/// What a connection to the loopback listener turned out to be.
enum Callback {
    Connected,
    Refused,
    /// Not the sign-in coming back.
    Other,
}

async fn answer_callback(conns: Arc<HostConnections>, mut stream: TcpStream, expected_state: String) -> Callback {
    let mut req = Vec::new();
    let read = async {
        let mut buf = [0u8; 4096];
        while req.len() < MAX_CALLBACK_REQUEST && !req.windows(4).any(|end| end == b"\r\n\r\n") {
            match stream.read(&mut buf).await {
                Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
    };
    if tokio::time::timeout(Duration::from_secs(10), read).await.is_err() {
        return Callback::Other;
    }
    let req = String::from_utf8_lossy(&req);
    let target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let params = parse_query_string(query);
    let param = |key: &str| params.get(key).map(String::as_str).unwrap_or_default();

    let (callback, status_line, title, says) = if path != "/oauth/callback" || param("state") != expected_state {
        (Callback::Other, "404 Not Found", "Nothing here.", "You may close this tab.")
    } else if param("code").is_empty() {
        conns.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&expected_state);
        (Callback::Refused, "200 OK", "Icebow sign-in cancelled.", "You may close this tab.")
    } else {
        match conns.finish_auth(param("state"), param("code"), None).await {
            Ok(_) => {
                let says = "You may close this tab and return to Icebow.";
                (Callback::Connected, "200 OK", "Connected to Icebow.", says)
            }
            Err(why) => {
                crate::host_log!("a sign-in was not completed: {why:#}");
                let says = "Check Icebow settings and try again.";
                (Callback::Refused, "500 Internal Server Error", "Could not complete sign-in.", says)
            }
        }
    };
    let body = format!("<html><body><h3>{title}</h3><p>{says}</p></body></html>");
    let response = format!(
        "HTTP/1.1 {status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    callback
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
    let status = if acc.status == ConnectionStatus::Connected && acc.is_stale() {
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

fn account_id_of(provider: &str, label: &str) -> String {
    format!("{provider}:{}", sanitize_account_segment(label))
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
    if lower.starts_with("https://") || lower.starts_with("http://127.0.0.1:") || lower.starts_with("http://localhost:")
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

    fn connections_for(name: &str, token_url: &str) -> (PathBuf, Arc<HostConnections>) {
        let home = std::env::temp_dir().join(format!("icebow-oauth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let conns = HostConnections::open(&home).unwrap();
        conns.configure_app("acme", "client", None, Some("https://acme.example/auth"), Some(token_url)).unwrap();
        (home, conns)
    }

    async fn connect(conns: &Arc<HostConnections>, label: Option<&str>) -> ConnectionAccountSummary {
        let started = conns.start_auth("acme", vec!["read".into()], true, None).await.unwrap();
        conns.finish_auth(&started.state, "code", label).await.unwrap()
    }

    #[tokio::test]
    async fn tokens_asked_for_at_once_are_refreshed_once_and_not_kept_for_an_account_removed() {
        let first = serde_json::json!({ "access_token": "stale_token", "refresh_token": "refresh_1", "expires_in": 1 });
        let second =
            serde_json::json!({ "access_token": "fresh_token", "refresh_token": "refresh_2", "expires_in": 3600 });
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
        let short =
            serde_json::json!({ "access_token": "short_token", "refresh_token": "refresh_1", "expires_in": "1" });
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
        assert_eq!(status(), ConnectionStatus::Expiring);
        assert!(conns.get_access_token("acme", Some(&short.id), &[]).await.is_err());
        assert_eq!(status(), ConnectionStatus::NeedsReauth);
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
}
