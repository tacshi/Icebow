use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const RESERVED_PLUGIN_IDS: &[&str] =
    &["agent", "icebow", "host", "auto", "custom", "plugin", "data", "secrets", "installed"];

pub const MAX_PLUGIN_CARD_ACTIONS: usize = 3;
pub const MAX_PLUGIN_ACTIONS: usize = 6;
pub const MAX_ACTION_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_ACTION_PATCH_BYTES: usize = 256 * 1024;
pub const MAX_PLUGIN_DRAFT_BYTES: usize = 32 * 1024;
pub const MAX_PLUGIN_LINKS_PER_SESSION: usize = 8;
pub const MAX_SOURCE_ITEM_ID_LEN: usize = 64;
pub const MAX_PLUGIN_DOCK_ITEMS: usize = 2;
pub const MAX_PINNED_DOCK_ITEMS: usize = 3;
/// Maximum byte length of a synced synthesized MCP `icebow-plugin.json` manifest in `SharedConfig`.
pub const MAX_SYNCED_MCP_MANIFEST_BYTES: usize = 32 * 1024;
/// Maximum total raw byte size of a custom plugin bundle relayed in a single `icebow/2` frame.
pub const MAX_PLUGIN_BUNDLE_BYTES: usize = 512 * 1024;
/// Maximum number of files allowed in a relayed custom plugin bundle.
pub const MAX_PLUGIN_BUNDLE_FILES: usize = 64;

/// Runtime tier of an installed Icebow plugin.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTier {
    /// Zero-process declarative pack (`icebow-plugin.json` + sibling Markdown/HTML assets).
    #[default]
    Declarative,
    /// Managed host subprocess speaking `icebow-plugin/1` JSON-RPC 2.0 over stdio.
    Subprocess,
    /// Standard stdio MCP server mounted into Icebow's `EffectScope`, sandbox, and Scorecard.
    Mcp,
    /// Unrecognized tier reported by a newer host.
    #[serde(other)]
    Unknown,
}

/// Rolling health, latency percentiles, and circuit-breaker state tracked per plugin by `icebowd`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginScorecard {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub calls_ok: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub calls_err: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub consecutive_errors: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub restarts: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_latency_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub p50_latency_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub p95_latency_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub breaker_open: bool,
}

/// What a plugin `/spell` command produces when the person sends it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCommandGives {
    /// Expands on the host and goes straight to the agent (default).
    #[default]
    Prompt,
    /// Fills the composer message box for the person to edit before sending.
    Draft,
    /// Unrecognized mode reported by a newer host.
    #[serde(other)]
    Unknown,
}

impl PluginCommandGives {
    pub fn is_prompt(&self) -> bool {
        matches!(self, Self::Prompt)
    }

    pub fn is_draft(&self) -> bool {
        matches!(self, Self::Draft)
    }
}

/// A composer slash command (`/spell`) contributed by an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommandSpec {
    pub plugin: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
    #[serde(default, skip_serializing_if = "PluginCommandGives::is_prompt")]
    pub gives: PluginCommandGives,
}

/// Where a plugin action (`"actions"`) appears on screen and what item it acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginActionTarget {
    Reply,
    Selection,
    File,
    Diff,
    Pull,
    #[serde(other)]
    Unknown,
}

impl PluginActionTarget {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Selection => "selection",
            Self::File => "file",
            Self::Diff => "diff",
            Self::Pull => "pull",
            Self::Unknown => "unknown",
        }
    }
}

/// One action declared in `icebow-plugin.json` (`"actions"`) and surfaced on [`PluginSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginActionSpec {
    pub plugin: String,
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub icon: PluginIcon,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on: Vec<PluginActionTarget>,
}

/// Item pointer sent by the app in `Call::PluginAction`. The host reads the reply, file, diff, or
/// pull request itself; only selected text comes from the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum PluginActionItem {
    Reply {
        session: crate::SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
    },
    Selection {
        session: crate::SessionId,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    File {
        session: crate::SessionId,
        path: String,
    },
    Diff {
        session: crate::SessionId,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all_turns: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<u32>,
    },
    Pull {
        project: crate::ProjectId,
        number: u64,
    },
}

impl PluginActionItem {
    pub fn target(&self) -> PluginActionTarget {
        match self {
            Self::Reply { .. } => PluginActionTarget::Reply,
            Self::Selection { .. } => PluginActionTarget::Selection,
            Self::File { .. } => PluginActionTarget::File,
            Self::Diff { .. } => PluginActionTarget::Diff,
            Self::Pull { .. } => PluginActionTarget::Pull,
        }
    }

    pub fn session(&self) -> Option<&crate::SessionId> {
        match self {
            Self::Reply { session, .. }
            | Self::Selection { session, .. }
            | Self::File { session, .. }
            | Self::Diff { session, .. } => Some(session),
            Self::Pull { .. } => None,
        }
    }
}

/// Answer returned to the app by `Call::PluginAction`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginActionAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub say: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_canvas: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_canvas_scope: Option<crate::CanvasScope>,
}

/// Answer returned to the app by `Call::PluginCommand`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommandAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

/// A composer `@prefix:` context source contributed by an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSourceSpec {
    pub plugin: String,
    pub prefix: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub placeholder: String,
}

/// One searchable item returned by `Call::QueryPluginSource` for `@<prefix>:<query>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSourceItem {
    pub plugin: String,
    pub prefix: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
}

/// Control type for auto-rendered plugin settings in `Settings → Plugins`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginConfigKind {
    #[default]
    String,
    Boolean,
    Select,
    AgentModel,
    #[serde(other)]
    Unknown,
}

/// Normalized value shape for a `PluginConfigKind::AgentModel` plugin setting.
///
/// An empty `agent` means the host's usual default (in which case `model` and `effort` are cleared
/// because options belong to a specific agent).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAgentModel {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
}

impl PluginAgentModel {
    /// Trims fields and clears `model`/`effort` whenever `agent` is unset or `auto`.
    pub fn normalized(self) -> Self {
        let agent = self.agent.trim().to_owned();
        if agent.is_empty() || agent.eq_ignore_ascii_case("auto") {
            return Self::default();
        }
        Self { agent, model: self.model.trim().to_owned(), effort: self.effort.trim().to_owned() }
    }

    pub fn is_empty(&self) -> bool {
        self.agent.trim().is_empty()
    }

    /// Parses a `PluginConfigKind::AgentModel` value from JSON (`null` or object).
    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Null => Some(Self::default()),
            Value::Object(map) => {
                let read = |key: &str| -> Option<String> {
                    match map.get(key) {
                        None | Some(Value::Null) => Some(String::new()),
                        Some(Value::String(s)) => Some(s.clone()),
                        Some(_) => None,
                    }
                };
                Some(Self { agent: read("agent")?, model: read("model")?, effort: read("effort")? }.normalized())
            }
            _ => None,
        }
    }

    /// Serializes to the canonical compact JSON object (`{}` when host default).
    pub fn to_value(&self) -> Value {
        let clean = self.clone().normalized();
        serde_json::to_value(clean).unwrap_or_else(|_| serde_json::json!({}))
    }
}

