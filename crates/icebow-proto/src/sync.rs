//! Cross-device LWW sync snapshot (`SharedConfig`) for portable user instructions.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ConnectorCredential, ConnectorStatus, DEFAULT_REX_PORT, ForgeKind, PluginIcon, valid_plugin_id};

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn default_rex_port() -> u16 {
    DEFAULT_REX_PORT
}

fn is_default_rex_port(port: &u16) -> bool {
    *port == DEFAULT_REX_PORT
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Synced LWW configuration for one routable user-configured Rex server (keyed by canonical
/// portable endpoint key from [`crate::canonical_rex_sync_key`]).
///
/// Purely machine-local transports (`unix://`, loopback) are omitted from `SharedConfig` so they
/// remain scoped to their owning computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedRexHost {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<String>,
    #[serde(default = "default_rex_port", skip_serializing_if = "is_default_rex_port")]
    pub port: u16,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub notify_blocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

impl Default for SyncedRexHost {
    fn default() -> Self {
        Self {
            updated_ms: 0,
            label: String::new(),
            host: String::new(),
            endpoints: Vec::new(),
            port: DEFAULT_REX_PORT,
            enabled: true,
            notify_blocked: true,
            icon: None,
            deleted: false,
        }
    }
}

/// Synced LWW state of one changeable Icebow instruction piece.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedPiece {
    /// Milliseconds since Unix epoch when this piece was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    /// The person's replacement words, or `None` when using Icebow's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Icebow's words at the time `yours` was written (used for `moved` detection).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

pub const MAX_TEMPLATE_CHARS: usize = 4_000;
pub const MAX_INSTRUCTION_CHARS: usize = 10_000;
/// Maximum number of `/spells` or slash commands pinned above the Line.
pub const MAX_PINNED_SPELLS: usize = 3;

/// Whether `name` is a valid slash-command / spell name (stored without a leading `/`) that may
/// be pinned above the Line. Excludes `"artifact"`, which opens a local picker rather than running
/// an agent command.
pub fn valid_pinned_spell(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && !trimmed.eq_ignore_ascii_case("artifact")
        && trimmed.chars().all(|c| !c.is_whitespace() && !c.is_control() && c != ',' && c != '/')
}

/// Trims, strips any leading `/`, validates, deduplicates (case-insensitively), and caps a list of
/// pinned `/spells` at [`MAX_PINNED_SPELLS`].
pub fn normalize_pinned_spells<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let trimmed = raw.trim();
        let clean = trimmed.strip_prefix('/').unwrap_or(trimmed);
        if !valid_pinned_spell(clean) {
            continue;
        }
        if !out.iter().any(|existing: &String| existing.eq_ignore_ascii_case(clean)) {
            out.push(clean.to_owned());
            if out.len() >= MAX_PINNED_SPELLS {
                break;
            }
        }
    }
    out
}

/// Keep the original empty key on the wire for provider-wide instructions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderInstructions {
    #[serde(default, rename = "", skip_serializing_if = "is_default_synced_text")]
    pub all_models: SyncedText,
    #[serde(flatten)]
    pub models: BTreeMap<String, SyncedText>,
}

impl ProviderInstructions {
    pub fn for_model(&self, model: &str) -> Option<&SyncedText> {
        if model.is_empty() { Some(&self.all_models) } else { self.models.get(model) }
    }

    pub fn for_model_mut(&mut self, model: &str) -> &mut SyncedText {
        if model.is_empty() { &mut self.all_models } else { self.models.entry(model.to_owned()).or_default() }
    }
}

fn merge_instruction(current: &mut SyncedText, incoming: &SyncedText) -> bool {
    if lww_wins(current.updated_ms, current, incoming.updated_ms, incoming) {
        *current = incoming.clone();
        return true;
    }
    false
}

/// Synced LWW text value.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedText {
    /// Milliseconds since Unix epoch when this text was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

fn is_default_synced_text(v: &SyncedText) -> bool {
    v.updated_ms == 0 && v.text.is_empty()
}

/// Synced non-secret LWW metadata for one code forge connection (keyed by normalized host).
/// Token values never enter `SharedConfig`; they sync separately between host Keychain vaults.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedForge {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub kind: ForgeKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_secret: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced non-secret LWW metadata for one OAuth 2.0 client app (keyed by provider id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedOAuthApp {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub authorize_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_url: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_secret: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced non-secret LWW metadata for one connected OAuth account (keyed by account id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedConnector {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub status: ConnectorStatus,
    #[serde(default, skip_serializing_if = "ConnectorCredential::is_oauth")]
    pub credential: ConnectorCredential,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    /// Whether the account's tokens were granted through Icebow's OAuth broker, so every host
    /// refreshes them there rather than at the provider with its own app.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub via_broker: bool,
}

/// Synced LWW boolean value. `updated_ms == 0` means untouched default.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedBool {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub value: bool,
}

fn is_default_synced_bool(v: &SyncedBool) -> bool {
    v.updated_ms == 0 && !v.value
}

/// Synced LWW integer value. `updated_ms == 0` means untouched default.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedU64 {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub value: u64,
}

