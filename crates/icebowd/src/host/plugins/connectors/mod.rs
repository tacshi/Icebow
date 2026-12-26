//! Host-owned OAuth 2.0 PKCE Connectors Vault (`<ICEBOW_HOME>/connectors/`).
//!
//! Accounts (such as `google:work@acme.com`) belong to the host rather than individual plugins so
//! one account can serve multiple plugins (e.g. Calendar + Gmail + Drive) and refresh tokens never
//! leave `icebowd` or cross `icebow/2`.
//!
//! Supports both:
//! - **Desktop loopback PKCE** (`http://127.0.0.1:<ephemeral>/oauth/callback` hosted by `icebowd`)
//! - **Remote mobile callback PKCE** (`icebow1://oauth/callback` where `ASWebAuthenticationSession`
//!   or Android Custom Tabs forwards only the one-time `(code, state)` back over encrypted `icebow/2`
//!   via `Call::FinishConnectorAuth`).

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Bytes, ConnectorAccountSummary, ConnectorCredential, ConnectorSecretEntry, ConnectorStatus, OAuthAppSecretEntry,
    OAuthAppSummary, StartedConnectorAuth, SyncedConnector, SyncedOAuthApp, valid_plugin_id,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use crate::{http, machine::vault::SecretVault};

mod keys;
pub(super) use keys::auth_header_for;
#[cfg(test)]
pub(super) use keys::identify_key_at;
pub(crate) use keys::{identify_key, parse_cloudflare_api_key};

const STATE_FILE: &str = "state.json";
const VAULT_NAMESPACE: &str = "host_connectors";
const MOBILE_REDIRECT_URI: &str = "icebow1://oauth/callback";
const DEFAULT_AUTH_BROKER: &str = "https://auth.icebow.dev";
const BROKER_CACHE_TTL_MS: u64 = 5 * 60 * 1000;
const BROKER_RETRY_MS: u64 = 30 * 1000;
const BROKER_HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_FLOW_TTL_MS: u64 = 10 * 60 * 1000;
const REFRESH_SKEW_MS: u64 = 60 * 1000;
const OAUTH_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_CALLBACK_REQUEST: usize = 16 * 1024;
const MAX_DISCOVERY_BYTES: usize = 64 * 1024;

/// Short-lived access token returned to a plugin subprocess (`auth.get_token`) or remote HTTP MCP
/// client. Refresh tokens never leave [`HostConnectors`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IssuedAccessToken {
    pub(crate) account_id: String,
    pub(crate) access_token: String,
    /// Whether `access_token` is an OAuth bearer token or a personal API key; services such as
    /// Linear take the two in different `Authorization` forms.
    pub(crate) credential: ConnectorCredential,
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
        if prov == "microsoft" {
            if s.contains("mail.send") {
                push_unique("Can send email as you.");
            }
            if s.contains("mail.readwrite") {
                push_unique("Can read, move, and delete email in your mailbox.");
            }
            if s.contains("calendars.readwrite") {
                push_unique("Can create, edit, and delete calendar events.");
            }
            if s.contains("files.readwrite") {
                push_unique("Can read, edit, and delete files in your OneDrive.");
            }
        } else if prov == "slack" && (s == "chat:write" || s == "im:write") {
            push_unique("Can send messages in Slack as you.");
        } else if prov == "github" && (s == "repo" || s == "delete_repo") {
            push_unique("Can read and write your repositories.");
        } else if prov == "gitlab" && (s == "api" || s == "write_repository") {
            push_unique("Can read and make changes to your GitLab repositories.");
        } else if prov == "linear" && s == "write" {
            push_unique("Can create and update issues in Linear.");
        } else if prov == "cloudflare" && s.contains("workers") && s.contains("write") {
            push_unique("Can publish and modify Cloudflare Workers on your account.");
        } else if prov != "google"
            && (s == "write"
                || s.ends_with(":write")
                || s.starts_with("write:")
                || s.contains("admin")
                || s.contains("delete")
                || s == "repo")
        {
            push_unique(&format!("Grants write or administrative scope `{raw}`."));
        }
    }
    warnings
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum TokenAuthStyle {
    #[default]
    FormBody,
    BasicForm,
    BasicJson,
}