/// One selectable option in a `PluginConfigKind::Select` plugin setting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

/// One schema field declared under `"config"` in `icebow-plugin.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginConfigField {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub kind: PluginConfigKind,
    #[serde(default)]
    pub default_value: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<PluginConfigChoice>,
    /// Whether each computer keeps a value of its own, which is not synced to the ones paired with it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub per_computer: bool,
}

/// Write-only secret status reported to clients (secret values never cross `icebow/2` back to UI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSecretStatus {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub configured: bool,
    /// Monotonic version of the secret value currently held in this host's Keychain vault (`0` when absent).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
}

/// Semantic visual tone of an `Item::PluginCard` in the session timeline.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCardTone {
    #[default]
    Neutral,
    Info,
    Success,
    Warning,
    Danger,
    #[serde(other)]
    Unknown,
}

/// One interactive button (up to 3) on an `Item::PluginCard`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCardAction {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub primary: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub open_canvas: String,
}

/// Bounded external/canvas link attached to a session's Results Tray by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginLink {
    pub plugin: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind_label: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub canvas: String,
}

/// Summary of an active durable schedule (`cron` or `every_secs`) owned by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginScheduleSummary {
    pub id: String,
    pub cadence: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub next_run_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_run_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub last_status: String,
}

/// Curated icon set for plugins and their `dock` entries (maps natively to Icebow `Icon` glyphs and
/// iOS SF Symbols without untrusted SVG injection).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginIcon {
    Mail,
    Calendar,
    Inbox,
    Board,
    Chat,
    Globe,
    Doc,
    People,
    Bell,
    Bolt,
    Chart,
    Code,
    Folder,
    Terminal,
    Sparkles,
    #[default]
    #[serde(other)]
    Plug,
}

/// Visual tone for a plugin `dock` badge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginDockBadgeTone {
    #[default]
    Neutral,
    Live,
    Attention,
    Danger,
    #[serde(other)]
    Unknown,
}

/// Live badge state reported by a plugin via `dock.set_badge` and cleared by `EffectScope` on
/// disable, crash, or reload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDockBadge {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dot: bool,
    #[serde(default)]
    pub tone: PluginDockBadgeTone,
}

impl PluginDockBadge {
    pub fn is_empty(&self) -> bool {
        self.count.unwrap_or(0) == 0 && !self.dot
    }

    /// Formats the badge label for overlays (`Some("3")`, `Some("99+")`, `Some("")` for dot, or `None`).
    pub fn label(&self) -> Option<String> {
        match self.count {
            Some(0) | None => self.dot.then(String::new),
            Some(n) if n > 99 => Some("99+".to_owned()),
            Some(n) => Some(n.to_string()),
        }
    }
}

/// One sidebar/capsule dock launcher declared in `icebow-plugin.json` (`"dock"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDockItem {
    pub plugin: String,
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub icon: PluginIcon,
    pub canvas: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub badge: Option<PluginDockBadge>,
}

impl PluginDockItem {
    /// Stable `"<plugin>:<dock_id>"` pin key stored in `HostSettings.pinned_dock`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.plugin, self.id)
    }
}

/// Host-enforced human-approval policy for a plugin MCP tool (`Call::PluginToolCall`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginToolApproval {
    /// Follows normal Icebow tool permission rules (`auto_allow` / Guardian / session settings).
    #[default]
    Auto,
    /// Always requires an explicit native human approval card inside `icebowd` before executing
    /// the tool, even when auto-allow (`unasked`) is enabled.
    Always,
    #[serde(other)]
    Unknown,
}

/// Truthful OAuth / connection requirement declared by a plugin in `icebow-plugin.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginAuthSpec {
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    /// Plain-language warnings describing the full capability of requested scopes
    /// (e.g. "Can create drafts and send email as you" for `gmail.compose`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_warnings: Vec<String>,
}

fn default_pr_term() -> String {
    "PR".to_owned()
}

/// Code host declared by an enabled plugin in `icebow-plugin.json` (`"forges"`), surfaced in
/// [`PluginSummary`] so native Forge UI and Settings → Connectors know its display name, PR term,
/// and connector provider id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginForgeSummary {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    pub host: String,
    pub name: String,
    #[serde(default = "default_pr_term")]
    pub pr_term: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_provider: String,
}

/// Live health status of a host-owned OAuth connection account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorStatus {
    #[default]
    Connected,
    Expiring,
    NeedsReauth,
    Error,
    #[serde(other)]
    Unknown,
}

/// How a connected account signs in: an OAuth grant Icebow renews, or a personal API key the user
/// pasted, which never expires and carries every permission its owner gave it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorCredential {
    ApiKey,
    /// Also what an older or newer host's unknown kind reads as.
    #[default]
    #[serde(rename = "oauth", other)]
    OAuth,
}

impl ConnectorCredential {
    pub fn is_api_key(&self) -> bool {
        *self == Self::ApiKey
    }

    pub fn is_oauth(&self) -> bool {
        *self == Self::OAuth
    }
}

/// Write-only summary of one host-owned OAuth connection (`google:work@acme.com`, etc.).
/// Access and refresh tokens are stored strictly in the host OS Keychain and never cross `icebow/2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorAccountSummary {
    pub id: String,
    pub provider: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_warnings: Vec<String>,
    #[serde(default)]
    pub status: ConnectorStatus,
    #[serde(default, skip_serializing_if = "ConnectorCredential::is_oauth")]
    pub credential: ConnectorCredential,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_at_ms: u64,
    /// Local token version stored in this host's vault (`0` when not yet synced locally).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
}

/// Write-only summary of a user-supplied OAuth client configuration for a provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthAppSummary {
    pub provider: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_client_secret: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub authorize_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_url: String,
    /// Local client-secret version stored in this host's vault (`0` when none/unsynced).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
}

/// Pending PKCE OAuth authorization session returned by `Call::StartConnectorAuth`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedConnectorAuth {
    pub auth_id: String,
    pub provider: String,
    pub authorize_url: String,
    pub state: String,
    pub redirect_uri: String,
    /// True when `icebowd` is listening on a local `127.0.0.1` callback port; false when a remote
    /// device (phone/tablet) must intercept `icebow://oauth/callback` and call `connectors.finishAuth`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loopback: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_warnings: Vec<String>,
}

/// One forge credential transferred between paired hosts over encrypted `icebow/2` during sync.
/// Secret fields are redacted in [`std::fmt::Debug`] so logs never leak tokens.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeSecretEntry {
    pub kind: crate::ForgeKind,
    pub host: String,
    #[serde(default)]
    pub secret_version: u64,
    pub token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
}