fn is_default_synced_u64(v: &SyncedU64) -> bool {
    v.updated_ms == 0 && v.value == 0
}

/// Portable cross-device LWW agent preferences (default provider, failover policy, compaction,
/// Guardian auto-review, and per-agent default options keyed by `"<agent_name>:<option_id>"`).
/// Machine-local binaries, sign-in tokens, enable/disable overrides, and custom commands stay local.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedAgentPrefs {
    #[serde(default, skip_serializing_if = "is_default_synced_text")]
    pub default_agent: SyncedText,
    #[serde(default, skip_serializing_if = "is_default_synced_bool")]
    pub auto_failover: SyncedBool,
    #[serde(default, skip_serializing_if = "is_default_synced_string_list")]
    pub failover_order: SyncedStringList,
    #[serde(default, skip_serializing_if = "is_default_synced_u64")]
    pub compact_at: SyncedU64,
    #[serde(default, skip_serializing_if = "is_default_synced_bool")]
    pub guardian: SyncedBool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, SyncedText>,
    /// Per-provider team/auto access overrides keyed by agent ID (`"allowed"`, `"ask"`, `"manual_only"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub team_access: BTreeMap<String, SyncedText>,
}

impl SyncedAgentPrefs {
    pub fn is_empty(&self) -> bool {
        is_default_synced_text(&self.default_agent)
            && is_default_synced_bool(&self.auto_failover)
            && is_default_synced_string_list(&self.failover_order)
            && is_default_synced_u64(&self.compact_at)
            && is_default_synced_bool(&self.guardian)
            && self.options.is_empty()
            && self.team_access.is_empty()
    }

    pub fn merge(&mut self, incoming: &Self) -> bool {
        let mut changed = false;
        let before = self.options.len();
        self.options.retain(|k, v| !k.trim().is_empty() && v.updated_ms > 0);
        changed |= self.options.len() != before;
        let before_access = self.team_access.len();
        self.team_access.retain(|k, v| !k.trim().is_empty() && v.updated_ms > 0);
        changed |= self.team_access.len() != before_access;
        if lww_wins(
            self.default_agent.updated_ms,
            &self.default_agent,
            incoming.default_agent.updated_ms,
            &incoming.default_agent,
        ) {
            self.default_agent = incoming.default_agent.clone();
            changed = true;
        }
        if lww_wins(
            self.auto_failover.updated_ms,
            &self.auto_failover,
            incoming.auto_failover.updated_ms,
            &incoming.auto_failover,
        ) {
            self.auto_failover = incoming.auto_failover.clone();
            changed = true;
        }
        if lww_wins(
            self.failover_order.updated_ms,
            &self.failover_order,
            incoming.failover_order.updated_ms,
            &incoming.failover_order,
        ) {
            self.failover_order = incoming.failover_order.clone();
            changed = true;
        }
        if lww_wins(self.compact_at.updated_ms, &self.compact_at, incoming.compact_at.updated_ms, &incoming.compact_at)
        {
            self.compact_at = incoming.compact_at.clone();
            changed = true;
        }
        if lww_wins(self.guardian.updated_ms, &self.guardian, incoming.guardian.updated_ms, &incoming.guardian) {
            self.guardian = incoming.guardian.clone();
            changed = true;
        }
        if self.options.keys().any(|key| key.starts_with(AGY_OPTIONS_BEFORE)) {
            self.options = options_by_present_names(&self.options);
            changed = true;
        }
        let options = options_by_present_names(&incoming.options);
        changed |= merge_lww_map(&mut self.options, &options, |v| v.updated_ms, |_, v| v.updated_ms > 0);
        changed |=
            merge_lww_map(&mut self.team_access, &incoming.team_access, |v| v.updated_ms, |_, v| v.updated_ms > 0);
        changed
    }
}

/// Synced LWW string list (used for `pinned_dock` and `failover_order`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedStringList {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
}

fn is_default_synced_string_list(v: &SyncedStringList) -> bool {
    v.updated_ms == 0 && v.items.is_empty()
}

/// Portable install provenance for a synced plugin (never carries secret values).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SyncedPluginSource {
    BuiltIn,
    GitHub {
        repo: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subdir: Option<String>,
    },
    RemoteUrl {
        url: String,
    },
    /// Synthesized `icebow-plugin.json` for an MCP bridge (stdio or Streamable HTTP).
    Mcp {
        manifest_json: String,
    },
    /// Custom or shared plugin directory relayed on demand over encrypted `icebow/2`
    /// (`plugins.exportBundle` / `plugins.importBundle`). File bytes never enter `SharedConfig`.
    Bundle {
        #[serde(default)]
        byte_size: u64,
        #[serde(default)]
        file_count: u32,
    },
    #[serde(other)]
    Unknown,
}

/// Per-key LWW config value for a synced plugin.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedConfigValue {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default)]
    pub value: serde_json::Value,
}

/// Per-key write-only secret metadata for a synced plugin (values never enter `SharedConfig`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedSecretMeta {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub configured: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub secret_version: u64,
}

