use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const RESERVED_PLUGIN_IDS: &[&str] =
    &["agent", "icebow", "host", "auto", "custom", "plugin", "data", "secrets", "installed"];

pub const MAX_PLUGIN_CARD_ACTIONS: usize = 3;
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

/// A composer slash command (`/spell`) contributed by an enabled plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommandSpec {
    pub plugin: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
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
    #[serde(other)]
    Unknown,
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

/// Curated icon set for plugin `dock` entries (maps natively to Icebow `Icon` glyphs and iOS SF
/// Symbols without untrusted SVG injection).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginDockIcon {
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
    pub icon: PluginDockIcon,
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

/// Live health status of a host-owned OAuth connection account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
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
pub enum ConnectionCredential {
    ApiKey,
    /// Also what an older or newer host's unknown kind reads as.
    #[default]
    #[serde(rename = "oauth", other)]
    OAuth,
}

impl ConnectionCredential {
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
pub struct ConnectionAccountSummary {
    pub id: String,
    pub provider: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_warnings: Vec<String>,
    #[serde(default)]
    pub status: ConnectionStatus,
    #[serde(default, skip_serializing_if = "ConnectionCredential::is_oauth")]
    pub credential: ConnectionCredential,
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

/// Pending PKCE OAuth authorization session returned by `Call::StartConnectionAuth`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedConnectionAuth {
    pub auth_id: String,
    pub provider: String,
    pub authorize_url: String,
    pub state: String,
    pub redirect_uri: String,
    /// True when `icebowd` is listening on a local `127.0.0.1` callback port; false when a remote
    /// device (phone/tablet) must intercept `icebow://oauth/callback` and call `connections.finishAuth`.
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
pub struct ConnectionSecretEntry {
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

impl std::fmt::Debug for ConnectionSecretEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionSecretEntry")
            .field("id", &self.id)
            .field("secret_version", &self.secret_version)
            .field("access_token", &"<redacted>")
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scopes", &self.scopes)
            .finish()
    }
}

/// Identifier pair referencing one synced plugin secret key for `connections.exportSecrets`.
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
pub struct ConnectionSecretBundle {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forges: Vec<ForgeSecretEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oauth_apps: Vec<OAuthAppSecretEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<ConnectionSecretEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSecretEntry>,
}

impl ConnectionSecretBundle {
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

/// Host-reported status and contributions of one installed plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub tier: PluginTier,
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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub running: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sandboxed: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inject: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interceptors: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<PluginCommandSpec>,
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
    pub providers: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub trouble: String,
    /// Optional OS family allowlist (`"macos"`, `"windows"`, `"linux"`). Empty means all platforms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    /// Host-local enable/disable override when diverging from the synced fleet toggle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_enabled_override: Option<bool>,
    #[serde(default)]
    pub scorecard: PluginScorecard,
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
        let tone: PluginCardTone = serde_json::from_str("\"purple\"").unwrap();
        assert_eq!(tone, PluginCardTone::Unknown);

        let icon: PluginDockIcon = serde_json::from_str("\"mail\"").unwrap();
        assert_eq!(icon, PluginDockIcon::Mail);
        let fallback: PluginDockIcon = serde_json::from_str("\"future_icon\"").unwrap();
        assert_eq!(fallback, PluginDockIcon::Plug);

        let badge = PluginDockBadge { count: Some(120), dot: false, tone: PluginDockBadgeTone::Attention };
        assert_eq!(badge.label().as_deref(), Some("99+"));
        let dot_badge = PluginDockBadge { count: None, dot: true, tone: PluginDockBadgeTone::Live };
        assert_eq!(dot_badge.label().as_deref(), Some(""));
        assert!(PluginDockBadge::default().is_empty());

        let dock_item = PluginDockItem {
            plugin: "gmail".into(),
            id: "inbox".into(),
            label: "Gmail".into(),
            icon: PluginDockIcon::Mail,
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

        let conn = ConnectionAccountSummary {
            id: "google:work@acme.com".into(),
            provider: "google".into(),
            label: "work@acme.com".into(),
            scopes: vec!["https://www.googleapis.com/auth/calendar.readonly".into()],
            scope_warnings: Vec::new(),
            status: ConnectionStatus::Connected,
            credential: ConnectionCredential::OAuth,
            expires_at_ms: 1_800_000_000_000,
            secret_version: 1,
        };
        let decoded_conn: ConnectionAccountSummary =
            serde_json::from_str(&serde_json::to_string(&conn).unwrap()).unwrap();
        assert_eq!(decoded_conn, conn);
    }
}