impl std::fmt::Debug for ForgeSecretEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForgeSecretEntry")
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("secret_version", &self.secret_version)
            .field("token", &"<redacted>")
            .field("account", &self.account)
            .finish()
    }
}

/// One OAuth client secret transferred between paired hosts over encrypted `icebow/2` during sync.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthAppSecretEntry {
    pub provider: String,
    #[serde(default)]
    pub secret_version: u64,
    pub client_secret: String,
}

impl std::fmt::Debug for OAuthAppSecretEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthAppSecretEntry")
            .field("provider", &self.provider)
            .field("secret_version", &self.secret_version)
            .field("client_secret", &"<redacted>")
            .finish()
    }
}

/// One OAuth account token pair transferred between paired hosts over encrypted `icebow/2`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSecretEntry {
    pub id: String,
    #[serde(default)]
    pub secret_version: u64,
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

impl std::fmt::Debug for ConnectorSecretEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectorSecretEntry")
            .field("id", &self.id)
            .field("secret_version", &self.secret_version)
            .field("access_token", &"<redacted>")
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// Identifier pair referencing one synced plugin secret key for `connectors.exportSecrets`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginSecretRef {
    pub plugin: String,
    pub key: String,
}

/// One plugin secret value relayed strictly in memory over encrypted `icebow/2` between paired
/// hosts' Keychain vaults.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSecretEntry {
    pub plugin: String,
    pub key: String,
    pub secret_version: u64,
    pub value: String,
}

impl std::fmt::Debug for PluginSecretEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginSecretEntry")
            .field("plugin", &self.plugin)
            .field("key", &self.key)
            .field("secret_version", &self.secret_version)
            .field("value", &"<redacted>")
            .finish()
    }
}

/// Bundle of connection secrets relayed strictly in memory over encrypted `icebow/2` between
/// paired hosts' Keychain vaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectorSecretBundle {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forges: Vec<ForgeSecretEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth_apps: Vec<OAuthAppSecretEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<ConnectorSecretEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSecretEntry>,
}

impl ConnectorSecretBundle {
    pub fn is_empty(&self) -> bool {
        self.forges.is_empty() && self.oauth_apps.is_empty() && self.accounts.is_empty() && self.plugins.is_empty()
    }
}

/// Custom file/diff opener contributed by an enabled plugin (`Call::OpenIn`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginOpenerSpec {
    pub plugin: String,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub canvas: String,
}

/// Action requested by an agent via `propose_plugin` Creator Mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginProposalAction {
    #[default]
    Save,
    Delete,
    #[serde(other)]
    Unknown,
}

/// Agent-authored plugin installation, update, or removal proposal gated behind one-tap approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginProposal {
    #[serde(default)]
    pub action: PluginProposalAction,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_dir: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// Relayed file bundle for a custom (agent-created or shared) plugin transferred over `icebow/2`.
/// File bytes are base64-encoded via [`crate::Bytes`] and verified against `expected_hash` before install.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBundle {
    pub plugin: String,
    pub expected_hash: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, crate::Bytes>,
}

/// Catalog entry for a first-party plugin bundled inside `icebowd` that can be installed in one tap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltInPlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub icon: PluginIcon,
    #[serde(default)]
    pub tier: PluginTier,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// Connectors (Settings → Connectors accounts) the plugin signs in with, as display labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<String>,
    /// Optional OS family allowlist (`"macos"`, `"windows"`, `"linux"`). Empty means all platforms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
}

/// Origin kind of an installed plugin, used for provenance and update checks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSourceKind {
    BuiltIn,
    LocalDir,
    GitHub,
    RemoteUrl,
    #[default]
    Custom,
    Mcp,
    #[serde(other)]
    Unknown,
}

/// Where an installed plugin came from and how it checks for updates.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSourceInfo {
    #[serde(default)]
    pub kind: PluginSourceKind,
    /// Human-readable origin label: local path, `owner/repo`, or release manifest URL.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub location: String,
}

/// Pending update information attached to an installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUpdateStatus {
    pub available_version: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub modified_locally: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_apply: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub checked_at_ms: u64,
}

/// Staged preview of a pending plugin update with capability/permission diffs pinned to a content
/// hash for TOCTOU-safe confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginUpdatePreview {
    pub plugin: String,
    pub name: String,
    pub current_version: String,
    pub next_version: String,
    pub tier: PluginTier,
    pub staged_hash: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// Transient or failure status of cross-computer plugin reconciliation on a host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginSyncState {
    Installing,
    /// Waiting for a paired computer that holds the custom plugin bundle to come online.
    WaitingForSource,
    /// Plugin declares `platforms` that do not include this host's OS.
    UnsupportedPlatform,
    /// A different unsynced local plugin already uses this ID on this host.
    IdConflict,
    HashMismatch,
    Unsupported,
    Failed {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        message: String,
    },
    #[serde(other)]
    Unknown,
}

/// One `config:<key>` network permission entry reported on [`PluginSummary`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginConfigServer {
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
}

/// Network access declared by a plugin, reported on [`PluginSummary`] for Settings → Plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginNetworkAccess {
    /// Network access is blocked (`false` / `[]`).
    None,
    /// May reach any server on the internet or local network (`true` / `["*"]`).
    Any,
    /// May reach only the named servers (and any servers configured in listed settings).
    Servers {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        servers: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        config_servers: Vec<PluginConfigServer>,
    },
    #[serde(other)]
    Unknown,
}

/// Host-reported status and contributions of one installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub icon: PluginIcon,
    #[serde(default)]
    pub tier: PluginTier,
    /// For apps that don't read `source`; see [`PluginSummary::is_built_in`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub built_in: bool,
    #[serde(default)]
    pub source: PluginSourceInfo,
    /// SHA-256 content hash of the installed plugin directory (empty on older hosts).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub installed_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<PluginUpdateStatus>,
    pub enabled: bool,
    /// Whether this plugin may send notices to devices and phones (`"inject": ["notices"]`).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub notices_enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandboxed: bool,
    /// Its program can read whatever the user can on this host, though the plugin asks only for
    /// project files: the host's system cannot limit it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reads_user_files: bool,
    /// Its program can record with this host's microphone, which the host's system cannot refuse it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub records: bool,
    /// It starts once the host has downloaded the Node.js it runs on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits_for_node: bool,
    /// Only one paired computer runs this plugin's persistent listener at a time (`schedule_host`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub single_host: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inject: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_policies: Vec<PluginToolSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interceptors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<PluginCommandSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<PluginActionSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<PluginSourceSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_schema: Vec<PluginConfigField>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config_values: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<PluginSecretStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<PluginScheduleSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub openers: Vec<PluginOpenerSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dock: Vec<PluginDockItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth: Vec<PluginAuthSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forges: Vec<PluginForgeSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recognizers: Vec<crate::PluginRecognizer>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trouble: String,
    /// Optional OS family allowlist (`"macos"`, `"windows"`, `"linux"`). Empty means all platforms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    /// Host-local enable/disable override when diverging from the synced fleet toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_enabled_override: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<PluginNetworkAccess>,
    #[serde(default)]
    pub scorecard: PluginScorecard,
}