fn provider_token_auth_style(provider: &str) -> TokenAuthStyle {
    match provider {
        "notion" => TokenAuthStyle::BasicJson,
        "figma" | "cloudflare" => TokenAuthStyle::BasicForm,
        _ => TokenAuthStyle::FormBody,
    }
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

const BUILTIN_PROVIDERS: &[&str] = &[
    "google",
    "microsoft",
    "github",
    "gitlab",
    "bitbucket",
    "codeberg",
    "linear",
    "slack",
    "notion",
    "atlassian",
    "figma",
    "discord",
    "cloudflare",
];

pub(super) fn is_builtin_provider(provider: &str) -> bool {
    let lower = provider.trim().to_ascii_lowercase();
    BUILTIN_PROVIDERS.contains(&lower.as_str())
}

/// Providers whose token endpoint turns the auth broker away, whatever it advertises. Codeberg
/// answers `403 Access denied.` to requests from Cloudflare's network, where the broker runs, so
/// signing in through it can never finish. These need their own app (or a bundled client id),
/// which signs in straight from this computer.
const NOT_THROUGH_BROKER: &[&str] = &["codeberg"];

fn builtin_provider_client_id(provider: &str) -> Option<String> {
    let compile_time = match provider {
        "google" => option_env!("ICEBOW_OAUTH_GOOGLE_CLIENT_ID"),
        "microsoft" => option_env!("ICEBOW_OAUTH_MICROSOFT_CLIENT_ID"),
        "github" => option_env!("ICEBOW_OAUTH_GITHUB_CLIENT_ID"),
        "gitlab" => option_env!("ICEBOW_OAUTH_GITLAB_CLIENT_ID"),
        "bitbucket" => option_env!("ICEBOW_OAUTH_BITBUCKET_CLIENT_ID"),
        "codeberg" => option_env!("ICEBOW_OAUTH_CODEBERG_CLIENT_ID"),
        "linear" => option_env!("ICEBOW_OAUTH_LINEAR_CLIENT_ID"),
        "slack" => option_env!("ICEBOW_OAUTH_SLACK_CLIENT_ID"),
        "notion" => option_env!("ICEBOW_OAUTH_NOTION_CLIENT_ID"),
        "atlassian" => option_env!("ICEBOW_OAUTH_ATLASSIAN_CLIENT_ID"),
        "figma" => option_env!("ICEBOW_OAUTH_FIGMA_CLIENT_ID"),
        "discord" => option_env!("ICEBOW_OAUTH_DISCORD_CLIENT_ID"),
        "cloudflare" => option_env!("ICEBOW_OAUTH_CLOUDFLARE_CLIENT_ID"),
        _ => None,
    };
    if let Some(id) = compile_time.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(id.to_owned());
    }
    let env_name = format!("ICEBOW_OAUTH_{}_CLIENT_ID", sanitize_vault_key_part(provider));
    std::env::var(env_name).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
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
        "microsoft" => Some(ProviderEndpoints {
            authorize_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".to_owned(),
            token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token".to_owned(),
            userinfo_url: Some("https://graph.microsoft.com/v1.0/me".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["openid", "email", "offline_access", "User.Read"],
        }),
        "github" => Some(ProviderEndpoints {
            authorize_url: "https://github.com/login/oauth/authorize".to_owned(),
            token_url: "https://github.com/login/oauth/access_token".to_owned(),
            userinfo_url: Some("https://api.github.com/user".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["read:user"],
        }),
        "gitlab" => Some(ProviderEndpoints {
            authorize_url: "https://gitlab.com/oauth/authorize".to_owned(),
            token_url: "https://gitlab.com/oauth/token".to_owned(),
            userinfo_url: Some("https://gitlab.com/api/v4/user".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["read_user"],
        }),
        "bitbucket" => Some(ProviderEndpoints {
            authorize_url: "https://bitbucket.org/site/oauth2/authorize".to_owned(),
            token_url: "https://bitbucket.org/site/oauth2/access_token".to_owned(),
            userinfo_url: Some("https://api.bitbucket.org/2.0/user".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["account"],
        }),
        "codeberg" => Some(ProviderEndpoints {
            authorize_url: "https://codeberg.org/login/oauth/authorize".to_owned(),
            token_url: "https://codeberg.org/login/oauth/access_token".to_owned(),
            userinfo_url: Some("https://codeberg.org/api/v1/user".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["read:user"],
        }),
        "linear" => Some(ProviderEndpoints {
            authorize_url: "https://linear.app/oauth/authorize".to_owned(),
            token_url: "https://api.linear.app/oauth/token".to_owned(),
            userinfo_url: Some("https://api.linear.app/graphql".to_owned()),
            extra_authorize_params: &[("prompt", "consent")],
            identity_scopes: &["read"],
        }),
        "slack" => Some(ProviderEndpoints {
            authorize_url: "https://slack.com/oauth/v2/authorize".to_owned(),
            token_url: "https://slack.com/api/oauth.v2.access".to_owned(),
            userinfo_url: Some("https://slack.com/api/auth.test".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &[],
        }),
        "notion" => Some(ProviderEndpoints {
            authorize_url: "https://api.notion.com/v1/oauth/authorize".to_owned(),
            token_url: "https://api.notion.com/v1/oauth/token".to_owned(),
            userinfo_url: Some("https://api.notion.com/v1/users/me".to_owned()),
            extra_authorize_params: &[("owner", "user")],
            identity_scopes: &[],
        }),
        "atlassian" => Some(ProviderEndpoints {
            authorize_url: "https://auth.atlassian.com/authorize".to_owned(),
            token_url: "https://auth.atlassian.com/oauth/token".to_owned(),
            userinfo_url: Some("https://api.atlassian.com/me".to_owned()),
            extra_authorize_params: &[("audience", "api.atlassian.com"), ("prompt", "consent")],
            identity_scopes: &["read:me", "offline_access"],
        }),
        "figma" => Some(ProviderEndpoints {
            authorize_url: "https://www.figma.com/oauth".to_owned(),
            token_url: "https://api.figma.com/v1/oauth/token".to_owned(),
            userinfo_url: Some("https://api.figma.com/v1/me".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["current_user:read"],
        }),
        "discord" => Some(ProviderEndpoints {
            authorize_url: "https://discord.com/oauth2/authorize".to_owned(),
            token_url: "https://discord.com/api/oauth2/token".to_owned(),
            userinfo_url: Some("https://discord.com/api/users/@me".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["identify"],
        }),
        "cloudflare" => Some(ProviderEndpoints {
            authorize_url: "https://dash.cloudflare.com/oauth2/auth".to_owned(),
            token_url: "https://dash.cloudflare.com/oauth2/token".to_owned(),
            userinfo_url: Some("https://dash.cloudflare.com/oauth2/userinfo".to_owned()),
            extra_authorize_params: &[],
            identity_scopes: &["openid", "offline_access"],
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
    #[serde(default)]
    updated_ms: u64,
    #[serde(default)]
    secret_version: u64,
    #[serde(default)]
    local_secret_version: u64,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAccount {
    id: String,
    provider: String,
    label: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    status: ConnectorStatus,
    #[serde(default)]
    credential: ConnectorCredential,
    #[serde(default)]
    expires_at_ms: u64,
    /// Stable secret key suffix inside `SecretVault` (alphanumeric + `_` only).
    vault_slug: String,
    #[serde(default)]
    updated_ms: u64,
    #[serde(default)]
    secret_version: u64,
    #[serde(default)]
    local_secret_version: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    via_broker: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ConnectorsFile {
    #[serde(default)]
    apps: BTreeMap<String, StoredOAuthApp>,
    #[serde(default)]
    accounts: BTreeMap<String, StoredAccount>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    app_tombstones: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    account_tombstones: BTreeMap<String, u64>,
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
    via_broker: bool,
}

#[derive(Debug, Default)]
struct BrokerCache {
    providers: Vec<String>,
    fetched_at_ms: u64,
}

pub(crate) struct HostConnectors {
    root: PathBuf,
    vault: SecretVault,
    state: Mutex<ConnectorsFile>,
    pending: Mutex<HashMap<String, PendingAuthFlow>>,
    /// Browser sign-ins that came back to the loopback listener and did not finish, by `state`,
    /// with why and when, so Settings can stop waiting on them and say what went wrong.
    failed: Mutex<HashMap<String, (String, u64)>>,
    /// Held by account while its tokens are being replaced: a provider that rotates refresh tokens
    /// takes a second use of the same one for a theft, and revokes them all.
    replacing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    broker: Mutex<BrokerCache>,
    #[cfg(test)]
    broker_url_override: Mutex<Option<String>>,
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
        if body["ok"].as_bool() == Some(false) {
            let err = body["error"].as_str().unwrap_or("token exchange rejected");
            bail!("OAuth provider rejected token request: {err}");
        }
        let text = |obj: &serde_json::Value, key: &str| {
            obj[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
        };
        let (source, access_token) = match text(body, "access_token") {
            Some(tok) => (body, tok),
            None => match text(&body["authed_user"], "access_token") {
                Some(tok) => (&body["authed_user"], tok),
                None => bail!("OAuth token response missing `access_token`"),
            },
        };
        let refresh_token = text(source, "refresh_token").or_else(|| text(body, "refresh_token"));
        let lasts = source["expires_in"]
            .as_u64()
            .or_else(|| source["expires_in"].as_str()?.trim().parse().ok())
            .or_else(|| body["expires_in"].as_u64())
            .or_else(|| body["expires_in"].as_str()?.trim().parse().ok());
        // A token not said to expire is renewed now and then when it can be, and otherwise kept (0).
        let lasts = lasts.or((renewable || refresh_token.is_some()).then_some(3600));
        let expires_at_ms = lasts.map_or(0, |secs| now_ms().saturating_add(secs.saturating_mul(1000)));
        let scopes = text(source, "scope").or_else(|| text(body, "scope")).map(|told| {
            told.split(|c: char| c.is_whitespace() || c == ',').filter(|s| !s.is_empty()).map(str::to_owned).collect()
        });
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
    /// A personal API key carries whatever its owner gave it, which the service checks itself.
    fn is_granted(&self, wanted: &str) -> bool {
        self.credential.is_api_key()
            || wanted.trim().is_empty()
            || self.scopes.iter().any(|granted| same_scope(granted, wanted.trim()))
    }

    fn is_stale(&self) -> bool {
        self.expires_at_ms > 0 && now_ms().saturating_add(REFRESH_SKEW_MS) >= self.expires_at_ms
    }

    fn issue(&self, access_token: String) -> IssuedAccessToken {
        IssuedAccessToken {
            account_id: self.id.clone(),
            access_token,
            credential: self.credential,
            expires_at_ms: self.expires_at_ms,
            scopes: self.scopes.clone(),
        }
    }
}

impl HostConnectors {
    pub(crate) fn open(home: &Path) -> Result<Arc<Self>> {
        let root = home.join("connectors");
        std::fs::create_dir_all(&root).with_context(|| format!("could not create {}", root.display()))?;
        let vault = SecretVault::open(&root)?;
        let mut state: ConnectorsFile = crate::machine::read_json_or_set_aside(&root.join(STATE_FILE));
        for app in state.apps.values_mut() {
            if app.updated_ms == 0 {
                app.updated_ms = 1;
            }
            if vault.is_configured(VAULT_NAMESPACE, &app_secret_key(&app.provider)) && app.local_secret_version == 0 {
                app.local_secret_version = 1;
                app.secret_version = app.secret_version.max(1);
            }
        }
        for acc in state.accounts.values_mut() {
            if acc.updated_ms == 0 {
                acc.updated_ms = 1;
            }
            let has_tok = vault.is_configured(VAULT_NAMESPACE, &access_key(&acc.vault_slug))
                || vault.is_configured(VAULT_NAMESPACE, &refresh_key(&acc.vault_slug));
            if has_tok && acc.local_secret_version == 0 {
                acc.local_secret_version = 1;
                acc.secret_version = acc.secret_version.max(1);
            }
        }
        Ok(Arc::new(Self {
            root,
            vault,
            state: Mutex::new(state),
            pending: Mutex::default(),
            failed: Mutex::default(),
            replacing: Mutex::default(),
            broker: Mutex::default(),
            #[cfg(test)]
            broker_url_override: Mutex::default(),
        }))
    }

    fn broker_url(&self) -> Option<String> {
        #[cfg(test)]
        if let Some(url) = self.broker_url_override.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            let trimmed = url.trim().trim_end_matches('/');
            return (!trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("off")).then(|| trimmed.to_owned());
        }
        let configured = std::env::var("ICEBOW_AUTH").ok().or_else(|| option_env!("ICEBOW_AUTH").map(str::to_owned));
        let raw = match configured {
            Some(v) => v,
            None if cfg!(test) => return None,
            None => DEFAULT_AUTH_BROKER.to_owned(),
        };
        let trimmed = raw.trim().trim_end_matches('/');
        (!trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("off")).then(|| trimmed.to_owned())
    }

    fn is_broker_ready(&self, provider: &str) -> bool {
        self.broker.lock().unwrap_or_else(|p| p.into_inner()).providers.iter().any(|p| p == provider)
    }

    /// Refreshes the list of 1-click OAuth providers advertised by the configured auth broker
    /// (`auth.icebow.dev` by default, or `ICEBOW_AUTH`). Returns `true` when the list changed.
    pub(crate) async fn refresh_broker_providers(&self) -> bool {
        let Some(base) = self.broker_url() else { return false };
        let now = now_ms();
        {
            let cache = self.broker.lock().unwrap_or_else(|p| p.into_inner());
            if cache.fetched_at_ms > 0 && now.saturating_sub(cache.fetched_at_ms) < BROKER_CACHE_TTL_MS {
                return false;
            }
        }
        let Ok(client) = http::client(BROKER_HTTP_TIMEOUT) else { return false };
        let mut req = client.get(format!("{base}/v1/providers")).header("User-Agent", "Icebow");
        if let Some(tok) = auth_broker_token() {
            req = req.bearer_auth(tok);
        }
        let fetched = async {
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let body: serde_json::Value = resp.json().await.ok()?;
            let list: Vec<String> = body["providers"]
                .as_array()?
                .iter()
                .filter_map(|v| v.as_str().map(normalize_provider))
                .filter(|id| BUILTIN_PROVIDERS.contains(&id.as_str()) && !NOT_THROUGH_BROKER.contains(&id.as_str()))
                .collect();
            Some(list)
        }
        .await;
        let mut cache = self.broker.lock().unwrap_or_else(|p| p.into_inner());
        match fetched {
            Some(list) => {
                let changed = cache.providers != list;
                cache.providers = list;
                cache.fetched_at_ms = now;
                changed
            }
            None => {
                cache.fetched_at_ms = now.saturating_sub(BROKER_CACHE_TTL_MS.saturating_sub(BROKER_RETRY_MS)).max(1);
                false
            }
        }
    }

    /// Returns built-in provider IDs that have a bundled, environment-supplied, or broker-backed
    /// OAuth app ready for 1-click sign-in.
    pub(crate) fn builtin_ready_providers(&self) -> Vec<String> {
        let mut out: Vec<String> = BUILTIN_PROVIDERS
            .iter()
            .copied()
            .filter(|p| builtin_provider_client_id(p).is_some())
            .map(str::to_owned)
            .collect();
        let cache = self.broker.lock().unwrap_or_else(|p| p.into_inner());
        for p in &cache.providers {
            if !out.contains(p) {
                out.push(p.clone());
            }
        }
        out
    }

    /// Browser sign-ins of the last few minutes that came back and did not finish, by their
    /// `state`, with what went wrong in words for the person.
    pub(crate) fn failed_sign_ins(&self) -> BTreeMap<String, String> {
        let mut failed = self.failed.lock().unwrap_or_else(|p| p.into_inner());
        let cutoff = now_ms().saturating_sub(AUTH_FLOW_TTL_MS);
        failed.retain(|_, (_, at)| *at >= cutoff);
        failed.iter().map(|(state, (why, _))| (state.clone(), why.clone())).collect()
    }

    fn note_failed(&self, state: &str, why: String) {
        self.failed.lock().unwrap_or_else(|p| p.into_inner()).insert(state.to_owned(), (why, now_ms()));
    }

    pub(crate) fn list_accounts(&self) -> Vec<ConnectorAccountSummary> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.accounts.values().map(|acc| self.account_summary(acc)).collect()
    }

    pub(crate) fn list_accounts_for_provider(&self, provider: &str) -> Vec<ConnectorAccountSummary> {
        let prov = normalize_provider(provider);
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.accounts.values().filter(|a| a.provider == prov).map(|acc| self.account_summary(acc)).collect()
    }

    fn account_summary(&self, acc: &StoredAccount) -> ConnectorAccountSummary {
        let has_tok = self.vault.is_configured(VAULT_NAMESPACE, &access_key(&acc.vault_slug))
            || self.vault.is_configured(VAULT_NAMESPACE, &refresh_key(&acc.vault_slug));
        let mut summary = account_summary(acc);
        summary.secret_version = if has_tok { acc.local_secret_version.max(1) } else { 0 };
        summary
    }

    pub(crate) fn list_apps(&self) -> Vec<OAuthAppSummary> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .apps
            .values()
            .map(|app| {
                let has_secret = self.vault.is_configured(VAULT_NAMESPACE, &app_secret_key(&app.provider));
                OAuthAppSummary {
                    provider: app.provider.clone(),
                    client_id: app.client_id.clone(),
                    has_client_secret: has_secret,
                    authorize_url: app.authorize_url.clone(),
                    token_url: app.token_url.clone(),
                    secret_version: if has_secret { app.local_secret_version.max(1) } else { 0 },
                }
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
            let prev_ts = guard
                .apps
                .remove(&prov)
                .map(|a| a.updated_ms)
                .unwrap_or(0)
                .max(guard.app_tombstones.get(&prov).copied().unwrap_or(0));
            let _ = self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), None);
            guard.app_tombstones.insert(prov, bump_ms(prev_ts));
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
        let prev = guard.apps.get(&prov).cloned();
        let prev_tomb = guard.app_tombstones.remove(&prov).unwrap_or(0);
        let prev_ts = prev.as_ref().map(|a| a.updated_ms).unwrap_or(0).max(prev_tomb);
        let (secret_version, local_secret_version) = match client_secret {
            Some(sec) if !sec.trim().is_empty() => {
                self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), Some(sec.trim()))?;
                let next_v = prev.as_ref().map(|a| a.secret_version.max(a.local_secret_version)).unwrap_or(0) + 1;
                (next_v, next_v)
            }
            Some(_) => {
                self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), None)?;
                (0, 0)
            }
            None => prev.as_ref().map(|a| (a.secret_version, a.local_secret_version)).unwrap_or((0, 0)),
        };
        guard.apps.insert(
            prov.clone(),
            StoredOAuthApp {
                provider: prov,
                client_id: cid.to_owned(),
                authorize_url: auth_url,
                token_url: tok_url,
                updated_ms: bump_ms(prev_ts),
                secret_version,
                local_secret_version,
            },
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
    /// [`Self::finish_auth`] over encrypted `icebow/2`. `on_settled` is told once the loopback
    /// sign-in has come back, finished or not; one that did not finish is in
    /// [`Self::failed_sign_ins`].
    pub(crate) async fn start_auth(
        self: &Arc<Self>,
        provider: &str,
        scopes: Vec<String>,
        mobile_callback: bool,
        on_settled: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<StartedConnectorAuth> {
        let prov = normalize_provider(provider);
        let (client_id, endpoints, via_broker) = self.resolve_provider(&prov)?;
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

        let mut query_pairs: Vec<(&str, String)> = if via_broker {
            vec![
                ("return_to", redirect_uri.clone()),
                ("state", state.clone()),
                ("code_challenge", code_challenge),
                ("code_challenge_method", "S256".to_owned()),
            ]
        } else {
            vec![
                ("response_type", "code".to_owned()),
                ("client_id", client_id.clone()),
                ("redirect_uri", redirect_uri.clone()),
                ("state", state.clone()),
                ("code_challenge", code_challenge),
                ("code_challenge_method", "S256".to_owned()),
            ]
        };
        if !asked_scopes.is_empty() {
            // Slack grants what Icebow asks for to the signed-in user (`authed_user`), whose token
            // reads, searches, and posts as them; bot `scope` would refuse user-only scopes such
            // as `search:read`. Slack lists scopes with commas.
            if prov == "slack" {
                query_pairs.push(("user_scope", asked_scopes.join(",")));
            } else {
                query_pairs.push(("scope", asked_scopes.join(" ")));
            }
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
            via_broker,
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
                run_loopback_callback(conns, listener, expected_state, on_settled).await;
            });
        }

        Ok(StartedConnectorAuth {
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
    ) -> Result<ConnectorAccountSummary> {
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

        let (status, body) = if flow.via_broker {
            let payload = serde_json::json!({
                "grant_type": "authorization_code",
                "code": code,
                "code_verifier": flow.code_verifier,
            });
            ask_broker_token(&flow.token_url, &payload).await?
        } else {
            let client_secret = self.vault.get(VAULT_NAMESPACE, &app_secret_key(&flow.provider))?;
            let form: Vec<(&str, String)> = vec![
                ("grant_type", "authorization_code".to_owned()),
                ("code", code.to_owned()),
                ("redirect_uri", flow.redirect_uri.clone()),
                ("code_verifier", flow.code_verifier.clone()),
            ];
            let style = provider_token_auth_style(&flow.provider);
            ask_for_token(
                &flow.token_url,
                style,
                &flow.client_id,
                client_secret.as_deref().filter(|s| !s.is_empty()),
                &form,
            )
            .await?
        };
        if !status.is_success() || body["ok"].as_bool() == Some(false) {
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
                fetch_userinfo_label(&http::client(OAUTH_HTTP_TIMEOUT)?, &flow.provider, url, &grant.access_token).await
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
        let prev_acc = guard.accounts.get(&account_id).cloned();
        let prev_tomb = guard.account_tombstones.remove(&account_id).unwrap_or(0);
        let prev_ts = prev_acc.as_ref().map(|a| a.updated_ms).unwrap_or(0).max(prev_tomb);
        let next_v = prev_acc.as_ref().map(|a| a.secret_version.max(a.local_secret_version)).unwrap_or(0) + 1;
        let account = StoredAccount {
            id: account_id.clone(),
            provider: flow.provider,
            label,
            scopes: grant.scopes.unwrap_or(flow.scopes),
            status: ConnectorStatus::Connected,
            credential: ConnectorCredential::OAuth,
            expires_at_ms: grant.expires_at_ms,
            vault_slug,
            updated_ms: bump_ms(prev_ts),
            secret_version: next_v,
            local_secret_version: next_v,
            via_broker: flow.via_broker,
        };
        let summary = self.account_summary(&account);
        guard.accounts.insert(account_id, account);
        self.save_locked(&guard)?;
        Ok(summary)
    }

    /// Connects `provider` with a personal API key the user pasted instead of signing in through
    /// OAuth. The key is kept in the Keychain like a token, never expires, and is never refreshed.
    /// Saving a key again under the same label replaces the old one.
    pub(crate) fn add_key(&self, provider: &str, key: &str, label: Option<&str>) -> Result<ConnectorAccountSummary> {
        let prov = normalize_provider(provider);
        if !valid_plugin_id(&prov) {
            bail!("`{provider}` is not a service Icebow can connect to.");
        }
        let key = key.trim();
        if key.is_empty() {
            bail!("Paste the API key first.");
        }
        let label = label.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("API key").to_owned();
        let account_id = account_id_of(&prov, &label);
        let vault_slug = make_vault_slug(&account_id);
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.vault.set(VAULT_NAMESPACE, &access_key(&vault_slug), Some(key))?;
        self.vault.set(VAULT_NAMESPACE, &refresh_key(&vault_slug), None)?;
        let prev_acc = guard.accounts.get(&account_id).cloned();
        let prev_tomb = guard.account_tombstones.remove(&account_id).unwrap_or(0);
        let prev_ts = prev_acc.as_ref().map(|a| a.updated_ms).unwrap_or(0).max(prev_tomb);
        let next_v = prev_acc.as_ref().map(|a| a.secret_version.max(a.local_secret_version)).unwrap_or(0) + 1;
        let account = StoredAccount {
            id: account_id.clone(),
            provider: prov,
            label,
            scopes: Vec::new(),
            status: ConnectorStatus::Connected,
            credential: ConnectorCredential::ApiKey,
            expires_at_ms: 0,
            vault_slug,
            updated_ms: bump_ms(prev_ts),
            secret_version: next_v,
            local_secret_version: next_v,
            via_broker: false,
        };
        let summary = self.account_summary(&account);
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
            known.is_some_and(|account| account.status == ConnectorStatus::Connected)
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
            entry.status = ConnectorStatus::NeedsReauth;
            entry.updated_ms = bump_ms(entry.updated_ms);
            let _ = self.save_locked(&guard);
        }
    }

    /// Removes a connected account and wipes its access and refresh tokens from Keychain,
    /// recording a tombstone so paired hosts remove it too.
    pub(crate) fn remove_account(&self, id: &str) -> Result<Vec<ConnectorAccountSummary>> {
        let key = id.trim();
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(removed) = guard.accounts.remove(key) {
            let _ = self.vault.set(VAULT_NAMESPACE, &access_key(&removed.vault_slug), None);
            let _ = self.vault.set(VAULT_NAMESPACE, &refresh_key(&removed.vault_slug), None);
            let prev_ts = removed.updated_ms.max(guard.account_tombstones.get(key).copied().unwrap_or(0));
            guard.account_tombstones.insert(key.to_owned(), bump_ms(prev_ts));
            self.save_locked(&guard)?;
        }
        Ok(guard.accounts.values().map(|acc| self.account_summary(acc)).collect())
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
                .find(|a| a.status == ConnectorStatus::Connected && scopes.iter().all(|s| a.is_granted(s)))
                .or_else(|| of_provider().next()),
        };
        found.cloned().with_context(|| {
            format!("No connected `{provider}` account found. Connect one in Settings → Connectors first.")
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
        let (status, body) = if account.via_broker {
            let base = self
                .broker_url()
                .context("OAuth broker is disabled (`ICEBOW_AUTH=off`); cannot refresh this account.")?;
            let url = format!("{base}/v1/token/{}", account.provider);
            let payload = serde_json::json!({
                "grant_type": "refresh_token",
                "refresh_token": refresh_token,
            });
            ask_broker_token(&url, &payload).await?
        } else {
            let (client_id, endpoints, via_broker) = self.resolve_provider(&account.provider)?;
            if via_broker {
                let payload = serde_json::json!({
                    "grant_type": "refresh_token",
                    "refresh_token": refresh_token,
                });
                ask_broker_token(&endpoints.token_url, &payload).await?
            } else {
                let client_secret = self.vault.get(VAULT_NAMESPACE, &app_secret_key(&account.provider))?;
                let form: Vec<(&str, String)> =
                    vec![("grant_type", "refresh_token".to_owned()), ("refresh_token", refresh_token)];
                let style = provider_token_auth_style(&account.provider);
                ask_for_token(
                    &endpoints.token_url,
                    style,
                    &client_id,
                    client_secret.as_deref().filter(|s| !s.is_empty()),
                    &form,
                )
                .await?
            }
        };
        if !status.is_success() || body["ok"].as_bool() == Some(false) {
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
        entry.status = ConnectorStatus::Connected;
        if let Some(scopes) = grant.scopes {
            entry.scopes = scopes;
        }
        if grant.refresh_token.is_some() {
            let next_v = entry.secret_version.max(entry.local_secret_version).saturating_add(1);
            entry.secret_version = next_v;
            entry.local_secret_version = next_v;
            entry.updated_ms = bump_ms(entry.updated_ms);
        }
        account = entry.clone();
        if let Some(rotated) = &grant.refresh_token {
            self.vault.set(VAULT_NAMESPACE, &refresh_key(&account.vault_slug), Some(rotated))?;
        }
        self.vault.set(VAULT_NAMESPACE, &access_key(&account.vault_slug), Some(&grant.access_token))?;
        self.save_locked(&guard)?;
        Ok(account.issue(grant.access_token))
    }

    fn resolve_provider(&self, provider: &str) -> Result<(String, ProviderEndpoints, bool)> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let app = guard.apps.get(provider).cloned();
        drop(guard);

        let builtin = builtin_provider_endpoints(provider);
        let Some(app) = app else {
            if let (Some(client_id), Some(endpoints)) = (builtin_provider_client_id(provider), builtin.clone()) {
                return Ok((client_id, endpoints, false));
            }
            if let (Some(base), Some(mut endpoints)) = (self.broker_url(), builtin)
                && self.is_broker_ready(provider)
            {
                endpoints.authorize_url = format!("{base}/v1/start/{provider}");
                endpoints.token_url = format!("{base}/v1/token/{provider}");
                endpoints.extra_authorize_params = &[];
                return Ok((String::new(), endpoints, true));
            }
            bail!(
                "No OAuth client app is configured for `{provider}`. Add your app credentials in Settings → Connectors first."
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
        Ok((app.client_id, endpoints, false))
    }

    fn save_locked(&self, state: &ConnectorsFile) -> Result<()> {
        let dst = self.root.join(STATE_FILE);
        let tmp = self.root.join(format!("state.json.tmp.{}", std::process::id()));
        let text = serde_json::to_string_pretty(state)?;
        std::fs::write(&tmp, format!("{text}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }

    /// Builds the non-secret LWW snapshot of configured OAuth apps for `SharedConfig`.
    pub(crate) fn synced_apps(&self) -> BTreeMap<String, SyncedOAuthApp> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = BTreeMap::new();
        for app in guard.apps.values() {
            out.insert(
                app.provider.clone(),
                SyncedOAuthApp {
                    updated_ms: app.updated_ms.max(1),
                    client_id: app.client_id.clone(),
                    authorize_url: app.authorize_url.clone(),
                    token_url: app.token_url.clone(),
                    has_secret: app.secret_version > 0,
                    secret_version: app.secret_version,
                    deleted: false,
                },
            );
        }
        for (prov, ts) in &guard.app_tombstones {
            if !out.contains_key(prov) && *ts > 0 {
                out.insert(prov.clone(), SyncedOAuthApp { updated_ms: *ts, deleted: true, ..Default::default() });
            }
        }
        out
    }

    /// Builds the non-secret LWW snapshot of connected OAuth accounts for `SharedConfig`.
    pub(crate) fn synced_accounts(&self) -> BTreeMap<String, SyncedConnector> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = BTreeMap::new();
        for acc in guard.accounts.values() {
            out.insert(
                acc.id.clone(),
                SyncedConnector {
                    updated_ms: acc.updated_ms.max(1),
                    provider: acc.provider.clone(),
                    label: acc.label.clone(),
                    scopes: acc.scopes.clone(),
                    status: acc.status,
                    credential: acc.credential,
                    expires_at_ms: acc.expires_at_ms,
                    secret_version: acc.secret_version,
                    deleted: false,
                    via_broker: acc.via_broker,
                },
            );
        }
        for (id, ts) in &guard.account_tombstones {
            if !out.contains_key(id) && *ts > 0 {
                out.insert(id.clone(), SyncedConnector { updated_ms: *ts, deleted: true, ..Default::default() });
            }
        }
        out
    }

    /// Applies incoming non-secret OAuth app metadata and tombstones using LWW timestamps.
    pub(crate) fn apply_synced_apps(&self, incoming: &BTreeMap<String, SyncedOAuthApp>) -> Result<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for (raw_prov, entry) in incoming {
            if entry.updated_ms == 0 {
                continue;
            }
            let prov = normalize_provider(raw_prov);
            if !valid_plugin_id(&prov) {
                continue;
            }
            let local_ts = guard
                .apps
                .get(&prov)
                .map(|a| a.updated_ms)
                .unwrap_or(0)
                .max(guard.app_tombstones.get(&prov).copied().unwrap_or(0));
            if entry.updated_ms <= local_ts {
                continue;
            }
            if entry.deleted {
                if guard.apps.remove(&prov).is_some() {
                    let _ = self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), None);
                }
                guard.app_tombstones.insert(prov, entry.updated_ms);
                changed = true;
                continue;
            }
            if entry.client_id.trim().is_empty() {
                continue;
            }
            if !entry.authorize_url.is_empty()
                && validate_oauth_endpoint(&entry.authorize_url, "authorize_url").is_err()
            {
                continue;
            }
            if !entry.token_url.is_empty() && validate_oauth_endpoint(&entry.token_url, "token_url").is_err() {
                continue;
            }
            guard.app_tombstones.remove(&prov);
            let mut local_sv = guard.apps.get(&prov).map(|a| a.local_secret_version).unwrap_or(0);
            let next_sv = if entry.has_secret { entry.secret_version } else { 0 };
            if !entry.has_secret {
                let _ = self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), None);
                local_sv = 0;
            }
            guard.apps.insert(
                prov.clone(),
                StoredOAuthApp {
                    provider: prov,
                    client_id: entry.client_id.clone(),
                    authorize_url: entry.authorize_url.clone(),
                    token_url: entry.token_url.clone(),
                    updated_ms: entry.updated_ms,
                    secret_version: next_sv,
                    local_secret_version: local_sv,
                },
            );
            changed = true;
        }
        if changed {
            self.save_locked(&guard)?;
        }
        Ok(changed)
    }

    /// Applies incoming non-secret OAuth account metadata and tombstones using LWW timestamps.
    pub(crate) fn apply_synced_accounts(&self, incoming: &BTreeMap<String, SyncedConnector>) -> Result<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for (id, entry) in incoming {
            let id = id.trim();
            if id.is_empty() || entry.updated_ms == 0 {
                continue;
            }
            let local_ts = guard
                .accounts
                .get(id)
                .map(|a| a.updated_ms)
                .unwrap_or(0)
                .max(guard.account_tombstones.get(id).copied().unwrap_or(0));
            if entry.updated_ms <= local_ts {
                continue;
            }
            if entry.deleted {
                if let Some(removed) = guard.accounts.remove(id) {
                    let _ = self.vault.set(VAULT_NAMESPACE, &access_key(&removed.vault_slug), None);
                    let _ = self.vault.set(VAULT_NAMESPACE, &refresh_key(&removed.vault_slug), None);
                }
                guard.account_tombstones.insert(id.to_owned(), entry.updated_ms);
                changed = true;
                continue;
            }
            let prov = normalize_provider(&entry.provider);
            if !valid_plugin_id(&prov) || entry.label.trim().is_empty() {
                continue;
            }
            guard.account_tombstones.remove(id);
            let existing = guard.accounts.get(id);
            let vault_slug = existing.map(|a| a.vault_slug.clone()).unwrap_or_else(|| make_vault_slug(id));
            let local_sv = existing.map(|a| a.local_secret_version).unwrap_or(0);
            guard.accounts.insert(
                id.to_owned(),
                StoredAccount {
                    id: id.to_owned(),
                    provider: prov,
                    label: entry.label.clone(),
                    scopes: entry.scopes.clone(),
                    status: entry.status,
                    credential: entry.credential,
                    expires_at_ms: entry.expires_at_ms,
                    vault_slug,
                    updated_ms: entry.updated_ms,
                    secret_version: entry.secret_version,
                    local_secret_version: local_sv,
                    via_broker: entry.via_broker,
                },
            );
            changed = true;
        }
        if changed {
            self.save_locked(&guard)?;
        }
        Ok(changed)
    }

    /// Exports requested OAuth client secrets for encrypted in-memory sync to a paired host.
    pub(crate) fn export_app_secrets(&self, providers: &[String]) -> Vec<OAuthAppSecretEntry> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::new();
        for raw in providers {
            let prov = normalize_provider(raw);
            let Some(app) = guard.apps.get(&prov) else { continue };
            if app.local_secret_version == 0 {
                continue;
            }
            let Ok(Some(sec)) = self.vault.get(VAULT_NAMESPACE, &app_secret_key(&prov)) else { continue };
            if sec.trim().is_empty() {
                continue;
            }
            out.push(OAuthAppSecretEntry {
                provider: prov,
                secret_version: app.local_secret_version,
                client_secret: sec,
            });
        }
        out
    }

    /// Imports OAuth client secrets received from a paired host when newer than the local version.
    pub(crate) fn import_app_secrets(&self, entries: &[OAuthAppSecretEntry]) -> Result<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for entry in entries {
            if entry.secret_version == 0 || entry.client_secret.trim().is_empty() {
                continue;
            }
            let prov = normalize_provider(&entry.provider);
            if guard.app_tombstones.contains_key(&prov) {
                continue;
            }
            let Some(local) = guard.apps.get_mut(&prov) else { continue };
            if local.local_secret_version >= entry.secret_version {
                continue;
            }
            self.vault.set(VAULT_NAMESPACE, &app_secret_key(&prov), Some(entry.client_secret.trim()))?;
            local.local_secret_version = entry.secret_version;
            local.secret_version = local.secret_version.max(entry.secret_version);
            changed = true;
        }
        if changed {
            self.save_locked(&guard)?;
        }
        Ok(changed)
    }

    /// Exports requested OAuth account token pairs for encrypted in-memory sync to a paired host.
    pub(crate) fn export_account_secrets(&self, account_ids: &[String]) -> Vec<ConnectorSecretEntry> {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::new();
        for id in account_ids {
            let Some(acc) = guard.accounts.get(id.trim()) else { continue };
            if acc.local_secret_version == 0 {
                continue;
            }
            let access =
                self.vault.get(VAULT_NAMESPACE, &access_key(&acc.vault_slug)).ok().flatten().unwrap_or_default();
            let refresh =
                self.vault.get(VAULT_NAMESPACE, &refresh_key(&acc.vault_slug)).ok().flatten().filter(|s| !s.is_empty());
            if access.is_empty() && refresh.is_none() {
                continue;
            }
            out.push(ConnectorSecretEntry {
                id: acc.id.clone(),
                secret_version: acc.local_secret_version,
                access_token: access,
                refresh_token: refresh,
                expires_at_ms: acc.expires_at_ms,
                scopes: acc.scopes.clone(),
            });
        }
        out
    }

    /// Imports OAuth account token pairs received from a paired host when newer than the local copy.
    pub(crate) fn import_account_secrets(&self, entries: &[ConnectorSecretEntry]) -> Result<bool> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut changed = false;
        for entry in entries {
            let id = entry.id.trim();
            if id.is_empty() || entry.secret_version == 0 || guard.account_tombstones.contains_key(id) {
                continue;
            }
            if entry.access_token.is_empty() && entry.refresh_token.is_none() {
                continue;
            }
            let Some(local) = guard.accounts.get_mut(id) else { continue };
            if local.local_secret_version >= entry.secret_version {
                continue;
            }
            if !entry.access_token.is_empty() {
                self.vault.set(VAULT_NAMESPACE, &access_key(&local.vault_slug), Some(&entry.access_token))?;
            }
            if let Some(rt) = &entry.refresh_token {
                self.vault.set(VAULT_NAMESPACE, &refresh_key(&local.vault_slug), Some(rt))?;
            }
            local.local_secret_version = entry.secret_version;
            local.secret_version = local.secret_version.max(entry.secret_version);
            if entry.expires_at_ms > 0 {
                local.expires_at_ms = entry.expires_at_ms;
            }
            if !entry.scopes.is_empty() {
                local.scopes = entry.scopes.clone();
            }
            changed = true;
        }
        if changed {
            self.save_locked(&guard)?;
        }
        Ok(changed)
    }
}

impl crate::files::forge::ForgeOAuthSource for HostConnectors {
    fn account(&self, provider: &str) -> Option<String> {
        let works = |on: &ConnectorAccountSummary| {
            on.secret_version > 0 && matches!(on.status, ConnectorStatus::Connected | ConnectorStatus::Expiring)
        };
        self.list_accounts_for_provider(provider).into_iter().find(works).map(|on| on.label)
    }

    fn access_token<'a>(
        &'a self,
        provider: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move { self.get_access_token(provider, None, &[]).await.ok().map(|t| t.access_token) })
    }
}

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
    cfg!(test) || std::env::var("ICEBOW_ALLOW_LOCAL_OAUTH").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

async fn resolve_safe_oauth_addrs(url: &reqwest::Url) -> Result<Option<(String, Vec<std::net::SocketAddr>)>> {
    let host =
        url.host_str().context("OAuth discovery URL is missing a host")?.trim_start_matches('[').trim_end_matches(']');
    if allow_loopback_oauth() && matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return Ok(None);
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if super::manifest::is_blocked_ip(ip) {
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
        if super::manifest::is_blocked_ip(addr.ip()) {
            bail!("Refusing OAuth discovery against private/local address `{}`.", addr.ip());
        }
    }
    Ok(Some((host.to_owned(), resolved)))
}

fn auth_broker_token() -> Option<String> {
    std::env::var("ICEBOW_AUTH_TOKEN").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

async fn ask_broker_token(url: &str, payload: &serde_json::Value) -> Result<(reqwest::StatusCode, serde_json::Value)> {
    let client = http::client_no_redirect_pinned(OAUTH_HTTP_TIMEOUT, None)?;
    let mut req = client
        .post(url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("User-Agent", "Icebow")
        .body(payload.to_string());
    if let Some(tok) = auth_broker_token() {
        req = req.bearer_auth(tok);
    }
    let resp = req.send().await.context("OAuth broker token request failed")?;
    read_token_answer(resp, "The Icebow sign-in service").await
}

/// Posts `params` to a token endpoint, and gives its answer. Redirects are not followed, which
/// could carry the client secret elsewhere.
async fn ask_for_token(
    url: &str,
    style: TokenAuthStyle,
    client_id: &str,
    client_secret: Option<&str>,
    params: &[(&str, String)],
) -> Result<(reqwest::StatusCode, serde_json::Value)> {
    let client = http::client_no_redirect_pinned(OAUTH_HTTP_TIMEOUT, None)?;
    let mut req = client.post(url).header("Accept", "application/json");
    if style == TokenAuthStyle::BasicJson || url.to_ascii_lowercase().contains("api.notion.com") {
        req = req.header("Notion-Version", "2022-06-28");
    }
    let use_basic = matches!(style, TokenAuthStyle::BasicForm | TokenAuthStyle::BasicJson)
        && !client_id.is_empty()
        && client_secret.is_some();
    if use_basic && let Some(sec) = client_secret {
        let encoded = Bytes(format!("{client_id}:{sec}").into_bytes()).base64();
        req = req.header("Authorization", format!("Basic {encoded}"));
    }
    req = if style == TokenAuthStyle::BasicJson {
        let mut obj = serde_json::Map::new();
        for (k, v) in params {
            obj.insert((*k).to_owned(), serde_json::Value::String(v.clone()));
        }
        if !use_basic {
            if !client_id.is_empty() {
                obj.insert("client_id".to_owned(), serde_json::Value::String(client_id.to_owned()));
            }
            if let Some(sec) = client_secret {
                obj.insert("client_secret".to_owned(), serde_json::Value::String(sec.to_owned()));
            }
        }
        req.header("Content-Type", "application/json").body(serde_json::Value::Object(obj).to_string())
    } else {
        let mut form: Vec<(&str, String)> = params.to_vec();
        if !use_basic {
            if !client_id.is_empty() {
                form.push(("client_id", client_id.to_owned()));
            }
            if let Some(sec) = client_secret {
                form.push(("client_secret", sec.to_owned()));
            }
        }
        req.header("Content-Type", "application/x-www-form-urlencoded").body(encode_form(&form))
    };
    let resp = req.send().await.context("OAuth token request failed")?;
    read_token_answer(resp, "The sign-in server").await
}

/// Reads a token endpoint's JSON answer. One that is not JSON, such as a firewall's
/// `403 Access denied.` page, is told with its status and the start of what it said.
async fn read_token_answer(resp: reqwest::Response, who: &str) -> Result<(reqwest::StatusCode, serde_json::Value)> {
    let status = resp.status();
    let text = resp.text().await.with_context(|| format!("{who} sent an unreadable answer ({status})"))?;
    match serde_json::from_str(&text) {
        Ok(body) => Ok((status, body)),
        Err(_) => {
            let said: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect();
            if said.is_empty() {
                bail!("{who} answered {status} with nothing in it.")
            }
            bail!("{who} answered {status}: {said}")
        }
    }
}

/// Waits for the browser to come back from signing in. It may open connections it says nothing on, or
/// ask for an icon first, so all it opens are answered until one brings the sign-in's `state`.
async fn run_loopback_callback(
    conns: Arc<HostConnectors>,
    listener: TcpListener,
    expected_state: String,
    on_settled: Option<Arc<dyn Fn() + Send + Sync>>,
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
                Ok(Callback::Connected | Callback::Refused) => {
                    if let Some(told) = on_settled {
                        told();
                    }
                    return;
                }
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

async fn answer_callback(conns: Arc<HostConnectors>, mut stream: TcpStream, expected_state: String) -> Callback {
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
        let why = match param("error_description") {
            "" => format!(
                "Sign-in was not approved ({}).",
                Some(param("error")).filter(|e| !e.is_empty()).unwrap_or("access_denied")
            ),
            told => format!("Sign-in was not approved: {told}"),
        };
        conns.note_failed(&expected_state, why);
        (Callback::Refused, "200 OK", "Icebow sign-in cancelled.", "You may close this tab.")
    } else {
        match conns.finish_auth(param("state"), param("code"), None).await {
            Ok(_) => {
                let says = "You may close this tab and return to Icebow.";
                (Callback::Connected, "200 OK", "Connected to Icebow.", says)
            }
            Err(why) => {
                crate::host_log!("a sign-in was not completed: {why:#}");
                conns.note_failed(&expected_state, format!("{why:#}"));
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

async fn fetch_userinfo_label(
    client: &reqwest::Client,
    provider: &str,
    url: &str,
    access_token: &str,
) -> Option<String> {
    let mut req = match provider {
        "linear" => client
            .post(url)
            .json(&serde_json::json!({ "query": "{ viewer { email name } organization { name urlKey } }" })),
        "slack" => client.post(url),
        _ => client.get(url),
    }
    .header("User-Agent", "Icebow")
    .bearer_auth(access_token);
    if provider == "notion" {
        req = req.header("Notion-Version", "2022-06-28");
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: serde_json::Value = resp.json().await.ok()?;
    if provider == "slack" && val["ok"].as_bool() != Some(true) {
        return None;
    }
    if provider == "linear" {
        if val["errors"].is_array() {
            return None;
        }
        return keys::format_linear_account_label(&val);
    }
    val["email"]
        .as_str()
        .or_else(|| val["mail"].as_str())
        .or_else(|| val["userPrincipalName"].as_str())
        .or_else(|| val["person"]["email"].as_str())
        .or_else(|| val["user"]["email"].as_str())
        .or_else(|| val["login"].as_str())
        .or_else(|| val["username"].as_str())
        .or_else(|| val["user"].as_str())
        .or_else(|| val["user"]["name"].as_str())
        .or_else(|| val["handle"].as_str())
        .or_else(|| val["display_name"].as_str())
        .or_else(|| val["bot"]["workspace_name"].as_str())
        .or_else(|| val["name"].as_str())
        .or_else(|| val["team"].as_str())
        .or_else(|| val["sub"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn account_summary(acc: &StoredAccount) -> ConnectorAccountSummary {
    let status =
        if acc.status == ConnectorStatus::Connected && acc.is_stale() { ConnectorStatus::Expiring } else { acc.status };
    ConnectorAccountSummary {
        id: acc.id.clone(),
        provider: acc.provider.clone(),
        label: acc.label.clone(),
        scopes: acc.scopes.clone(),
        scope_warnings: describe_scope_warnings(&acc.provider, &acc.scopes),
        status,
        credential: acc.credential,
        expires_at_ms: acc.expires_at_ms,
        secret_version: acc.local_secret_version,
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
    validate_oauth_endpoint_with_loopback(url, field, allow_loopback_oauth())
}

fn validate_oauth_endpoint_with_loopback(url: &str, field: &str, allow_loopback: bool) -> Result<()> {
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
                Some(h) if !allow_loopback => {
                    h.parse::<std::net::IpAddr>().map_or(true, |ip| !super::manifest::is_blocked_ip(ip))
                }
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

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1)).max(1)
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
mod tests;