/// Synced non-secret LWW metadata for one portable plugin (keyed by plugin id).
///
/// `updated_ms` governs install/source/enabled/deleted/`installed_hash`. `purged_ms` tracks the
/// highest deletion timestamp so re-installing after a removal clears older `config` and `secrets`
/// associatively across offline hosts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedPlugin {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SyncedPluginSource>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The icon the plugin shows, for a computer or phone that cannot ask one that has it. `None` in
    /// records from before they kept it and the description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PluginIcon>,
    /// What the plugin says it does, cut short if it is long.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub installed_hash: String,
    /// Optional OS family allowlist (`"macos"`, `"windows"`, `"linux"`). Empty means all platforms.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<String>,
    /// Optional stable host ID (`HostId`) that owns global `schedules` for this plugin so crons do
    /// not double-fire across paired computers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_host: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub purged_ms: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub config: BTreeMap<String, SyncedConfigValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_auto_allow: BTreeMap<String, SyncedConfigValue>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: BTreeMap<String, SyncedSecretMeta>,
    /// LWW toggle for whether this plugin may send notices (`updated_ms == 0` means default on).
    #[serde(default, skip_serializing_if = "is_default_synced_bool")]
    pub notices: SyncedBool,
    /// Synced non-secret metadata for the plugin's webhook inbox keys/tokens (values never enter `SharedConfig`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_inbox: Option<SyncedSecretMeta>,
}

/// Portable cross-device LWW sync snapshot for user settings (instructions, non-secret
/// connection metadata, portable plugins, and pinned dock order).
///
/// Merging two `SharedConfig` values is commutative, associative, and idempotent:
/// newer `updated_ms` wins per key, with a deterministic tie-breaker on equal timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions: BTreeMap<String, SyncedPiece>,
    #[serde(default, skip_serializing_if = "is_default_synced_text")]
    pub own_words: SyncedText,
    /// Custom instructions by provider ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scoped_words: BTreeMap<String, ProviderInstructions>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub forges: BTreeMap<String, SyncedForge>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub oauth_apps: BTreeMap<String, SyncedOAuthApp>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub connectors: BTreeMap<String, SyncedConnector>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugins: BTreeMap<String, SyncedPlugin>,
    #[serde(default, skip_serializing_if = "is_default_synced_string_list")]
    pub pinned_dock: SyncedStringList,
    #[serde(default, skip_serializing_if = "is_default_synced_string_list")]
    pub pinned_spells: SyncedStringList,
    #[serde(default, skip_serializing_if = "SyncedAgentPrefs::is_empty")]
    pub agents: SyncedAgentPrefs,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rex_hosts: BTreeMap<String, SyncedRexHost>,
}

fn lww_wins<T: Serialize + PartialEq>(current_ms: u64, current: &T, incoming_ms: u64, incoming: &T) -> bool {
    if current == incoming {
        return false;
    }
    match incoming_ms.cmp(&current_ms) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            // Deterministic tie-breaker so convergence is commutative even on identical timestamps.
            let a = serde_json::to_string(current).unwrap_or_default();
            let b = serde_json::to_string(incoming).unwrap_or_default();
            b > a
        }
    }
}

fn is_active_instruction_piece(id: &str, piece: &SyncedPiece) -> bool {
    !id.trim().is_empty() && (piece.updated_ms > 0 || piece.yours.is_some() || piece.off || piece.deleted)
}

/// What agy's options were kept under before Icebow called it by its command. A computer or phone not
/// updated yet still sends them so.
const AGY_OPTIONS_BEFORE: &str = "Antigravity:";

/// Options keyed `"<agent_name>:<option_id>"`, by the names agents go by now: the latest choice, or
/// clearing, of each when kept under both.
pub fn options_by_present_names(options: &BTreeMap<String, SyncedText>) -> BTreeMap<String, SyncedText> {
    let mut named = BTreeMap::new();
    for (key, kept) in options {
        let key = key.strip_prefix(AGY_OPTIONS_BEFORE).map_or_else(|| key.clone(), |option| format!("agy:{option}"));
        merge_lww_map(&mut named, &BTreeMap::from([(key, kept.clone())]), |v| v.updated_ms, |_, _| true);
    }
    named
}

fn merge_lww_map<T: Clone + Serialize + PartialEq>(
    target: &mut BTreeMap<String, T>,
    incoming: &BTreeMap<String, T>,
    ts: impl Fn(&T) -> u64,
    active: impl Fn(&str, &T) -> bool,
) -> bool {
    let mut changed = false;
    for (id, value) in incoming {
        if id.trim().is_empty() {
            continue;
        }
        match target.get(id) {
            None if active(id, value) => {
                target.insert(id.clone(), value.clone());
                changed = true;
            }
            Some(current) if lww_wins(ts(current), current, ts(value), value) => {
                target.insert(id.clone(), value.clone());
                changed = true;
            }
            _ => {}
        }
    }
    changed
}