impl PluginSummary {
    /// Whether it was installed from Icebow's own copy. Goes by the source, as hosts before `icon`
    /// set `built_in` for any plugin with a bundled one's id.
    pub fn is_built_in(&self) -> bool {
        self.source.kind == PluginSourceKind::BuiltIn
    }

    /// Whether it has work, or can add some as it runs, that one of the paired computers is to do
    /// for all of them.
    pub fn runs_on_one_host(&self) -> bool {
        self.single_host || !self.schedules.is_empty() || self.inject.iter().any(|one| one == "schedules")
    }
}

/// Per-tool permission state reported on [`PluginSummary`] for Settings → Plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginToolSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// Effective auto-allow state (`manifest_auto_allow` combined with any user override,
    /// always `false` when `approval == PluginToolApproval::Always`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_allow: bool,
    /// Default `auto_allow` declared by `icebow-plugin.json`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manifest_auto_allow: bool,
    #[serde(default)]
    pub approval: PluginToolApproval,
}

/// An MCP tool registered by an enabled plugin into Icebow's `icebow` MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginToolSpec {
    pub plugin: String,
    pub name: String,
    pub mcp_name: String,
    pub description: String,
    #[serde(default = "default_object_schema")]
    pub input_schema: Value,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub auto_allow: bool,
    #[serde(default)]
    pub approval: PluginToolApproval,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted_output: bool,
}

fn default_object_schema() -> Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn valid_lower_slug(value: &str, max_len: usize) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= max_len
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

fn has_unambiguous_plugin_boundary(id: &str) -> bool {
    !id.contains("__") && !id.ends_with('_') && !RESERVED_PLUGIN_IDS.contains(&id)
}

fn valid_source_id_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':')
}

/// Validates a plugin identifier (`1..=40` chars, starts with `a-z`, uses `a-z0-9-_`, no `__` or
/// trailing `_`, and not a reserved Icebow producer/storage directory).
pub fn valid_plugin_id(id: &str) -> bool {
    valid_lower_slug(id, 40) && has_unambiguous_plugin_boundary(id)
}

/// Validates a plugin-local tool name (`1..=40` chars, starts with `a-z`, uses `a-z0-9-_`).
pub fn valid_plugin_tool_name(name: &str) -> bool {
    valid_lower_slug(name, 40)
}

/// Validates a `@prefix:<id>` context source item identifier (`1..=64` ASCII chars, starts and ends
/// with an ASCII alphanumeric, and avoids Markdown/URI delimiter characters).
pub fn valid_source_item_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_SOURCE_ITEM_ID_LEN
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && !id.contains("..")
        && bytes.iter().copied().all(valid_source_id_byte)
}

/// Encodes `(plugin, tool)` as the unambiguous MCP tool name `plugin_<plugin>__<tool>` (`<= 64` chars).
pub fn encode_plugin_tool_name(plugin: &str, tool: &str) -> Option<String> {
    if !valid_plugin_id(plugin) || !valid_plugin_tool_name(tool) {
        return None;
    }
    let mcp_name = format!("plugin_{plugin}__{tool}");
    (mcp_name.len() <= 64).then_some(mcp_name)
}

/// Decodes an MCP tool name `plugin_<plugin>__<tool>` back into `(plugin, tool)`.
pub fn decode_plugin_tool_name(mcp_name: &str) -> Option<(&str, &str)> {
    if mcp_name.len() > 64 {
        return None;
    }
    let rest = mcp_name.strip_prefix("plugin_")?;
    let (plugin, tool) = rest.split_once("__")?;
    (valid_plugin_id(plugin) && valid_plugin_tool_name(tool)).then_some((plugin, tool))
}

/// Maximum allowed duration for a single haptic event (milliseconds).
pub const MAX_HAPTIC_DURATION_MS: u32 = 10_000;
/// Maximum allowed timeline span for a multi-event haptic sequence (milliseconds).
pub const MAX_HAPTIC_TIMELINE_MS: u32 = 30_000;
/// Maximum number of events in one `haptics.play` sequence.
pub const MAX_HAPTIC_EVENTS: usize = 128;

/// Target surface(s) for a plugin haptic request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HapticTarget {
    /// Play on connected game controllers and connected client devices (mobile/desktop).
    #[default]
    Auto,
    /// Play only on connected client devices (iOS/Android/macOS UI haptics).
    Device,
    /// Play only on connected game controllers (DualSense / Xbox / Switch Pro rumble & triggers).
    Controller,
    /// Play on both connected game controllers and connected client devices.
    All,
    #[serde(other)]
    Unknown,
}

impl HapticTarget {
    pub fn includes_device(self) -> bool {
        matches!(self, Self::Auto | Self::Device | Self::All)
    }

    pub fn includes_controller(self) -> bool {
        matches!(self, Self::Auto | Self::Controller | Self::All)
    }
}

/// Primitive kind for a single step in a programmable haptic sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HapticEventKind {
    /// Short impulse / tap (CoreHaptics transient, short rumble burst, or device impact).
    #[default]
    Transient,
    /// Sustained vibration over `duration_ms` (CoreHaptics continuous or dual-motor rumble).
    Continuous,
    /// Subtle tick / UI selection detent (`Haptic::Selection` on device).
    Selection,
    /// Semantic success notification cue (`HapticNotification::Success` on device + double tap on pad).
    Success,
    /// Semantic warning notification cue (`HapticNotification::Warning` on device + double pulse on pad).
    Warning,
    /// Semantic error notification cue (`HapticNotification::Error` on device + heavy pulse on pad).
    Error,
    #[serde(other)]
    Unknown,
}

/// One programmable haptic event on a timeline (`haptics.play` `events` array), enabling plugins
/// to compose arbitrary tactile experiences (heartbeats, engine revs, rain, detents, explosions,
/// countdown ticks, asymmetric dual-motor rumbles, etc.).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HapticEvent {
    #[serde(default)]
    pub kind: HapticEventKind,
    /// Offset from the start of the pattern in milliseconds (`0..=10_000`).
    #[serde(default)]
    pub at_ms: u32,
    /// Duration in milliseconds (`0..=5_000`, primarily for `continuous` / timed rumble).
    #[serde(default)]
    pub duration_ms: u32,
    /// Normalized intensity (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<f32>,
    /// Normalized sharpness (`0.0..=1.0`, CoreHaptics sharpness & high/low-frequency balance).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<f32>,
    /// Optional explicit low-frequency (left) rumble motor intensity (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_frequency: Option<f32>,
    /// Optional explicit high-frequency (right) rumble motor intensity (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_frequency: Option<f32>,
}

fn opt_f32_eq(a: Option<f32>, b: Option<f32>) -> bool {
    a.map(f32::to_bits) == b.map(f32::to_bits)
}

impl PartialEq for HapticEvent {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.at_ms == other.at_ms
            && self.duration_ms == other.duration_ms
            && opt_f32_eq(self.intensity, other.intensity)
            && opt_f32_eq(self.sharpness, other.sharpness)
            && opt_f32_eq(self.low_frequency, other.low_frequency)
            && opt_f32_eq(self.high_frequency, other.high_frequency)
    }
}

impl Eq for HapticEvent {}

impl HapticEvent {
    pub fn sanitized(mut self) -> Self {
        let clamp01 = |v: Option<f32>| v.filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0));
        self.at_ms = self.at_ms.min(MAX_HAPTIC_TIMELINE_MS);
        let max_dur = MAX_HAPTIC_TIMELINE_MS.saturating_sub(self.at_ms).min(MAX_HAPTIC_DURATION_MS);
        self.duration_ms = self.duration_ms.min(max_dur);
        self.intensity = clamp01(self.intensity);
        self.sharpness = clamp01(self.sharpness);
        self.low_frequency = clamp01(self.low_frequency);
        self.high_frequency = clamp01(self.high_frequency);
        self
    }
}

/// Which DualSense adaptive trigger(s) to configure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HapticTriggerSide {
    Left,
    Right,
    #[default]
    Both,
}

/// DualSense adaptive trigger mode (`off`, `feedback`, `slope`, `weapon`, `vibration`, custom
/// 10-zone `zones` curve, or direct 11-byte `raw` firmware payload).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HapticTriggerMode {
    #[default]
    Off,
    /// Constant resistive feedback starting at `start_position` with `strength`.
    Feedback,
    /// Progressive slope resistance from `(start_position, start_strength)` to
    /// `(end_position, end_strength)` (BridgeSense Drive brake/throttle feel).
    Slope,
    /// Weapon trigger break resistance between `start_position` and `end_position` with `strength`.
    Weapon,
    /// Trigger vibration starting at `start_position` with `strength` (amplitude) and `frequency`.
    Vibration,
    /// Arbitrary 10-zone resistance or vibration curve (`zone_strengths`, optional `frequency`).
    Zones,
    /// Direct 1..=11 byte DualSense trigger firmware effect payload (`raw_bytes`).
    Raw,
    #[serde(other)]
    Unknown,
}

/// Playable haptic payload for `haptics.play`.
///
/// Plugins can either pass a shorthand `style` name (e.g. `"selection"`, `"light"`, `"medium"`,
/// `"heavy"`, `"soft"`, `"rigid"`, `"success"`, `"warning"`, `"error"`, `"pulse"`, `"drive"`,
/// `"shoot"`, or any custom parameters) or compose an arbitrary multi-step timeline in `events`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HapticPlayRequest {
    #[serde(default)]
    pub target: HapticTarget,
    /// Optional shorthand preset name (case-insensitive; ignored when `events` is non-empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<String>,
    /// Optional programmable sequence of timed haptic events (up to 64 events over <= 10 s).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<HapticEvent>,
    /// Shorthand normalized intensity (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intensity: Option<f32>,
    /// Shorthand normalized sharpness (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sharpness: Option<f32>,
    /// Shorthand duration in milliseconds (`0..=5000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    /// Optional explicit low-frequency (left) rumble motor intensity (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_frequency: Option<f32>,
    /// Optional explicit high-frequency (right) rumble motor intensity (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_frequency: Option<f32>,
}

impl PartialEq for HapticPlayRequest {
    fn eq(&self, other: &Self) -> bool {
        self.target == other.target
            && self.style == other.style
            && self.events == other.events
            && opt_f32_eq(self.intensity, other.intensity)
            && opt_f32_eq(self.sharpness, other.sharpness)
            && self.duration_ms == other.duration_ms
            && opt_f32_eq(self.low_frequency, other.low_frequency)
            && opt_f32_eq(self.high_frequency, other.high_frequency)
    }
}

impl Eq for HapticPlayRequest {}