#[derive(PartialEq, Eq, Serialize)]
struct SyncedPluginBase<'a> {
    source: &'a Option<SyncedPluginSource>,
    name: &'a str,
    icon: Option<PluginIcon>,
    description: &'a str,
    installed_hash: &'a str,
    platforms: &'a [String],
    schedule_host: &'a Option<String>,
    enabled: bool,
    deleted: bool,
}

impl SyncedPlugin {
    fn base(&self) -> SyncedPluginBase<'_> {
        SyncedPluginBase {
            source: &self.source,
            name: &self.name,
            icon: self.icon,
            description: &self.description,
            installed_hash: &self.installed_hash,
            platforms: &self.platforms,
            schedule_host: &self.schedule_host,
            enabled: self.enabled,
            deleted: self.deleted,
        }
    }

    /// Effective Notices switch for this synced plugin (`true` until explicitly turned off).
    pub fn notices_enabled(&self) -> bool {
        if self.notices.updated_ms > 0 { self.notices.value } else { true }
    }

    /// Normalizes `purged_ms` and prunes `config`/`secrets` entries at or before `purged_ms`
    /// (and any inert entries with `updated_ms == 0` or empty keys).
    pub fn normalize(&mut self) -> bool {
        let mut changed = false;
        if self.deleted && self.updated_ms > self.purged_ms {
            self.purged_ms = self.updated_ms;
            changed = true;
        }
        let cutoff = self.purged_ms;
        let cfg_before = self.config.len();
        self.config.retain(|k, v| !k.trim().is_empty() && v.updated_ms > cutoff);
        changed |= self.config.len() != cfg_before;
        let tool_before = self.tool_auto_allow.len();
        self.tool_auto_allow.retain(|k, v| !k.trim().is_empty() && v.updated_ms > cutoff);
        changed |= self.tool_auto_allow.len() != tool_before;
        let sec_before = self.secrets.len();
        self.secrets.retain(|k, v| !k.trim().is_empty() && v.updated_ms > cutoff);
        changed |= self.secrets.len() != sec_before;
        if self.notices.updated_ms <= cutoff && !is_default_synced_bool(&self.notices) {
            self.notices = SyncedBool::default();
            changed = true;
        }
        if self.webhook_inbox.as_ref().is_some_and(|w| w.updated_ms <= cutoff) {
            self.webhook_inbox = None;
            changed = true;
        }
        changed
    }

    /// Merges `incoming` into `self` associatively, commutatively, and idempotently.
    pub fn merge(&mut self, incoming: &SyncedPlugin) -> bool {
        let mut changed = self.normalize();
        let next_purged =
            self.purged_ms.max(incoming.purged_ms).max(if incoming.deleted { incoming.updated_ms } else { 0 });
        if next_purged > self.purged_ms {
            self.purged_ms = next_purged;
            changed = true;
        }
        if lww_wins(self.updated_ms, &self.base(), incoming.updated_ms, &incoming.base()) {
            self.updated_ms = incoming.updated_ms;
            self.source = incoming.source.clone();
            self.name = incoming.name.clone();
            self.icon = incoming.icon;
            self.description = incoming.description.clone();
            self.installed_hash = incoming.installed_hash.clone();
            self.platforms = incoming.platforms.clone();
            self.schedule_host = incoming.schedule_host.clone();
            self.enabled = incoming.enabled;
            self.deleted = incoming.deleted;
            changed = true;
        } else if incoming.updated_ms > self.updated_ms {
            // Identical base fields with a newer timestamp (e.g. re-install after a tombstone)
            // must still advance `updated_ms` so merging stays associative.
            self.updated_ms = incoming.updated_ms;
            changed = true;
        }
        let cutoff = self.purged_ms;
        changed |= merge_lww_map(&mut self.config, &incoming.config, |v| v.updated_ms, |_, v| v.updated_ms > cutoff);
        changed |= merge_lww_map(
            &mut self.tool_auto_allow,
            &incoming.tool_auto_allow,
            |v| v.updated_ms,
            |_, v| v.updated_ms > cutoff,
        );
        changed |= merge_lww_map(&mut self.secrets, &incoming.secrets, |v| v.updated_ms, |_, v| v.updated_ms > cutoff);
        if incoming.notices.updated_ms > cutoff
            && lww_wins(self.notices.updated_ms, &self.notices, incoming.notices.updated_ms, &incoming.notices)
        {
            self.notices = incoming.notices.clone();
            changed = true;
        }
        if let Some(inc_inbox) = &incoming.webhook_inbox
            && inc_inbox.updated_ms > cutoff
        {
            match &self.webhook_inbox {
                None => {
                    self.webhook_inbox = Some(inc_inbox.clone());
                    changed = true;
                }
                Some(cur) if lww_wins(cur.updated_ms, cur, inc_inbox.updated_ms, inc_inbox) => {
                    self.webhook_inbox = Some(inc_inbox.clone());
                    changed = true;
                }
                _ => {}
            }
        }
        changed |= self.normalize();
        changed
    }
}