impl HapticPlayRequest {
    pub fn sanitized(mut self) -> Self {
        let clamp01 = |v: Option<f32>| v.filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0));
        self.style = self
            .style
            .map(|s| s.trim().to_ascii_lowercase().chars().take(64).collect::<String>())
            .filter(|s| !s.is_empty());
        self.events.truncate(MAX_HAPTIC_EVENTS);
        self.events = self.events.into_iter().map(HapticEvent::sanitized).collect();
        self.events.sort_by_key(|ev| ev.at_ms);
        self.intensity = clamp01(self.intensity);
        self.sharpness = clamp01(self.sharpness);
        self.duration_ms = self.duration_ms.map(|ms| ms.min(MAX_HAPTIC_DURATION_MS));
        self.low_frequency = clamp01(self.low_frequency);
        self.high_frequency = clamp01(self.high_frequency);
        self
    }

    /// Expands this request into a normalized, time-ordered sequence of [`HapticEvent`]s.
    /// When `events` is non-empty, returns them directly; otherwise expands shorthand `style`
    /// and top-level parameters into an expressive event timeline.
    pub fn resolved_events(&self) -> Vec<HapticEvent> {
        let req = self.clone().sanitized();
        if !req.events.is_empty() {
            return req.events;
        }
        let scale = req.intensity.unwrap_or(1.0);
        let style = req.style.as_deref().unwrap_or("");
        match style {
            "selection" => vec![HapticEvent {
                kind: HapticEventKind::Selection,
                at_ms: 0,
                duration_ms: req.duration_ms.unwrap_or(0),
                intensity: Some(req.intensity.unwrap_or(0.35)),
                sharpness: Some(req.sharpness.unwrap_or(0.75)),
                low_frequency: req.low_frequency,
                high_frequency: req.high_frequency,
            }],
            "light" => vec![HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 0,
                duration_ms: req.duration_ms.unwrap_or(0),
                intensity: Some(req.intensity.unwrap_or(0.45)),
                sharpness: Some(req.sharpness.unwrap_or(0.55)),
                low_frequency: req.low_frequency,
                high_frequency: req.high_frequency,
            }],
            "soft" => vec![HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 0,
                duration_ms: req.duration_ms.unwrap_or(0),
                intensity: Some(req.intensity.unwrap_or(0.35)),
                sharpness: Some(req.sharpness.unwrap_or(0.20)),
                low_frequency: req.low_frequency,
                high_frequency: req.high_frequency,
            }],
            "rigid" => vec![HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 0,
                duration_ms: req.duration_ms.unwrap_or(0),
                intensity: Some(req.intensity.unwrap_or(0.85)),
                sharpness: Some(req.sharpness.unwrap_or(0.90)),
                low_frequency: req.low_frequency,
                high_frequency: req.high_frequency,
            }],
            "heavy" => vec![HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 0,
                duration_ms: req.duration_ms.unwrap_or(0),
                intensity: Some(req.intensity.unwrap_or(1.0)),
                sharpness: Some(req.sharpness.unwrap_or(0.25)),
                low_frequency: req.low_frequency,
                high_frequency: req.high_frequency,
            }],
            "success" => vec![
                HapticEvent {
                    kind: HapticEventKind::Success,
                    at_ms: 0,
                    duration_ms: 0,
                    intensity: Some((0.55 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(req.sharpness.unwrap_or(0.65)),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 110,
                    duration_ms: 0,
                    intensity: Some((0.85 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(0.80),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
            ],
            "warning" => vec![
                HapticEvent {
                    kind: HapticEventKind::Warning,
                    at_ms: 0,
                    duration_ms: 0,
                    intensity: Some((0.75 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(req.sharpness.unwrap_or(0.55)),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 160,
                    duration_ms: 0,
                    intensity: Some((0.65 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(0.45),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
            ],
            "error" => vec![
                HapticEvent {
                    kind: HapticEventKind::Error,
                    at_ms: 0,
                    duration_ms: 0,
                    intensity: Some((0.90 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(req.sharpness.unwrap_or(0.70)),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 95,
                    duration_ms: 0,
                    intensity: Some((0.95 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(0.75),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 190,
                    duration_ms: 0,
                    intensity: Some((0.70 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(0.40),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
            ],
            "pulse" => vec![HapticEvent {
                kind: HapticEventKind::Transient,
                at_ms: 0,
                duration_ms: req.duration_ms.unwrap_or(0),
                intensity: Some(req.intensity.unwrap_or(0.68)),
                sharpness: Some(req.sharpness.unwrap_or(0.45)),
                low_frequency: req.low_frequency,
                high_frequency: req.high_frequency,
            }],
            "drive" | "engine" => {
                let dur = req.duration_ms.unwrap_or(1_400).clamp(100, MAX_HAPTIC_DURATION_MS);
                let mut out = vec![HapticEvent {
                    kind: HapticEventKind::Continuous,
                    at_ms: 0,
                    duration_ms: dur,
                    intensity: Some((0.36 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(req.sharpness.unwrap_or(0.18)),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                }];
                for (at_ms, base_int, sharp) in
                    [(180, 0.50, 0.20), (420, 0.48, 0.20), (700, 0.54, 0.24), (1000, 0.50, 0.20)]
                {
                    if at_ms < dur {
                        out.push(HapticEvent {
                            kind: HapticEventKind::Transient,
                            at_ms,
                            duration_ms: 0,
                            intensity: Some((base_int * scale).clamp(0.0, 1.0)),
                            sharpness: Some(sharp),
                            low_frequency: None,
                            high_frequency: None,
                        });
                    }
                }
                out
            }
            "shoot" | "gunshot" => vec![
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 0,
                    duration_ms: 0,
                    intensity: Some(scale.clamp(0.0, 1.0)),
                    sharpness: Some(req.sharpness.unwrap_or(0.92)),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 80,
                    duration_ms: 0,
                    intensity: Some((0.50 * scale).clamp(0.0, 1.0)),
                    sharpness: Some(0.35),
                    low_frequency: None,
                    high_frequency: None,
                },
            ],
            _ => {
                let dur = req.duration_ms.unwrap_or(0);
                let kind = if dur > 0 { HapticEventKind::Continuous } else { HapticEventKind::Transient };
                vec![HapticEvent {
                    kind,
                    at_ms: 0,
                    duration_ms: dur,
                    intensity: Some(req.intensity.unwrap_or(0.70)),
                    sharpness: Some(req.sharpness.unwrap_or(0.50)),
                    low_frequency: req.low_frequency,
                    high_frequency: req.high_frequency,
                }]
            }
        }
    }
}

/// Adaptive trigger configuration payload for `haptics.set_trigger` (DualSense).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HapticTriggerRequest {
    #[serde(default)]
    pub side: HapticTriggerSide,
    #[serde(default)]
    pub mode: HapticTriggerMode,
    /// Normalized start position (`0.0..=1.0`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_position: Option<f32>,
    /// Normalized end position (`0.0..=1.0`) for `slope` / `weapon`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_position: Option<f32>,
    /// Primary strength / amplitude (`0.0..=1.0`) for `feedback`, `weapon`, `vibration`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strength: Option<f32>,
    /// Start strength (`0.0..=1.0`) for `slope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_strength: Option<f32>,
    /// End strength (`0.0..=1.0`) for `slope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_strength: Option<f32>,
    /// Normalized vibration frequency (`0.0..=1.0`) for `vibration` or oscillating `zones`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency: Option<f32>,
    /// Arbitrary 10-zone resistance/amplitude curve (`0.0..=1.0` per travel zone) for `mode: "zones"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub zone_strengths: Vec<f32>,
    /// Direct DualSense trigger firmware effect bytes (`1..=11` bytes) for `mode: "raw"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub raw_bytes: Vec<u8>,
}

impl PartialEq for HapticTriggerRequest {
    fn eq(&self, other: &Self) -> bool {
        self.side == other.side
            && self.mode == other.mode
            && opt_f32_eq(self.start_position, other.start_position)
            && opt_f32_eq(self.end_position, other.end_position)
            && opt_f32_eq(self.strength, other.strength)
            && opt_f32_eq(self.start_strength, other.start_strength)
            && opt_f32_eq(self.end_strength, other.end_strength)
            && opt_f32_eq(self.frequency, other.frequency)
            && self.zone_strengths.len() == other.zone_strengths.len()
            && self.zone_strengths.iter().zip(&other.zone_strengths).all(|(a, b)| a.to_bits() == b.to_bits())
            && self.raw_bytes == other.raw_bytes
    }
}

impl Eq for HapticTriggerRequest {}

impl HapticTriggerRequest {
    pub fn sanitized(mut self) -> Self {
        let clamp01 = |v: Option<f32>| v.filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 1.0));
        self.start_position = clamp01(self.start_position);
        self.end_position = clamp01(self.end_position);
        self.strength = clamp01(self.strength);
        self.start_strength = clamp01(self.start_strength);
        self.end_strength = clamp01(self.end_strength);
        self.frequency = clamp01(self.frequency);
        self.zone_strengths.truncate(10);
        for s in &mut self.zone_strengths {
            *s = if s.is_finite() { s.clamp(0.0, 1.0) } else { 0.0 };
        }
        self.raw_bytes.truncate(11);
        self
    }
}

/// Live haptic command broadcast from `icebowd` to connected clients over `icebow/2`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PluginHapticCommand {
    Play {
        plugin: String,
        #[serde(flatten)]
        request: HapticPlayRequest,
        /// Set when the host daemon already drove a local game controller so a desktop client on
        /// the same machine avoids double-firing controller haptics while device haptics still fire.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        controller_handled_on_host: bool,
    },
    SetTrigger {
        plugin: String,
        #[serde(flatten)]
        request: HapticTriggerRequest,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        controller_handled_on_host: bool,
    },
    Stop {
        plugin: String,
        #[serde(default)]
        target: HapticTarget,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        controller_handled_on_host: bool,
    },
}

/// Live notice command broadcast from `icebowd` to connected apps over `icebow/2`
/// (`"inject": ["notices"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum PluginNoticeCommand {
    Post {
        plugin: String,
        id: String,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<crate::SessionId>,
    },
    Clear {
        plugin: String,
        id: String,
    },
    #[serde(other)]
    Unknown,
}

/// Connected game controller metadata reported by `haptics.status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HapticControllerInfo {
    pub name: String,
    /// Controller family: `"dualsense"`, `"xbox"`, `"switch_pro"`, or `"generic"`.
    pub family: String,
    pub haptics_available: bool,
    pub adaptive_triggers_available: bool,
}

/// Snapshot returned by `haptics.status`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HapticStatus {
    pub device_haptics_available: bool,
    pub controller_haptics_available: bool,
    pub adaptive_triggers_available: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controllers: Vec<HapticControllerInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_id_and_tool_validation() {
        assert!(valid_plugin_id("preview-tunnel"));
        assert!(valid_plugin_id("sqlite_viewer"));
        assert!(!valid_plugin_id("agent"));
        assert!(!valid_plugin_id("icebow"));
        assert!(!valid_plugin_id("data"));
        assert!(!valid_plugin_id("secrets"));
        assert!(!valid_plugin_id("installed"));
        assert!(!valid_plugin_id("bad__id"));
        assert!(!valid_plugin_id("trailing_"));
        assert!(!valid_plugin_id("1starts-digit"));
        assert!(!valid_plugin_id("UpperCase"));

        let encoded = encode_plugin_tool_name("preview-tunnel", "open_url").unwrap();
        assert_eq!(encoded, "plugin_preview-tunnel__open_url");
        assert_eq!(decode_plugin_tool_name(&encoded), Some(("preview-tunnel", "open_url")));
        assert_eq!(decode_plugin_tool_name("start_session"), None);
        assert_eq!(decode_plugin_tool_name("plugin_agent__open"), None);
        assert_eq!(decode_plugin_tool_name("plugin_trailing___open"), None);

        assert!(valid_source_item_id("ENG-412"));
        assert!(valid_source_item_id("docs/auth-v2"));
        assert!(!valid_source_item_id("a)b"));
        assert!(!valid_source_item_id("a[b]"));
        assert!(!valid_source_item_id("../secret"));
        assert!(!valid_source_item_id(""));

        let tier: PluginTier = serde_json::from_str("\"wasm_future\"").unwrap();
        assert_eq!(tier, PluginTier::Unknown);
        let kind: PluginConfigKind = serde_json::from_str("\"slider\"").unwrap();
        assert_eq!(kind, PluginConfigKind::Unknown);
        let agent_model_kind: PluginConfigKind = serde_json::from_str("\"agent_model\"").unwrap();
        assert_eq!(agent_model_kind, PluginConfigKind::AgentModel);
        assert_eq!(serde_json::to_string(&PluginConfigKind::AgentModel).unwrap(), "\"agent_model\"");

        let parsed = PluginAgentModel::from_value(&serde_json::json!({
            "agent": " claude-agent-acp ",
            "model": " sonnet ",
            "effort": " high "
        }))
        .unwrap();
        assert_eq!(parsed.agent, "claude-agent-acp");
        assert_eq!(parsed.model, "sonnet");
        assert_eq!(parsed.effort, "high");
        assert_eq!(
            parsed.to_value(),
            serde_json::json!({ "agent": "claude-agent-acp", "model": "sonnet", "effort": "high" })
        );
        let auto_cleared = PluginAgentModel::from_value(&serde_json::json!({
            "agent": "auto",
            "model": "sonnet",
            "effort": "high"
        }))
        .unwrap();
        assert!(auto_cleared.is_empty());
        assert_eq!(auto_cleared.to_value(), serde_json::json!({}));
        assert!(PluginAgentModel::from_value(&serde_json::json!("bad")).is_none());
        let tone: PluginCardTone = serde_json::from_str("\"purple\"").unwrap();
        assert_eq!(tone, PluginCardTone::Unknown);

        let icon: PluginIcon = serde_json::from_str("\"mail\"").unwrap();
        assert_eq!(icon, PluginIcon::Mail);
        let fallback: PluginIcon = serde_json::from_str("\"future_icon\"").unwrap();
        assert_eq!(fallback, PluginIcon::Plug);

        let badge = PluginDockBadge { count: Some(120), dot: false, tone: PluginDockBadgeTone::Attention };
        assert_eq!(badge.label().as_deref(), Some("99+"));
        let dot_badge = PluginDockBadge { count: None, dot: true, tone: PluginDockBadgeTone::Live };
        assert_eq!(dot_badge.label().as_deref(), Some(""));
        assert!(PluginDockBadge::default().is_empty());

        let dock_item = PluginDockItem {
            plugin: "gmail".into(),
            id: "inbox".into(),
            label: "Gmail".into(),
            icon: PluginIcon::Mail,
            canvas: "inbox".into(),
            badge: Some(badge),
        };
        assert_eq!(dock_item.key(), "gmail:inbox");
        let encoded = serde_json::to_string(&dock_item).unwrap();
        let decoded: PluginDockItem = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, dock_item);

        let approval: PluginToolApproval = serde_json::from_str("\"always\"").unwrap();
        assert_eq!(approval, PluginToolApproval::Always);
        let unknown_approval: PluginToolApproval = serde_json::from_str("\"biometric\"").unwrap();
        assert_eq!(unknown_approval, PluginToolApproval::Unknown);

        let conn = ConnectorAccountSummary {
            id: "google:work@acme.com".into(),
            provider: "google".into(),
            label: "work@acme.com".into(),
            scopes: vec!["https://www.googleapis.com/auth/calendar.readonly".into()],
            scope_warnings: Vec::new(),
            status: ConnectorStatus::Connected,
            credential: ConnectorCredential::OAuth,
            expires_at_ms: 1_800_000_000_000,
            secret_version: 1,
        };
        let decoded_conn: ConnectorAccountSummary =
            serde_json::from_str(&serde_json::to_string(&conn).unwrap()).unwrap();
        assert_eq!(decoded_conn, conn);

        let notice_post = PluginNoticeCommand::Post {
            plugin: "linear".into(),
            id: "eng-41".into(),
            title: "Linear \u{00b7} ENG-41".into(),
            body: "Assigned to you.".into(),
            session: Some(crate::SessionId("w4".into())),
        };
        let encoded_notice = serde_json::to_value(&notice_post).unwrap();
        assert_eq!(encoded_notice["action"], "post");
        assert_eq!(serde_json::from_value::<PluginNoticeCommand>(encoded_notice).unwrap(), notice_post);
        let notice_clear = PluginNoticeCommand::Clear { plugin: "linear".into(), id: "eng-41".into() };
        assert_eq!(
            serde_json::from_value::<PluginNoticeCommand>(serde_json::to_value(&notice_clear).unwrap()).unwrap(),
            notice_clear
        );
        assert_eq!(
            serde_json::from_str::<PluginNoticeCommand>(r#"{"action":"snooze","id":"x"}"#).unwrap(),
            PluginNoticeCommand::Unknown
        );
        let legacy_summary: PluginSummary = serde_json::from_value(serde_json::json!({
            "id": "linear",
            "name": "Linear",
            "version": "1.0.0",
            "enabled": true
        }))
        .unwrap();
        assert!(legacy_summary.notices_enabled, "older host payloads default notices_enabled to true");

        let play_cmd = PluginHapticCommand::Play {
            plugin: "demo".into(),
            request: HapticPlayRequest {
                target: HapticTarget::All,
                style: Some("drive".into()),
                intensity: Some(1.5),
                sharpness: Some(-0.2),
                duration_ms: Some(99_999),
                ..HapticPlayRequest::default()
            }
            .sanitized(),
            controller_handled_on_host: true,
        };
        let wire = serde_json::to_string(&play_cmd).unwrap();
        let decoded_cmd: PluginHapticCommand = serde_json::from_str(&wire).unwrap();
        assert_eq!(decoded_cmd, play_cmd);
        let PluginHapticCommand::Play { request, .. } = decoded_cmd else { unreachable!() };
        assert_eq!(request.intensity, Some(1.0));
        assert_eq!(request.sharpness, Some(0.0));
        assert_eq!(request.duration_ms, Some(MAX_HAPTIC_DURATION_MS));
        assert_eq!(request.resolved_events().len(), 5);

        // Multi-event custom timeline sorts by `at_ms` and preserves arbitrary event kinds.
        let heartbeat = HapticPlayRequest {
            events: vec![
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 140,
                    intensity: Some(0.55),
                    sharpness: Some(0.2),
                    ..HapticEvent::default()
                },
                HapticEvent {
                    kind: HapticEventKind::Transient,
                    at_ms: 0,
                    intensity: Some(0.9),
                    sharpness: Some(0.3),
                    ..HapticEvent::default()
                },
            ],
            ..HapticPlayRequest::default()
        }
        .resolved_events();
        assert_eq!(heartbeat.len(), 2);
        assert_eq!(heartbeat[0].at_ms, 0);
        assert_eq!(heartbeat[1].at_ms, 140);

        let zones_req = HapticTriggerRequest {
            side: HapticTriggerSide::Right,
            mode: HapticTriggerMode::Zones,
            zone_strengths: vec![0.0, 0.2, 0.8, 0.2, 0.0, 0.0, 0.0, 0.9, 1.0, 1.0, 0.5],
            ..HapticTriggerRequest::default()
        }
        .sanitized();
        assert_eq!(zones_req.zone_strengths.len(), 10);
    }

    #[test]
    fn action_and_draft_wire_types_round_trip_and_stay_backwards_compatible() {
        // Older hosts omit `gives`; older apps deserialize `PluginCommandGives::Prompt`.
        let legacy_cmd: PluginCommandSpec =
            serde_json::from_str(r#"{"plugin":"demo","name":"triage","description":"Triage"}"#).unwrap();
        assert_eq!(legacy_cmd.gives, PluginCommandGives::Prompt);
        let wire_prompt = serde_json::to_string(&legacy_cmd).unwrap();
        assert!(!wire_prompt.contains("gives"), "default prompt mode is omitted on the wire");

        let draft_cmd = PluginCommandSpec {
            plugin: "demo".into(),
            name: "standup".into(),
            description: "Draft standup".into(),
            hint: String::new(),
            gives: PluginCommandGives::Draft,
        };
        let decoded_draft: PluginCommandSpec =
            serde_json::from_str(&serde_json::to_string(&draft_cmd).unwrap()).unwrap();
        assert_eq!(decoded_draft, draft_cmd);
        assert_eq!(serde_json::from_str::<PluginCommandGives>("\"future\"").unwrap(), PluginCommandGives::Unknown);
        assert_eq!(serde_json::from_str::<PluginActionTarget>("\"future\"").unwrap(), PluginActionTarget::Unknown);

        let spec = PluginActionSpec {
            plugin: "reader".into(),
            id: "read".into(),
            label: "Read aloud".into(),
            icon: PluginIcon::Sparkles,
            on: vec![PluginActionTarget::Reply, PluginActionTarget::Selection],
        };
        let decoded_spec: PluginActionSpec = serde_json::from_str(&serde_json::to_string(&spec).unwrap()).unwrap();
        assert_eq!(decoded_spec, spec);

        let item = PluginActionItem::Selection {
            session: crate::SessionId("w-abc123".into()),
            text: "hello".into(),
            path: Some("src/lib.rs".into()),
        };
        let wire_item = serde_json::to_string(&item).unwrap();
        assert!(wire_item.contains("\"on\":\"selection\""));
        let decoded_item: PluginActionItem = serde_json::from_str(&wire_item).unwrap();
        assert_eq!(decoded_item, item);
        assert_eq!(decoded_item.target(), PluginActionTarget::Selection);

        let ok_ans: PluginActionAnswer = serde_json::from_str("{}").unwrap();
        assert_eq!(ok_ans, PluginActionAnswer::default());
        let say_ans: PluginActionAnswer = serde_json::from_str(r#"{"say":"Added to ENG-41"}"#).unwrap();
        assert_eq!(say_ans.say.as_deref(), Some("Added to ENG-41"));
    }

    #[test]
    fn plugin_network_access_wire_backward_and_forward_compatible() {
        // Older host omitting `network` deserializes cleanly to `None`.
        let older: PluginSummary = serde_json::from_value(serde_json::json!({
            "id": "linear",
            "name": "Linear",
            "version": "0.1.0",
            "enabled": true
        }))
        .unwrap();
        assert_eq!(older.network, None);

        // Newer host variant unknown to an older app deserializes to `Unknown`.
        let future: PluginSummary = serde_json::from_value(serde_json::json!({
            "id": "future",
            "name": "Future",
            "version": "0.1.0",
            "enabled": true,
            "network": { "kind": "mesh_only", "peers": ["a"] }
        }))
        .unwrap();
        assert_eq!(future.network, Some(PluginNetworkAccess::Unknown));

        // Round-trip all known variants.
        for access in [
            PluginNetworkAccess::None,
            PluginNetworkAccess::Any,
            PluginNetworkAccess::Servers {
                servers: vec!["api.atlassian.com".into()],
                config_servers: vec![
                    PluginConfigServer {
                        key: "site_url".into(),
                        label: "Site URL".into(),
                        server: "acme.atlassian.net".into(),
                    },
                    PluginConfigServer { key: "backup".into(), label: "Backup".into(), server: String::new() },
                ],
            },
        ] {
            let encoded = serde_json::to_string(&access).unwrap();
            let decoded: PluginNetworkAccess = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, access);
        }
    }
}