impl SharedConfig {
    fn prune_inert(&mut self) -> bool {
        let before = self.instructions.len()
            + self.forges.len()
            + self.oauth_apps.len()
            + self.connectors.len()
            + self.plugins.len()
            + self.rex_hosts.len();
        self.instructions.retain(|id, p| is_active_instruction_piece(id, p));
        self.forges.retain(|id, f| !id.trim().is_empty() && f.updated_ms > 0);
        self.oauth_apps.retain(|id, a| !id.trim().is_empty() && a.updated_ms > 0);
        self.connectors.retain(|id, c| !id.trim().is_empty() && c.updated_ms > 0);
        self.plugins.retain(|id, p| valid_plugin_id(id) && p.updated_ms > 0);
        self.rex_hosts.retain(|id, r| !id.trim().is_empty() && r.updated_ms > 0);
        let mut changed = self.instructions.len()
            + self.forges.len()
            + self.oauth_apps.len()
            + self.connectors.len()
            + self.plugins.len()
            + self.rex_hosts.len()
            != before;
        for plugin in self.plugins.values_mut() {
            changed |= plugin.normalize();
        }
        changed
    }

    /// Merges `incoming` into `self` using per-entry LWW rules.
    /// Returns `true` if `self` changed.
    pub fn merge(&mut self, incoming: &SharedConfig) -> bool {
        let mut changed = self.prune_inert();
        changed |= merge_lww_map(
            &mut self.instructions,
            &incoming.instructions,
            |p| p.updated_ms,
            is_active_instruction_piece,
        );
        for (provider, scopes) in &incoming.scoped_words {
            if provider.trim().is_empty() {
                continue;
            }
            let valid =
                |words: &SyncedText| words.updated_ms > 0 && words.text.chars().count() <= MAX_INSTRUCTION_CHARS;
            if valid(&scopes.all_models) {
                let current = self.scoped_words.entry(provider.clone()).or_default();
                changed |= merge_instruction(&mut current.all_models, &scopes.all_models);
            }
            for (model, words) in &scopes.models {
                if !model.is_empty() && valid(words) {
                    let current = self.scoped_words.entry(provider.clone()).or_default();
                    changed |= merge_instruction(current.models.entry(model.clone()).or_default(), words);
                }
            }
        }
        changed |= merge_lww_map(&mut self.forges, &incoming.forges, |f| f.updated_ms, |_, f| f.updated_ms > 0);
        changed |= merge_lww_map(&mut self.oauth_apps, &incoming.oauth_apps, |a| a.updated_ms, |_, a| a.updated_ms > 0);
        changed |= merge_lww_map(&mut self.connectors, &incoming.connectors, |c| c.updated_ms, |_, c| c.updated_ms > 0);
        for (id, value) in &incoming.plugins {
            if !valid_plugin_id(id) || value.updated_ms == 0 {
                continue;
            }
            match self.plugins.get_mut(id) {
                None => {
                    let mut entry = value.clone();
                    entry.normalize();
                    self.plugins.insert(id.clone(), entry);
                    changed = true;
                }
                Some(current) => {
                    changed |= current.merge(value);
                }
            }
        }
        if incoming.own_words.text.chars().count() <= MAX_INSTRUCTION_CHARS {
            changed |= merge_instruction(&mut self.own_words, &incoming.own_words);
        }
        if lww_wins(
            self.pinned_dock.updated_ms,
            &self.pinned_dock,
            incoming.pinned_dock.updated_ms,
            &incoming.pinned_dock,
        ) {
            self.pinned_dock = incoming.pinned_dock.clone();
            changed = true;
        }
        if lww_wins(
            self.pinned_spells.updated_ms,
            &self.pinned_spells,
            incoming.pinned_spells.updated_ms,
            &incoming.pinned_spells,
        ) {
            self.pinned_spells = incoming.pinned_spells.clone();
            changed = true;
        }
        changed |= self.agents.merge(&incoming.agents);
        changed |= merge_lww_map(&mut self.rex_hosts, &incoming.rex_hosts, |r| r.updated_ms, |_, r| r.updated_ms > 0);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_config_lww_merge_is_commutative_idempotent_and_tolerates_legacy_roles_field() {
        let mut mac = SharedConfig::default();
        mac.instructions.insert(
            "tidying".into(),
            SyncedPiece {
                updated_ms: 2_500,
                yours: Some("Keep branches.".into()),
                from: "orig".into(),
                off: false,
                deleted: false,
            },
        );
        mac.own_words = SyncedText { updated_ms: 1_500, text: "Answer in French.".into() };

        let mut pc = SharedConfig::default();
        pc.instructions.insert(
            "pictures".into(),
            SyncedPiece { updated_ms: 5_000, yours: None, from: String::new(), off: true, deleted: false },
        );
        pc.own_words = SyncedText { updated_ms: 2_000, text: String::new() };

        let mut mac_then_pc = mac.clone();
        assert!(mac_then_pc.merge(&pc));
        assert!(!mac_then_pc.merge(&pc), "merge must be idempotent");

        let mut pc_then_mac = pc.clone();
        assert!(pc_then_mac.merge(&mac));
        assert!(!pc_then_mac.merge(&mac), "merge must be idempotent");

        assert_eq!(mac_then_pc, pc_then_mac, "merge must be commutative");
        assert_eq!(mac_then_pc.instructions["tidying"].yours.as_deref(), Some("Keep branches."));
        assert!(mac_then_pc.instructions["pictures"].off);
        assert_eq!(mac_then_pc.own_words.text, "");
        assert_eq!(mac_then_pc.own_words.updated_ms, 2_000);

        let legacy = r#"{"roles":{"reviewer":{"updated_ms":1000,"spec":{"label":"Reviewer"}}},"own_words":{"updated_ms":3000,"text":"Be concise."}}"#;
        let parsed: SharedConfig = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.own_words.text, "Be concise.");
        assert_eq!(parsed.own_words.updated_ms, 3_000);
        assert!(parsed.forges.is_empty());
        assert!(parsed.oauth_apps.is_empty());
        assert!(parsed.connectors.is_empty());
    }

    #[test]
    fn scoped_words_preserve_the_wire_format_and_isolate_oversized_updates() {
        let mut config = SharedConfig::default();
        let mut incoming = SharedConfig::default();
        let scope = incoming.scoped_words.entry("agent".into()).or_default();
        scope.all_models = SyncedText { updated_ms: 1, text: "文".repeat(MAX_INSTRUCTION_CHARS) };
        scope.models.insert("large".into(), SyncedText { updated_ms: 1, text: "x".repeat(MAX_INSTRUCTION_CHARS + 1) });
        let json = serde_json::to_value(&incoming).unwrap();
        assert_eq!(json["scoped_words"]["agent"][""]["updated_ms"], 1);
        assert_eq!(serde_json::from_value::<SharedConfig>(json).unwrap(), incoming);
        assert!(config.merge(&incoming));
        assert_eq!(config.scoped_words["agent"].all_models.text.chars().count(), MAX_INSTRUCTION_CHARS);
        assert!(config.scoped_words["agent"].models.is_empty());
        assert!(!config.merge(&incoming));
    }

    #[test]
    fn scoped_words_merge_independently_and_clearing_survives_stale_sync() {
        let mut mac = SharedConfig::default();
        let scopes = mac.scoped_words.entry("a".into()).or_default();
        scopes.all_models = SyncedText { updated_ms: 1, text: "all".into() };
        scopes.models.insert("m".into(), SyncedText { updated_ms: 2, text: "old".into() });
        let mut pc = SharedConfig::default();
        pc.scoped_words
            .entry("a".into())
            .or_default()
            .models
            .insert("m".into(), SyncedText { updated_ms: 3, text: String::new() });
        let stale = mac.clone();
        assert!(mac.merge(&pc));
        assert!(!mac.merge(&stale));
        assert_eq!(mac.scoped_words["a"].all_models.text, "all");
        assert!(mac.scoped_words["a"].models["m"].text.is_empty());
    }

    #[test]
    fn shared_config_merges_forges_with_tombstones() {
        let mut mac = SharedConfig::default();
        mac.forges.insert(
            "gitlab.com".into(),
            SyncedForge {
                updated_ms: 1_000,
                kind: ForgeKind::GitLab,
                account: "alice".into(),
                has_secret: true,
                secret_version: 1,
                deleted: false,
            },
        );
        let mut pc = SharedConfig::default();
        pc.forges.insert(
            "gitlab.com".into(),
            SyncedForge { updated_ms: 2_000, kind: ForgeKind::GitLab, deleted: true, ..Default::default() },
        );
        assert!(mac.merge(&pc));
        assert!(mac.forges["gitlab.com"].deleted);
        assert!(!mac.merge(&pc));
    }

    #[test]
    fn shared_config_merges_plugins_and_pinned_dock_associatively_with_purged_tombstones() {
        let mut a = SharedConfig::default();
        let mut a_cfg = BTreeMap::new();
        a_cfg.insert("team_key".into(), SyncedConfigValue { updated_ms: 500, value: serde_json::json!("OLD") });
        a.plugins.insert(
            "linear".into(),
            SyncedPlugin {
                updated_ms: 100,
                source: Some(SyncedPluginSource::BuiltIn),
                name: "Linear".into(),
                icon: Some(PluginIcon::Board),
                description: "Issues".into(),
                installed_hash: "h1".into(),
                platforms: Vec::new(),
                schedule_host: None,
                enabled: true,
                deleted: false,
                purged_ms: 0,
                config: a_cfg,
                tool_auto_allow: BTreeMap::new(),
                secrets: BTreeMap::new(),
                notices: SyncedBool { updated_ms: 500, value: false },
                webhook_inbox: Some(SyncedSecretMeta { updated_ms: 600, configured: true, secret_version: 1 }),
            },
        );
        // Inert untouched seeded entry (`updated_ms == 0`) must be pruned.
        a.plugins.insert(
            "preview-tunnel".into(),
            SyncedPlugin { updated_ms: 0, source: Some(SyncedPluginSource::BuiltIn), ..Default::default() },
        );

        let mut b = SharedConfig::default();
        b.plugins.insert(
            "linear".into(),
            SyncedPlugin { updated_ms: 1_000, deleted: true, purged_ms: 1_000, ..Default::default() },
        );

        let mut c = SharedConfig::default();
        let mut c_cfg = BTreeMap::new();
        c_cfg.insert("team_key".into(), SyncedConfigValue { updated_ms: 2_001, value: serde_json::json!("ENG") });
        let mut c_sec = BTreeMap::new();
        c_sec.insert(
            "LINEAR_API_KEY".into(),
            SyncedSecretMeta { updated_ms: 2_002, configured: true, secret_version: 2 },
        );
        c.plugins.insert(
            "linear".into(),
            SyncedPlugin {
                updated_ms: 2_000,
                source: Some(SyncedPluginSource::BuiltIn),
                name: "Linear".into(),
                icon: Some(PluginIcon::Board),
                description: "Issues".into(),
                installed_hash: "h1".into(),
                platforms: Vec::new(),
                schedule_host: None,
                enabled: true,
                deleted: false,
                purged_ms: 0,
                config: c_cfg,
                tool_auto_allow: BTreeMap::new(),
                secrets: c_sec,
                notices: SyncedBool { updated_ms: 2_003, value: false },
                webhook_inbox: Some(SyncedSecretMeta { updated_ms: 2_003, configured: true, secret_version: 2 }),
            },
        );
        c.pinned_dock = SyncedStringList { updated_ms: 3_000, items: vec!["linear:board".into()] };
        c.pinned_spells = SyncedStringList { updated_ms: 3_500, items: vec!["review".into(), "test".into()] };

        // ((a + b) + c) == (a + (b + c)) == ((c + a) + b)
        let mut ab_c = a.clone();
        ab_c.merge(&b);
        ab_c.merge(&c);

        let mut bc = b.clone();
        bc.merge(&c);
        let mut a_bc = a.clone();
        a_bc.merge(&bc);

        let mut ca_b = c.clone();
        ca_b.merge(&a);
        ca_b.merge(&b);

        assert_eq!(ab_c, a_bc, "merge must be associative");
        assert_eq!(ab_c, ca_b, "merge must be commutative");
        assert!(!ab_c.merge(&b), "merge must be idempotent");
        assert!(!ab_c.plugins.contains_key("preview-tunnel"), "updated_ms == 0 must be pruned");
        assert!(!ab_c.plugins["linear"].deleted);
        assert_eq!(ab_c.plugins["linear"].purged_ms, 1_000);
        assert_eq!(ab_c.plugins["linear"].icon, Some(PluginIcon::Board));
        assert_eq!(ab_c.plugins["linear"].description, "Issues");
        assert_eq!(ab_c.plugins["linear"].config["team_key"].value, serde_json::json!("ENG"));
        assert_eq!(ab_c.plugins["linear"].secrets["LINEAR_API_KEY"].secret_version, 2);
        assert!(!ab_c.plugins["linear"].notices_enabled());
        assert_eq!(ab_c.plugins["linear"].notices, SyncedBool { updated_ms: 2_003, value: false });
        assert!(SyncedPlugin::default().notices_enabled());
        assert_eq!(ab_c.pinned_dock.items, vec!["linear:board"]);
        assert_eq!(ab_c.pinned_spells.items, vec!["review", "test"]);
        assert!(valid_pinned_spell("review"));
        assert!(valid_pinned_spell("linear-triage"));
        assert!(valid_pinned_spell("superpowers:brainstorm"));
        assert!(!valid_pinned_spell("artifact"));
        assert!(!valid_pinned_spell("/review"));
        assert!(!valid_pinned_spell("two words"));
        assert!(!valid_pinned_spell("a,b"));
        assert_eq!(
            normalize_pinned_spells(["/review", "REVIEW", "artifact", "test", "linear-triage", "fourth"]),
            vec!["review", "test", "linear-triage"]
        );
    }

    #[test]
    fn shared_config_agent_prefs_merge_is_commutative_and_lww() {
        let mut a = SharedConfig::default();
        a.agents.default_agent = SyncedText { updated_ms: 100, text: "codex-acp".into() };
        a.agents.auto_failover = SyncedBool { updated_ms: 200, value: true };
        a.agents.compact_at = SyncedU64 { updated_ms: 150, value: 300_000 };
        a.agents.guardian = SyncedBool { updated_ms: 100, value: false };
        a.agents.failover_order = SyncedStringList { updated_ms: 100, items: vec!["codex-acp".into()] };
        a.agents.options.insert("Claude Code:model".into(), SyncedText { updated_ms: 100, text: "sonnet".into() });
        a.agents.options.insert("inert:model".into(), SyncedText { updated_ms: 0, text: "x".into() });
        a.agents.team_access.insert("codex-acp".into(), SyncedText { updated_ms: 100, text: "ask".into() });
        a.agents.team_access.insert("grok".into(), SyncedText { updated_ms: 250, text: "manual_only".into() });

        let mut b = SharedConfig::default();
        b.agents.default_agent = SyncedText { updated_ms: 250, text: "claude-agent-acp".into() };
        b.agents.auto_failover = SyncedBool { updated_ms: 150, value: false };
        b.agents.guardian = SyncedBool { updated_ms: 300, value: true };
        b.agents.failover_order =
            SyncedStringList { updated_ms: 200, items: vec!["claude-agent-acp".into(), "codex-acp".into()] };
        b.agents.options.insert("Claude Code:model".into(), SyncedText { updated_ms: 400, text: "opus".into() });
        b.agents.team_access.insert("codex-acp".into(), SyncedText { updated_ms: 300, text: "manual_only".into() });

        let mut ab = a.clone();
        ab.merge(&b);
        let mut ba = b.clone();
        ba.merge(&a);
        assert_eq!(ab, ba);
        assert!(!ab.merge(&a));
        assert_eq!(ab.agents.default_agent.text, "claude-agent-acp");
        assert!(ab.agents.auto_failover.value);
        assert_eq!(ab.agents.compact_at.value, 300_000);
        assert!(ab.agents.guardian.value);
        assert_eq!(ab.agents.failover_order.items, vec!["claude-agent-acp", "codex-acp"]);
        assert_eq!(ab.agents.options["Claude Code:model"].text, "opus");
        assert!(!ab.agents.options.contains_key("inert:model"));
        assert_eq!(ab.agents.team_access["codex-acp"].text, "manual_only");
        assert_eq!(ab.agents.team_access["grok"].text, "manual_only");

        let roundtrip: SharedConfig = serde_json::from_str(&serde_json::to_string(&ab).unwrap()).unwrap();
        assert_eq!(roundtrip, ab);
    }

    #[test]
    fn options_an_older_computer_keeps_for_antigravity_are_agys() {
        let text = |updated_ms, text: &str| SyncedText { updated_ms, text: text.into() };
        let mut older = SharedConfig::default();
        older.agents.options.insert("Antigravity:model".into(), text(300, "gemini-pro"));
        older.agents.options.insert("Antigravity:mode".into(), text(100, "auto"));
        let mut newer = SharedConfig::default();
        newer.agents.options.insert("agy:model".into(), text(200, "gemini-flash"));
        newer.agents.options.insert("agy:mode".into(), text(200, "plan"));

        let mut merged = newer.clone();
        assert!(merged.merge(&older));
        let options = BTreeMap::from([
            ("agy:mode".to_owned(), text(200, "plan")),
            ("agy:model".to_owned(), text(300, "gemini-pro")),
        ]);
        assert_eq!(merged.agents.options, options, "the later choice stands, whichever name it came under");
        assert!(!merged.merge(&older), "an older computer sending its own again changes nothing");

        older.merge(&newer);
        assert_eq!(older, merged);
    }

    #[test]
    fn plugin_secret_entry_debug_redacts_value() {
        let entry = crate::PluginSecretEntry {
            plugin: "linear".into(),
            key: "LINEAR_API_KEY".into(),
            secret_version: 1,
            value: "lin_api_super_secret".into(),
        };
        let dbg = format!("{entry:?}");
        assert!(!dbg.contains("lin_api_super_secret"));
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn shared_config_rex_hosts_merge_and_canonical_keys_converge() {
        assert_eq!(
            crate::canonical_rex_sync_key("rockymac-rex.taild4099.ts.net", 443, None).as_deref(),
            Some("rockymac-rex.taild4099.ts.net:443")
        );
        assert_eq!(
            crate::canonical_rex_sync_key("rockymac-rex", 443, Some("taild4099.ts.net")).as_deref(),
            Some("rockymac-rex.taild4099.ts.net:443")
        );
        assert_eq!(
            crate::canonical_rex_sync_key("SSH://Shibang@66.112.219.194/", 443, None).as_deref(),
            Some("ssh://shibang@66.112.219.194")
        );
        assert_eq!(crate::canonical_rex_sync_key("unix:///tmp/rex.sock", 443, None), None);
        assert_eq!(crate::canonical_rex_sync_key("http://127.0.0.1:7297", 443, None), None);
        assert_eq!(crate::canonical_rex_sync_key("localhost:7297", 443, None), None);

        let key = "rockymac-rex.taild4099.ts.net:443".to_owned();
        let mut mac = SharedConfig::default();
        mac.rex_hosts.insert(key.clone(), SyncedRexHost { updated_ms: 200, deleted: true, ..Default::default() });
        mac.rex_hosts.insert("inert".into(), SyncedRexHost::default());

        let mut pc = SharedConfig::default();
        pc.rex_hosts.insert(
            key.clone(),
            SyncedRexHost {
                updated_ms: 100,
                label: "rockymac-rex".into(),
                host: "rockymac-rex.taild4099.ts.net".into(),
                ..Default::default()
            },
        );

        let mut ab = mac.clone();
        ab.merge(&pc);
        let mut ba = pc.clone();
        ba.merge(&mac);
        assert_eq!(ab, ba);
        assert!(!ab.merge(&pc));
        assert!(ab.rex_hosts[&key].deleted);
        assert!(!ab.rex_hosts.contains_key("inert"));

        let roundtrip: SharedConfig = serde_json::from_str(&serde_json::to_string(&ab).unwrap()).unwrap();
        assert_eq!(roundtrip, ab);
    }
}
