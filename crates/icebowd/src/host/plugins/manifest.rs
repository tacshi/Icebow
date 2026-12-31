use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    CanvasFocus, ForgeCapabilities, MAX_CANVAS_HTML, MAX_PLUGIN_ACTIONS, MAX_PLUGIN_DOCK_ITEMS, MAX_PLUGIN_WEBHOOKS,
    PluginActionSpec, PluginActionTarget, PluginAuthSpec, PluginCommandGives, PluginCommandSpec, PluginConfigField,
    PluginConfigKind, PluginDockBadge, PluginDockItem, PluginForgeSummary, PluginIcon, PluginOpenerSpec,
    PluginSourceInfo, PluginSourceKind, PluginSourceSpec, PluginTier, PluginToolApproval, PluginToolSpec,
    PluginUpdateStatus, PluginWebhookVerifyKind, Schedule, encode_plugin_tool_name, valid_canvas_slug, valid_plugin_id,
    valid_plugin_tool_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(super) use super::assets::{hash_files, is_safe_relative, read_plugin_asset, sha256_bytes};
pub(super) use super::sandbox::network::NetworkPermission;
use super::{
    connectors::{describe_scope_warnings, is_builtin_provider},
    intercept::is_valid_manifest_env_key,
    skills::{ResolvedSkill, load_plugin_skills},
    sources::{valid_plugin_command_name, valid_source_prefix},
    triggers::{ScheduleSpec, min_interval_secs},
};
use crate::{
    files::forge::{
        PluginForgeDecl,
        auth::normalize_host,
        pattern::{ItemUrlPattern, RemotePattern},
    },
    host::shared::schedule_book::{ScheduledSession, shipped},
    machine::vault::{SecretVault, valid_secret_key},
};

/// The `inject` capability to keep schedules among the person's own.
pub(super) const SCHEDULES: &str = "schedules";
/// The `inject` capability to post and clear notices on open apps and phones.
pub(super) const NOTICES: &str = "notices";
/// The `inject` capability to turn what the person dictates into text.
pub(super) const SPEECH: &str = "speech";
const REMOVED_MESH: &str = "mesh";
pub(super) const MANIFEST_FILE: &str = "icebow-plugin.json";
const STATE_FILE: &str = "state.json";

const KNOWN_INTERCEPTORS: &[&str] = &[
    "worktree.setup",
    "worktree.teardown",
    "agent.spawn.before",
    "session.turn.before",
    "session.compact.before",
    "permission.classify",
];

const MAX_RECOGNIZERS: usize = 8;
const KNOWN_FS_MODES: &[&str] = &["none", "worktree_read", "worktree_write", "host"];
const KNOWN_CAPABILITIES: &[&str] = &[
    "canvas",
    "dock",
    "forge",
    "haptics",
    "audio",
    "auth",
    "approvals",
    "tools",
    "sources",
    "sessions.read",
    "sessions.wake",
    "jobs",
    "triggers",
    NOTICES,
    "providers",
    "storage",
    "secrets",
    SCHEDULES,
    SPEECH,
];

const BUILTIN_FORGE_HOSTS: &[&str] = &["github.com", "gitlab.com", "codeberg.org", "bitbucket.org"];
const ALLOWED_BUILTIN_FORGE_AUTH_PAIRS: &[(&str, &str)] = &[("microsoft", "dev.azure.com")];

/// Install provenance for an installed plugin, stored in `<ICEBOW_HOME>/plugins/state.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum PluginSource {
    BuiltIn,
    LocalDir {
        path: PathBuf,
    },
    GitHub {
        repo: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subdir: Option<String>,
    },
    RemoteUrl {
        url: String,
    },
    #[default]
    Custom,
    Mcp,
}

impl PluginSource {
    /// Whether this install provenance is portable across paired computers.
    /// Only `LocalDir` stays host-local unless explicitly shared via `plugins.share`.
    pub(super) fn is_portable(&self) -> bool {
        matches!(self, Self::BuiltIn | Self::GitHub { .. } | Self::RemoteUrl { .. } | Self::Mcp | Self::Custom)
    }

    pub(super) fn to_info(&self) -> PluginSourceInfo {
        match self {
            Self::BuiltIn => PluginSourceInfo { kind: PluginSourceKind::BuiltIn, location: String::new() },
            Self::LocalDir { path } => {
                PluginSourceInfo { kind: PluginSourceKind::LocalDir, location: path.to_string_lossy().into_owned() }
            }
            Self::GitHub { repo, subdir } => {
                let location = match subdir {
                    Some(sub) if !sub.is_empty() => format!("{repo}:{sub}"),
                    _ => repo.clone(),
                };
                PluginSourceInfo { kind: PluginSourceKind::GitHub, location }
            }
            Self::RemoteUrl { url } => PluginSourceInfo { kind: PluginSourceKind::RemoteUrl, location: url.clone() },
            Self::Custom => PluginSourceInfo { kind: PluginSourceKind::Custom, location: String::new() },
            Self::Mcp => PluginSourceInfo { kind: PluginSourceKind::Mcp, location: String::new() },
        }
    }
}

/// Persisted result of the latest update check when a newer version or bundled reset is available.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct CachedUpdateCheck {
    pub(super) available_version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) available_hash: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) modified_locally: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) notes: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) archive_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) archive_sha256: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) can_apply: bool,
    #[serde(default)]
    pub(super) checked_at_ms: u64,
}

impl CachedUpdateCheck {
    pub(super) fn to_status(&self) -> PluginUpdateStatus {
        PluginUpdateStatus {
            available_version: self.available_version.clone(),
            modified_locally: self.modified_locally,
            notes: self.notes.clone(),
            url: self.url.clone(),
            can_apply: self.can_apply,
            checked_at_ms: self.checked_at_ms,
        }
    }
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// Per-secret sync version tracking stored in `<ICEBOW_HOME>/plugins/state.json` (never values).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredSecretSync {
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) updated_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) configured: bool,
    /// Desired secret version from `SharedConfig` or local writes (`0` when unset).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) secret_version: u64,
    /// Highest secret version currently written into this host's `SecretVault` (`0` when absent).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) local_secret_version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct PluginRecord {
    #[serde(default = "default_true")]
    pub(super) enabled: bool,
    #[serde(default)]
    pub(super) source: PluginSource,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) installed_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) update: Option<CachedUpdateCheck>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) last_etag: String,
    #[serde(default)]
    pub(super) last_checked_ms: u64,
    /// LWW timestamp for local install/enable edits (`0` for untouched auto-seeded built-ins).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) updated_ms: u64,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) config_updated_ms: BTreeMap<String, u64>,
    /// User-granted per-tool `auto_allow` overrides (keyed by plugin-local tool name).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) tool_auto_allow: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) tool_auto_allow_updated_ms: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) secrets: BTreeMap<String, StoredSecretSync>,
    /// Whether this plugin may send notices (`"inject": ["notices"]`). Defaults to `true`.
    #[serde(default = "default_true")]
    pub(super) notices_enabled: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(super) notices_updated_ms: u64,
    /// Sync version tracking for the plugin's webhook inbox keys/tokens (never values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) webhook_inbox: Option<StoredSecretSync>,
    /// Host-local enable/disable override (never synced into `SharedConfig`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) local_enabled_override: Option<bool>,
    /// Whether this host's copy was published or accepted via cross-computer sync (prevents
    /// overwriting or deleting an unrelated pre-existing `Custom` plugin sharing the same ID).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) synced_origin: bool,
}

fn default_true() -> bool {
    true
}

impl Default for PluginRecord {
    fn default() -> Self {
        Self {
            enabled: true,
            source: PluginSource::Custom,
            installed_hash: String::new(),
            update: None,
            last_etag: String::new(),
            last_checked_ms: 0,
            updated_ms: 0,
            config_updated_ms: BTreeMap::new(),
            tool_auto_allow: BTreeMap::new(),
            tool_auto_allow_updated_ms: BTreeMap::new(),
            secrets: BTreeMap::new(),
            notices_enabled: true,
            notices_updated_ms: 0,
            webhook_inbox: None,
            local_enabled_override: None,
            synced_origin: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct PluginsState {
    #[serde(default)]
    plugins: BTreeMap<String, PluginRecord>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    dismissed_builtins: BTreeSet<String>,
    /// Latest accepted cross-computer LWW desired state and deletion tombstones for portable plugins.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    synced_desired: BTreeMap<String, icebow_proto::SyncedPlugin>,
}

impl PluginsState {
    pub(super) fn load(plugins_root: &Path) -> Self {
        let path = plugins_root.join(STATE_FILE);
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str::<Self>(&s).ok()).unwrap_or_default()
    }

    pub(super) fn save(&self, plugins_root: &Path) -> Result<()> {
        std::fs::create_dir_all(plugins_root).with_context(|| format!("could not make {}", plugins_root.display()))?;
        let dst = plugins_root.join(STATE_FILE);
        let tmp = plugins_root.join(format!("state.json.tmp.{}", std::process::id()));
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, format!("{text}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }

    pub(super) fn record(&self, id: &str) -> Option<&PluginRecord> {
        self.plugins.get(id)
    }

    pub(super) fn record_mut(&mut self, id: &str) -> &mut PluginRecord {
        self.plugins.entry(id.to_owned()).or_default()
    }

    pub(super) fn built_in_record_ids(&self) -> Vec<String> {
        self.plugins.iter().filter(|(_, rec)| rec.source == PluginSource::BuiltIn).map(|(id, _)| id.clone()).collect()
    }

    pub(super) fn prune_dismissed_builtins(&mut self, is_builtin: impl Fn(&str) -> bool) -> bool {
        let before = self.dismissed_builtins.len();
        self.dismissed_builtins.retain(|id| is_builtin(id));
        self.dismissed_builtins.len() != before
    }

    pub(super) fn is_enabled(&self, id: &str) -> bool {
        self.plugins.get(id).is_none_or(|r| r.enabled)
    }

    pub(super) fn notices_enabled(&self, id: &str) -> bool {
        self.plugins.get(id).is_none_or(|r| r.notices_enabled)
    }

    pub(super) fn set_enabled(&mut self, id: &str, enabled: bool) {
        self.record_mut(id).enabled = enabled;
    }

    pub(super) fn is_builtin_dismissed(&self, id: &str) -> bool {
        self.dismissed_builtins.contains(id)
    }

    pub(super) fn undismiss_builtin(&mut self, id: &str) {
        self.dismissed_builtins.remove(id);
    }

    pub(super) fn upsert_install(&mut self, id: &str, enabled: bool, source: PluginSource, installed_hash: String) {
        let rec = self.record_mut(id);
        rec.enabled = enabled;
        rec.source = source;
        rec.installed_hash = installed_hash;
        rec.update = None;
        rec.last_etag.clear();
    }

    pub(super) fn forget(&mut self, id: &str, remember_dismissed_builtin: bool) {
        self.plugins.remove(id);
        if remember_dismissed_builtin {
            self.dismissed_builtins.insert(id.to_owned());
        }
    }

    pub(super) fn desired(&self, id: &str) -> Option<&icebow_proto::SyncedPlugin> {
        self.synced_desired.get(id)
    }

    pub(super) fn desired_mut(&mut self, id: &str) -> Option<&mut icebow_proto::SyncedPlugin> {
        self.synced_desired.get_mut(id)
    }

    pub(super) fn desired_or_default(&mut self, id: &str) -> &mut icebow_proto::SyncedPlugin {
        self.synced_desired.entry(id.to_owned()).or_default()
    }

    pub(super) fn desired_iter(&self) -> impl Iterator<Item = (&String, &icebow_proto::SyncedPlugin)> {
        self.synced_desired.iter()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum McpTransport {
    #[default]
    Stdio,
    StreamableHttp,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct RuntimeSpec {
    #[serde(default)]
    pub(super) transport: McpTransport,
    #[serde(default)]
    pub(super) url: Option<String>,
    #[serde(default)]
    pub(super) auth: Option<String>,
    #[serde(default)]
    pub(super) command: Vec<String>,
    #[serde(default)]
    pub(super) persistent: bool,
    /// When `true`, only one paired computer (elected via `schedule_host`) runs this plugin's
    /// persistent background listener at a time.
    #[serde(default)]
    pub(super) single_host: bool,
    #[serde(default)]
    pub(super) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) secret_env: BTreeMap<String, String>,
}

impl RuntimeSpec {
    pub(super) fn resolve_child_env(&self, plugin_id: &str, secrets: &SecretVault) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (k, v) in &self.env {
            if is_valid_manifest_env_key(k) {
                out.insert(k.clone(), v.clone());
            }
        }
        for (env_var, secret_key) in &self.secret_env {
            if is_valid_manifest_env_key(env_var)
                && let Ok(Some(val)) = secrets.get(plugin_id, secret_key)
                && !val.is_empty()
            {
                out.insert(env_var.clone(), val);
            }
        }
        out
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct PermissionsSpec {
    #[serde(default)]
    pub(super) network: NetworkPermission,
    #[serde(default = "default_fs_permission")]
    pub(super) filesystem: String,
    #[serde(default)]
    pub(super) secrets: Vec<String>,
    #[serde(default)]
    pub(super) auth: Vec<String>,
}

impl PermissionsSpec {
    pub(in crate::host::plugins) fn sandbox_policy(&self) -> super::sandbox::SandboxPolicy<'_> {
        super::sandbox::SandboxPolicy { network: &self.network, filesystem: &self.filesystem }
    }
}

impl Default for PermissionsSpec {
    fn default() -> Self {
        Self {
            network: NetworkPermission::Blocked,
            filesystem: default_fs_permission(),
            secrets: Vec::new(),
            auth: Vec::new(),
        }
    }
}

fn default_fs_permission() -> String {
    "none".to_owned()
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredCanvas {
    pub(super) id: String,
    #[serde(default)]
    pub(super) title: String,
    #[serde(default)]
    pub(super) file: Option<String>,
    #[serde(default)]
    pub(super) html: Option<String>,
    #[serde(default)]
    pub(super) focus: CanvasFocus,
    #[serde(default = "empty_object")]
    pub(super) state: Value,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredTool {
    pub(super) name: String,
    pub(super) description: String,
    #[serde(default = "default_tool_schema")]
    pub(super) input_schema: Value,
    #[serde(default)]
    pub(super) read_only: bool,
    #[serde(default)]
    pub(super) auto_allow: bool,
    #[serde(default)]
    pub(super) approval: PluginToolApproval,
    #[serde(default)]
    pub(super) untrusted_output: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredAuth {
    pub(super) id: String,
    pub(super) provider: String,
    #[serde(default)]
    pub(super) label: String,
    #[serde(default)]
    pub(super) scopes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredCommand {
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) hint: String,
    #[serde(default)]
    pub(super) gives: PluginCommandGives,
    #[serde(default)]
    pub(super) prompt: Option<String>,
    #[serde(default)]
    pub(super) template: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredAction {
    pub(super) id: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) icon: Option<PluginIcon>,
    #[serde(default)]
    pub(super) on: Vec<PluginActionTarget>,
    #[serde(default)]
    pub(super) prompt: Option<String>,
    #[serde(default)]
    pub(super) template: Option<String>,
}

impl DeclaredAction {
    pub(super) fn is_declarative(&self) -> bool {
        self.prompt.is_some() || self.template.is_some()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredSource {
    pub(super) prefix: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) placeholder: String,
}

/// Prefix reserved for Icebow's own per-plugin secrets (such as webhook inbox keys).
pub(super) const INTERNAL_SECRET_PREFIX: &str = "__icebow_";

/// Encoding of the HMAC-SHA256 digest sent in a webhook signature header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WebhookEncoding {
    #[default]
    Hex,
    Base64,
}

/// How `icebowd` verifies incoming webhook requests before starting the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WebhookVerify {
    HmacSha256 {
        header: String,
        secret: String,
        encoding: WebhookEncoding,
        prefix: String,
    },
    /// The plugin verifies signatures itself (for custom or timestamped schemes).
    Plugin,
}

impl WebhookVerify {
    pub(super) fn kind(&self) -> PluginWebhookVerifyKind {
        match self {
            Self::HmacSha256 { .. } => PluginWebhookVerifyKind::HmacSha256,
            Self::Plugin => PluginWebhookVerifyKind::Plugin,
        }
    }
}

impl<'de> Deserialize<'de> for WebhookVerify {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct HmacSpec {
            kind: String,
            header: String,
            secret: String,
            #[serde(default)]
            encoding: WebhookEncoding,
            #[serde(default)]
            prefix: String,
        }

        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(s) if s == "plugin" => Ok(Self::Plugin),
            Value::String(other) => {
                Err(serde::de::Error::custom(format!("unknown webhook verify mode `{other}` (expected \"plugin\")")))
            }
            Value::Object(_) => {
                let spec: HmacSpec = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                if spec.kind != "hmac-sha256" {
                    return Err(serde::de::Error::custom(format!(
                        "unsupported webhook verify kind `{}` (expected \"hmac-sha256\")",
                        spec.kind
                    )));
                }
                Ok(Self::HmacSha256 {
                    header: spec.header,
                    secret: spec.secret,
                    encoding: spec.encoding,
                    prefix: spec.prefix,
                })
            }
            _ => Err(serde::de::Error::custom("webhook `verify` must be \"plugin\" or an hmac-sha256 object")),
        }
    }
}

/// One incoming webhook endpoint declared in `icebow-plugin.json` (`"webhooks"`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(super) struct DeclaredWebhook {
    pub(super) id: String,
    #[serde(default)]
    pub(super) label: String,
    pub(super) verify: WebhookVerify,
}

impl DeclaredWebhook {
    pub(super) fn display_label(&self) -> &str {
        let trimmed = self.label.trim();
        if trimmed.is_empty() { &self.id } else { trimmed }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredSecret {
    pub(super) key: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) description: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredOpener {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) canvas: Option<String>,
    #[serde(default)]
    pub(super) command: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredDockItem {
    pub(super) id: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) icon: PluginIcon,
    pub(super) canvas: String,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredProvider {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: String,
    pub(super) command: Vec<String>,
    #[serde(default)]
    pub(super) env: BTreeMap<String, String>,
    #[serde(default)]
    pub(super) secret_env: BTreeMap<String, String>,
}

/// Something in the plugin that turns speech into text, for the person to choose in Settings.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredRecognizer {
    pub(super) id: String,
    pub(super) name: String,
    /// The languages it knows, for the person to read. Empty when it takes any.
    #[serde(default)]
    pub(super) languages: Vec<String>,
}

fn default_forge_pr_term() -> String {
    "PR".to_owned()
}

fn default_forge_git_username() -> String {
    "icebow".to_owned()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(super) struct DeclaredForgeUrls {
    #[serde(default)]
    pub(super) pull: String,
    #[serde(default)]
    pub(super) issue: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredForge {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default = "default_forge_pr_term")]
    pub(super) pr_term: String,
    pub(super) host: String,
    pub(super) auth: String,
    #[serde(default = "default_forge_git_username")]
    pub(super) git_username: String,
    #[serde(default)]
    pub(super) remotes: Vec<String>,
    #[serde(default)]
    pub(super) urls: DeclaredForgeUrls,
    #[serde(default)]
    pub(super) capabilities: ForgeCapabilities,
}

fn empty_object() -> Value {
    json!({})
}

fn default_tool_schema() -> Value {
    json!({ "type": "object", "properties": {} })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(super) struct UpdateSpec {
    #[serde(default)]
    pub(super) github: Option<String>,
    #[serde(default)]
    pub(super) subdir: Option<String>,
    #[serde(default)]
    pub(super) url: Option<String>,
}

impl UpdateSpec {
    pub(super) fn to_source(&self) -> Option<PluginSource> {
        if let Some(repo) = self.github.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let subdir =
                self.subdir.as_deref().map(|s| s.trim().trim_matches('/')).filter(|s| !s.is_empty()).map(str::to_owned);
            return Some(PluginSource::GitHub { repo: repo.to_owned(), subdir });
        }
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return Some(PluginSource::RemoteUrl { url: url.to_owned() });
        }
        None
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct PluginManifest {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(default = "default_version")]
    pub(super) version: String,
    #[serde(default)]
    pub(super) description: String,
    #[serde(default)]
    pub(super) icon: Option<PluginIcon>,
    #[serde(default)]
    #[allow(dead_code)]
    pub(super) icebow: String,
    #[serde(default)]
    pub(super) update: Option<UpdateSpec>,
    #[serde(default)]
    pub(super) tier: PluginTier,
    /// Optional OS family allowlist (`"macos"`, `"windows"`, `"linux"`). Empty means all platforms.
    #[serde(default)]
    pub(super) platforms: Vec<String>,
    #[serde(default)]
    pub(super) runtime: RuntimeSpec,
    #[serde(default)]
    pub(super) inject: Vec<String>,
    #[serde(default)]
    pub(super) permissions: PermissionsSpec,
    #[serde(default)]
    pub(super) strict: bool,
    /// When `true`, post-hooks (`session.turn.after`, `session.state.changed`, `session.asked`,
    /// etc.) are still delivered to this plugin for turns it originated via `sessions.wake`, so
    /// real-time chat bridges can relay finished replies back to their channel/thread.
    #[serde(default)]
    pub(super) observe_own_turns: bool,
    #[serde(default)]
    pub(super) hooks: Vec<String>,
    #[serde(default)]
    pub(super) interceptors: Vec<String>,
    #[serde(default)]
    pub(super) canvases: Vec<DeclaredCanvas>,
    #[serde(default)]
    pub(super) tools: Vec<DeclaredTool>,
    #[serde(default)]
    pub(super) commands: Vec<DeclaredCommand>,
    #[serde(default)]
    pub(super) actions: Vec<DeclaredAction>,
    #[serde(default)]
    pub(super) sources: Vec<DeclaredSource>,
    #[serde(default)]
    pub(super) config: Vec<PluginConfigField>,
    #[serde(default)]
    pub(super) secrets: Vec<DeclaredSecret>,
    #[serde(default)]
    pub(super) schedules: Vec<ScheduleSpec>,
    /// Incoming webhooks forwarded from `hooks.icebow.dev` (subprocess tier only, at most 8).
    #[serde(default)]
    pub(super) webhooks: Vec<DeclaredWebhook>,
    /// Sessions it starts on a schedule, listed in Settings with the person's own.
    #[serde(default)]
    pub(super) scheduled_sessions: Vec<ScheduledSession>,
    #[serde(default)]
    pub(super) openers: Vec<DeclaredOpener>,
    #[serde(default)]
    pub(super) dock: Vec<DeclaredDockItem>,
    #[serde(default)]
    pub(super) auth: Vec<DeclaredAuth>,
    #[serde(default)]
    pub(super) forges: Vec<DeclaredForge>,
    #[serde(default)]
    pub(super) providers: Vec<DeclaredProvider>,
    #[serde(default)]
    pub(super) recognizers: Vec<DeclaredRecognizer>,
    #[serde(default)]
    pub(super) skills: Option<String>,
    #[serde(skip)]
    pub(super) resolved_skills: Vec<ResolvedSkill>,
    /// `scheduled_sessions` as they are kept.
    #[serde(skip)]
    pub(super) shipped_schedules: Vec<Schedule>,
}

fn default_version() -> String {
    "0.1.0".to_owned()
}

/// Resolved host canvas seeded from `icebow-plugin.json`.
#[derive(Debug, Clone)]
pub(super) struct ResolvedSeedCanvas {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) html: String,
    pub(super) state: Value,
    pub(super) focus: CanvasFocus,
}

impl PluginManifest {
    /// Loads and strictly validates a manifest for a new install, update, or synced bundle.
    /// Refuses removed capabilities such as `mesh`.
    pub(super) fn load(plugin_dir: &Path) -> Result<Self> {
        Self::load_with(plugin_dir, false)
    }

    /// Loads an already-installed plugin from disk, still tolerating the removed `mesh` capability
    /// so existing installs keep working with a warning in [`Self::deprecated_trouble`].
    pub(super) fn load_installed(plugin_dir: &Path) -> Result<Self> {
        Self::load_with(plugin_dir, true)
    }

    fn load_with(plugin_dir: &Path, allow_removed_mesh: bool) -> Result<Self> {
        let path = plugin_dir.join(MANIFEST_FILE);
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("could not read plugin manifest {}", path.display()))?;
        let mut manifest: Self = serde_json::from_str(&raw)
            .with_context(|| format!("could not parse plugin manifest {}", path.display()))?;
        manifest.validate_with(plugin_dir, allow_removed_mesh)?;
        manifest.shipped_schedules = shipped(&manifest.id, &manifest.name, &manifest.scheduled_sessions, |file| {
            read_plugin_asset(plugin_dir, file)
        })?;
        if let Some(skills_rel) = manifest.skills.as_deref() {
            manifest.resolved_skills = load_plugin_skills(&manifest.id, plugin_dir, skills_rel)?;
        }
        Ok(manifest)
    }

    /// Deprecation line surfaced in `PluginSummary.trouble` when an already-installed plugin lists
    /// a removed capability.
    pub(super) fn deprecated_trouble(&self) -> Option<&'static str> {
        self.can(REMOVED_MESH).then_some(
            "Requests removed capability `mesh`, which has no effect and is refused on new installs and updates.",
        )
    }

    /// Whether the setting `key` is each computer's own, and so never synced.
    pub(super) fn keeps_config_here(&self, key: &str) -> bool {
        self.config.iter().any(|field| field.key == key && field.per_computer)
    }

    /// Whether it asks for `capability` in `inject`.
    pub(super) fn can(&self, capability: &str) -> bool {
        self.inject.iter().any(|it| it == capability)
    }

    /// Whether it has work that is to run on one of the paired computers alone.
    pub(super) fn runs_on_one_host(&self) -> bool {
        self.has_schedules() || self.runtime.single_host || !self.webhooks.is_empty()
    }

    /// Whether it declares incoming webhooks.
    pub(super) fn has_webhooks(&self) -> bool {
        !self.webhooks.is_empty()
    }

    /// Whether it does anything on a schedule, or can add schedules as it runs.
    pub(super) fn has_schedules(&self) -> bool {
        !self.schedules.is_empty() || self.can(SCHEDULES)
    }

    fn validate_with(&self, plugin_dir: &Path, allow_removed_mesh: bool) -> Result<()> {
        if !valid_plugin_id(&self.id) {
            bail!(
                "Plugin id `{}` is invalid (use 1..=40 lowercase letters, digits, `-`, or `_`, starting with a letter).",
                self.id
            );
        }
        if self.name.trim().is_empty() {
            bail!("Plugin `{}` must have a non-empty `name`.", self.id);
        }
        for cap in &self.inject {
            if cap == REMOVED_MESH {
                if !allow_removed_mesh {
                    bail!("Plugin `{}` requests removed capability `mesh`, which is no longer supported.", self.id);
                }
                continue;
            }
            if !KNOWN_CAPABILITIES.contains(&cap.as_str()) {
                bail!("Plugin `{}` requests unknown `inject` capability `{cap}`.", self.id);
            }
        }
        if !self.permissions.filesystem.is_empty() && !KNOWN_FS_MODES.contains(&self.permissions.filesystem.as_str()) {
            bail!(
                "Plugin `{}` specifies unknown `permissions.filesystem` `{}` (expected none, worktree_read, worktree_write, or host).",
                self.id,
                self.permissions.filesystem
            );
        }
        for ic in &self.interceptors {
            if !KNOWN_INTERCEPTORS.contains(&ic.as_str()) {
                bail!("Plugin `{}` declares unknown interceptor `{ic}`.", self.id);
            }
        }
        match self.tier {
            PluginTier::Declarative => {
                if !self.runtime.command.is_empty() || self.runtime.url.is_some() {
                    bail!("Declarative plugin `{}` cannot specify `runtime.command` or `runtime.url`.", self.id);
                }
            }
            PluginTier::Subprocess => {
                if self.runtime.transport != McpTransport::Stdio {
                    bail!("Subprocess plugin `{}` only supports stdio transport.", self.id);
                }
                if self.runtime.command.is_empty() || self.runtime.command[0].trim().is_empty() {
                    bail!("Plugin `{}` (`{:?}`) must specify a non-empty `runtime.command`.", self.id, self.tier);
                }
            }
            PluginTier::Mcp => match self.runtime.transport {
                McpTransport::Stdio => {
                    if self.runtime.command.is_empty() || self.runtime.command[0].trim().is_empty() {
                        bail!("Stdio MCP plugin `{}` must specify a non-empty `runtime.command`.", self.id);
                    }
                }
                McpTransport::StreamableHttp => {
                    let url =
                        self.runtime.url.as_deref().map(str::trim).filter(|s| !s.is_empty()).with_context(|| {
                            format!("Streamable HTTP MCP plugin `{}` requires `runtime.url`.", self.id)
                        })?;
                    let authority_has_userinfo = url
                        .split_once("://")
                        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
                        .is_some_and(|auth| auth.contains('@'));
                    let valid = !authority_has_userinfo
                        && reqwest::Url::parse(url).ok().is_some_and(|parsed| {
                            parsed.username().is_empty()
                                && parsed.password().is_none()
                                && match parsed.scheme() {
                                    "https" => parsed.host_str().is_some(),
                                    "http" => matches!(parsed.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
                                    _ => false,
                                }
                        });
                    if !valid {
                        bail!(
                            "Streamable HTTP MCP plugin `{}` `runtime.url` must use `https://` (or loopback `http://127.0.0.1`) without embedded credentials.",
                            self.id
                        );
                    }
                }
                McpTransport::Unknown => {
                    bail!("MCP plugin `{}` specifies an unsupported `runtime.transport`.", self.id);
                }
            },
            PluginTier::Unknown => {
                bail!("Plugin `{}` specifies an unsupported `tier` for this host version.", self.id);
            }
        }
        if self.tier == PluginTier::Mcp
            && (!self.hooks.is_empty()
                || !self.interceptors.is_empty()
                || !self.sources.is_empty()
                || !self.schedules.is_empty())
        {
            bail!(
                "MCP-tier plugin `{}` speaks standard MCP only and cannot declare `hooks`, `interceptors`, `sources`, or `schedules`.",
                self.id
            );
        }
        for key in self.runtime.env.keys().chain(self.runtime.secret_env.keys()) {
            if !is_valid_manifest_env_key(key) {
                bail!("Plugin `{}` specifies protected or invalid runtime env key `{key}`.", self.id);
            }
        }
        let allowed_secret_keys: BTreeSet<&str> = self.permissions.secrets.iter().map(String::as_str).collect();
        for secret_key in self.runtime.secret_env.values() {
            if !allowed_secret_keys.contains(secret_key.as_str()) {
                bail!(
                    "Plugin `{}` `runtime.secret_env` references `{secret_key}` without listing it in `permissions.secrets`.",
                    self.id
                );
            }
        }
        let mut seen_tools = BTreeSet::new();
        for tool in &self.tools {
            if !valid_plugin_tool_name(&tool.name) {
                bail!("Plugin `{}` declares invalid tool name `{}`.", self.id, tool.name);
            }
            if encode_plugin_tool_name(&self.id, &tool.name).is_none() {
                bail!("Plugin `{}` tool `{}` exceeds the 64-character MCP limit.", self.id, tool.name);
            }
            if !seen_tools.insert(&tool.name) {
                bail!("Plugin `{}` declares duplicate tool `{}`.", self.id, tool.name);
            }
            if tool.approval == PluginToolApproval::Unknown {
                bail!("Plugin `{}` tool `{}` specifies an unsupported `approval` mode.", self.id, tool.name);
            }
            if tool.approval == PluginToolApproval::Always && tool.auto_allow {
                bail!(
                    "Plugin `{}` tool `{}` cannot combine `approval: \"always\"` with `auto_allow: true`.",
                    self.id,
                    tool.name
                );
            }
        }
        let mut seen_auth = BTreeSet::new();
        for auth in &self.auth {
            if !valid_plugin_tool_name(&auth.id) || !valid_plugin_id(&auth.provider.trim().to_ascii_lowercase()) {
                bail!("Plugin `{}` declares invalid `auth` entry `{}`.", self.id, auth.id);
            }
            if !seen_auth.insert(auth.id.as_str()) {
                bail!("Plugin `{}` declares duplicate `auth` id `{}`.", self.id, auth.id);
            }
        }
        for perm_auth in &self.permissions.auth {
            if !seen_auth.contains(perm_auth.as_str()) {
                bail!("Plugin `{}` lists `{perm_auth}` in `permissions.auth` without declaring it in `auth`.", self.id);
            }
        }
        if let Some(rt_auth) = self.runtime.auth.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && (!seen_auth.contains(rt_auth) || !self.permissions.auth.iter().any(|a| a == rt_auth))
        {
            bail!(
                "Plugin `{}` `runtime.auth` references `{rt_auth}` without declaring it in `auth` and `permissions.auth`.",
                self.id
            );
        }
        let mut seen_canvases = BTreeSet::new();
        for canvas in &self.canvases {
            if !valid_canvas_slug(&canvas.id) {
                bail!("Plugin `{}` declares invalid canvas id `{}`.", self.id, canvas.id);
            }
            if !seen_canvases.insert(&canvas.id) {
                bail!("Plugin `{}` declares duplicate canvas `{}`.", self.id, canvas.id);
            }
            let _ = resolve_canvas_html(plugin_dir, &self.id, canvas)?;
        }
        let mut seen_commands = BTreeSet::new();
        for cmd in &self.commands {
            if !valid_plugin_command_name(&cmd.name) {
                bail!("Plugin `{}` declares invalid slash command `{}`.", self.id, cmd.name);
            }
            if !seen_commands.insert(&cmd.name) {
                bail!("Plugin `{}` declares duplicate slash command `{}`.", self.id, cmd.name);
            }
            if cmd.gives == PluginCommandGives::Unknown {
                bail!(
                    "Plugin `{}` command `{}` specifies an unsupported `gives` mode (expected `prompt` or `draft`).",
                    self.id,
                    cmd.name
                );
            }
            if cmd.prompt.is_some() && cmd.template.is_some() {
                bail!("Plugin `{}` command `{}` cannot set both `prompt` and `template`.", self.id, cmd.name);
            }
            if self.tier == PluginTier::Declarative && cmd.prompt.is_none() && cmd.template.is_none() {
                bail!("Declarative plugin `{}` command `{}` must specify `prompt` or `template`.", self.id, cmd.name);
            }
            if let Some(rel) = &cmd.prompt {
                let _ = read_plugin_asset(plugin_dir, rel)
                    .with_context(|| format!("plugin `{}` command `{}` prompt `{rel}`", self.id, cmd.name))?;
            }
        }
        self.validate_actions(plugin_dir)?;
        let mut seen_sources = BTreeSet::new();
        for src in &self.sources {
            if !valid_source_prefix(&src.prefix) {
                bail!("Plugin `{}` declares invalid `@` source prefix `{}`.", self.id, src.prefix);
            }
            if self.tier != PluginTier::Subprocess {
                bail!("Plugin `{}` `@` source `{}` requires `tier: \"subprocess\"`.", self.id, src.prefix);
            }
            if !seen_sources.insert(&src.prefix) {
                bail!("Plugin `{}` declares duplicate `@` source `{}`.", self.id, src.prefix);
            }
        }
        let mut seen_cfg = BTreeSet::new();
        for field in &self.config {
            if field.key.trim().is_empty() || field.label.trim().is_empty() {
                bail!("Plugin `{}` config fields require non-empty `key` and `label`.", self.id);
            }
            if !seen_cfg.insert(&field.key) {
                bail!("Plugin `{}` declares duplicate config key `{}`.", self.id, field.key);
            }
            if field.kind == PluginConfigKind::Unknown {
                bail!("Plugin `{}` config `{}` specifies an unsupported `kind`.", self.id, field.key);
            }
            if field.kind == PluginConfigKind::Select && field.options.is_empty() {
                bail!("Plugin `{}` select config `{}` requires at least one option.", self.id, field.key);
            }
            if field.kind == PluginConfigKind::AgentModel
                && !field.default_value.is_null()
                && icebow_proto::PluginAgentModel::from_value(&field.default_value).is_none()
            {
                bail!(
                    "Plugin `{}` agent_model config `{}` default_value must be null or an object with string `agent`/`model`/`effort`.",
                    self.id,
                    field.key
                );
            }
        }
        self.permissions.network.validate(&self.id, &self.config)?;
        let mut seen_secrets = BTreeSet::new();
        for sec in &self.secrets {
            if sec.key.starts_with(INTERNAL_SECRET_PREFIX) || !valid_secret_key(&sec.key) {
                bail!("Plugin `{}` declares invalid secret key `{}`.", self.id, sec.key);
            }
            if !seen_secrets.insert(sec.key.as_str()) {
                bail!("Plugin `{}` declares duplicate secret key `{}`.", self.id, sec.key);
            }
        }
        for perm_sec in &self.permissions.secrets {
            if perm_sec.starts_with(INTERNAL_SECRET_PREFIX) || !valid_secret_key(perm_sec) {
                bail!("Plugin `{}` declares invalid `permissions.secrets` key `{perm_sec}`.", self.id);
            }
            if !seen_secrets.contains(perm_sec.as_str()) {
                bail!(
                    "Plugin `{}` lists `{perm_sec}` in `permissions.secrets` without declaring it in `secrets`.",
                    self.id
                );
            }
        }
        self.validate_webhooks(&seen_secrets)?;
        let min_sched = min_interval_secs();
        let mut seen_schedules = BTreeSet::new();
        if !self.schedules.is_empty()
            && self.tier == PluginTier::Declarative
            && !self.inject.iter().any(|c| c == "sessions.wake")
        {
            bail!(
                "Declarative plugin `{}` declares `schedules` (which create/wake sessions) without listing `sessions.wake` in `inject`.",
                self.id
            );
        }
        for sched in &self.schedules {
            sched.validate(min_sched).with_context(|| format!("plugin `{}`", self.id))?;
            if !seen_schedules.insert(&sched.id) {
                bail!("Plugin `{}` declares duplicate schedule `{}`.", self.id, sched.id);
            }
            if self.tier == PluginTier::Declarative && sched.prompt.is_none() {
                bail!("Declarative plugin `{}` schedule `{}` must specify a `prompt` asset.", self.id, sched.id);
            }
            if let Some(rel) = &sched.prompt {
                let _ = read_plugin_asset(plugin_dir, rel)
                    .with_context(|| format!("plugin `{}` schedule `{}` prompt `{rel}`", self.id, sched.id))?;
            }
        }
        if !self.scheduled_sessions.is_empty() && !self.can(SCHEDULES) {
            bail!("Plugin `{}` declares `scheduled_sessions` without listing `{}` in `inject`.", self.id, SCHEDULES);
        }
        let mut seen_openers = BTreeSet::new();
        for opener in &self.openers {
            if !valid_plugin_tool_name(&opener.id) || opener.name.trim().is_empty() {
                bail!("Plugin `{}` declares invalid opener `{}`.", self.id, opener.id);
            }
            if !seen_openers.insert(&opener.id) {
                bail!("Plugin `{}` declares duplicate opener `{}`.", self.id, opener.id);
            }
            match (&opener.canvas, opener.command.is_empty()) {
                (Some(slug), true) => {
                    if !self.canvases.iter().any(|c| &c.id == slug) {
                        bail!("Plugin `{}` opener `{}` references undeclared canvas `{slug}`.", self.id, opener.id);
                    }
                }
                (None, false) => {
                    if opener.command[0].trim().is_empty() {
                        bail!("Plugin `{}` opener `{}` command binary cannot be empty.", self.id, opener.id);
                    }
                }
                _ => {
                    bail!(
                        "Plugin `{}` opener `{}` must specify either `canvas` or `command` (not both).",
                        self.id,
                        opener.id
                    );
                }
            }
        }
        if self.dock.len() > MAX_PLUGIN_DOCK_ITEMS {
            bail!(
                "Plugin `{}` declares {} `dock` items (maximum {MAX_PLUGIN_DOCK_ITEMS} per plugin).",
                self.id,
                self.dock.len()
            );
        }
        let mut seen_dock = BTreeSet::new();
        for item in &self.dock {
            let label = item.label.trim();
            if !valid_plugin_tool_name(&item.id) || label.is_empty() || label.chars().count() > 40 {
                bail!(
                    "Plugin `{}` declares invalid `dock` item `{}` (needs valid slug `id` and 1..=40 char `label`).",
                    self.id,
                    item.id
                );
            }
            if !seen_dock.insert(&item.id) {
                bail!("Plugin `{}` declares duplicate `dock` item `{}`.", self.id, item.id);
            }
            if !seen_canvases.contains(&item.canvas) {
                bail!("Plugin `{}` `dock` item `{}` references undeclared canvas `{}`.", self.id, item.id, item.canvas);
            }
        }
        self.validate_recognizers()?;
        let mut seen_providers = BTreeSet::new();
        for prov in &self.providers {
            if !valid_plugin_id(&prov.id) || prov.name.trim().is_empty() {
                bail!("Plugin `{}` declares invalid provider `{}`.", self.id, prov.id);
            }
            if prov.command.is_empty() || prov.command[0].trim().is_empty() {
                bail!("Plugin `{}` provider `{}` must specify a non-empty `command`.", self.id, prov.id);
            }
            if !seen_providers.insert(&prov.id) {
                bail!("Plugin `{}` declares duplicate provider `{}`.", self.id, prov.id);
            }
            for key in prov.env.keys().chain(prov.secret_env.keys()) {
                if !is_valid_manifest_env_key(key) {
                    bail!("Plugin `{}` provider `{}` specifies protected env key `{key}`.", self.id, prov.id);
                }
            }
            for secret_key in prov.secret_env.values() {
                if !allowed_secret_keys.contains(secret_key.as_str()) {
                    bail!(
                        "Plugin `{}` provider `{}` `secret_env` references `{secret_key}` without `permissions.secrets`.",
                        self.id,
                        prov.id
                    );
                }
            }
        }
        if !self.forges.is_empty() {
            if self.tier != PluginTier::Subprocess {
                bail!("Plugin `{}` declares `forges`, which requires `tier: \"subprocess\"`.", self.id);
            }
            if !self.runtime.persistent {
                bail!("Plugin `{}` declares `forges`, which requires `runtime.persistent: true`.", self.id);
            }
            if !self.inject.iter().any(|c| c == "forge") {
                bail!("Plugin `{}` declares `forges` without listing `forge` in `inject`.", self.id);
            }
            let auth_by_id: BTreeMap<&str, &DeclaredAuth> = self.auth.iter().map(|a| (a.id.as_str(), a)).collect();
            let mut seen_forge_ids = BTreeSet::new();
            let mut seen_forge_hosts = BTreeSet::new();
            for forge in &self.forges {
                if !valid_plugin_tool_name(&forge.id) {
                    bail!("Plugin `{}` declares invalid forge id `{}`.", self.id, forge.id);
                }
                if !seen_forge_ids.insert(forge.id.as_str()) {
                    bail!("Plugin `{}` declares duplicate forge id `{}`.", self.id, forge.id);
                }
                let name = forge.name.trim();
                if name.is_empty() || name.chars().count() > 40 {
                    bail!("Plugin `{}` forge `{}` requires a 1..=40 char `name`.", self.id, forge.id);
                }
                let pr_term = forge.pr_term.trim();
                if pr_term.is_empty() || pr_term.chars().count() > 8 {
                    bail!("Plugin `{}` forge `{}` requires a 1..=8 char `pr_term`.", self.id, forge.id);
                }
                let host = normalize_host(&forge.host)
                    .with_context(|| format!("plugin `{}` forge `{}` host", self.id, forge.id))?;
                if BUILTIN_FORGE_HOSTS.contains(&host.as_str()) {
                    bail!("Plugin `{}` forge `{}` cannot claim built-in code host `{host}`.", self.id, forge.id);
                }
                if !seen_forge_hosts.insert(host.clone()) {
                    bail!("Plugin `{}` declares duplicate forge host `{host}`.", self.id);
                }
                let auth_id = forge.auth.trim();
                let auth_entry = auth_by_id.get(auth_id).copied().with_context(|| {
                    format!("Plugin `{}` forge `{}` references undeclared `auth` entry `{auth_id}`.", self.id, forge.id)
                })?;
                if !self.permissions.auth.iter().any(|a| a == auth_id) {
                    bail!(
                        "Plugin `{}` forge `{}` references `auth` `{auth_id}` without listing it in `permissions.auth`.",
                        self.id,
                        forge.id
                    );
                }
                let provider = auth_entry.provider.trim().to_ascii_lowercase();
                if is_builtin_provider(&provider)
                    && !ALLOWED_BUILTIN_FORGE_AUTH_PAIRS
                        .iter()
                        .any(|(p, h)| *p == provider.as_str() && *h == host.as_str())
                {
                    bail!(
                        "Plugin `{}` forge `{}` cannot borrow built-in sign-in provider `{provider}` for host `{host}`.",
                        self.id,
                        forge.id
                    );
                }
                let git_user = forge.git_username.trim();
                if git_user.is_empty() || git_user.chars().any(char::is_control) {
                    bail!("Plugin `{}` forge `{}` has an invalid `git_username`.", self.id, forge.id);
                }
                if forge.remotes.is_empty() {
                    bail!("Plugin `{}` forge `{}` must declare at least one remote pattern.", self.id, forge.id);
                }
                for pat in &forge.remotes {
                    let _ = RemotePattern::parse(pat)
                        .with_context(|| format!("plugin `{}` forge `{}` remote", self.id, forge.id))?;
                }
                let pull_pat = ItemUrlPattern::parse(&forge.urls.pull)
                    .with_context(|| format!("plugin `{}` forge `{}` `urls.pull`", self.id, forge.id))?;
                if !pull_pat.host().eq_ignore_ascii_case(&host) {
                    bail!(
                        "Plugin `{}` forge `{}` `urls.pull` host `{}` must match declared host `{host}`.",
                        self.id,
                        forge.id,
                        pull_pat.host()
                    );
                }
                if let Some(issue_raw) = forge.urls.issue.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    let issue_pat = ItemUrlPattern::parse(issue_raw)
                        .with_context(|| format!("plugin `{}` forge `{}` `urls.issue`", self.id, forge.id))?;
                    if !issue_pat.host().eq_ignore_ascii_case(&host) {
                        bail!(
                            "Plugin `{}` forge `{}` `urls.issue` host `{}` must match declared host `{host}`.",
                            self.id,
                            forge.id,
                            issue_pat.host()
                        );
                    }
                }
            }
        }
        if let Some(upd) = &self.update {
            let has_gh = upd.github.as_deref().is_some_and(|s| !s.trim().is_empty());
            let has_url = upd.url.as_deref().is_some_and(|s| !s.trim().is_empty());
            if has_gh && has_url {
                bail!("Plugin `{}` `update` cannot set both `github` and `url`.", self.id);
            }
            if !has_gh && !has_url {
                bail!("Plugin `{}` `update` must specify either `github` or `url`.", self.id);
            }
            if let Some(repo) = upd.github.as_deref().map(str::trim).filter(|s| !s.is_empty())
                && !valid_github_repo(repo)
            {
                bail!("Plugin `{}` `update.github` (`{repo}`) must be `owner/repo`.", self.id);
            }
            if let Some(sub) = upd.subdir.as_deref().map(|s| s.trim().trim_matches('/')).filter(|s| !s.is_empty())
                && !is_safe_relative(Path::new(sub))
            {
                bail!("Plugin `{}` `update.subdir` (`{sub}`) must be a clean relative path.", self.id);
            }
            if let Some(url) = upd.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let _ = validate_url_syntax(url, FetchPolicy::Strict)
                    .with_context(|| format!("plugin `{}` `update.url`", self.id))?;
            }
        }
        Ok(())
    }

    fn validate_actions(&self, plugin_dir: &Path) -> Result<()> {
        if self.actions.len() > MAX_PLUGIN_ACTIONS {
            bail!(
                "Plugin `{}` declares {} `actions` (maximum {MAX_PLUGIN_ACTIONS} per plugin).",
                self.id,
                self.actions.len()
            );
        }
        let mut seen_ids = BTreeSet::new();
        for action in &self.actions {
            let label = action.label.trim();
            if !valid_plugin_tool_name(&action.id) || label.is_empty() || label.chars().count() > 40 {
                bail!(
                    "Plugin `{}` declares invalid action `{}` (needs valid slug `id` and 1..=40 char `label`).",
                    self.id,
                    action.id
                );
            }
            if !seen_ids.insert(&action.id) {
                bail!("Plugin `{}` declares duplicate action `{}`.", self.id, action.id);
            }
            if action.on.is_empty() {
                bail!("Plugin `{}` action `{}` must specify at least one place in `on`.", self.id, action.id);
            }
            let mut seen_targets = BTreeSet::new();
            for target in &action.on {
                if *target == PluginActionTarget::Unknown {
                    bail!(
                        "Plugin `{}` action `{}` specifies an unsupported `on` place (expected reply, selection, file, diff, or pull).",
                        self.id,
                        action.id
                    );
                }
                if !seen_targets.insert(*target) {
                    bail!(
                        "Plugin `{}` action `{}` lists `{}` more than once in `on`.",
                        self.id,
                        action.id,
                        target.as_str()
                    );
                }
            }
            if action.prompt.is_some() && action.template.is_some() {
                bail!("Plugin `{}` action `{}` cannot set both `prompt` and `template`.", self.id, action.id);
            }
            if self.tier != PluginTier::Subprocess && !action.is_declarative() {
                bail!(
                    "Plugin `{}` action `{}` must specify `template` or `prompt` when `tier` is not `subprocess`.",
                    self.id,
                    action.id
                );
            }
            if let Some(rel) = &action.prompt {
                let _ = read_plugin_asset(plugin_dir, rel)
                    .with_context(|| format!("plugin `{}` action `{}` prompt `{rel}`", self.id, action.id))?;
            }
        }
        Ok(())
    }

    fn validate_webhooks(&self, seen_secrets: &BTreeSet<&str>) -> Result<()> {
        if self.webhooks.is_empty() {
            return Ok(());
        }
        if self.tier != PluginTier::Subprocess {
            bail!("Plugin `{}` declares `webhooks`, which requires `tier: \"subprocess\"`.", self.id);
        }
        if self.webhooks.len() > MAX_PLUGIN_WEBHOOKS {
            bail!(
                "Plugin `{}` declares {} `webhooks` (maximum {MAX_PLUGIN_WEBHOOKS} per plugin).",
                self.id,
                self.webhooks.len()
            );
        }
        let mut seen = BTreeSet::new();
        for wh in &self.webhooks {
            if !valid_plugin_tool_name(&wh.id) {
                bail!("Plugin `{}` declares invalid webhook id `{}`.", self.id, wh.id);
            }
            if !seen.insert(wh.id.as_str()) {
                bail!("Plugin `{}` declares duplicate webhook `{}`.", self.id, wh.id);
            }
            let label = wh.label.trim();
            if label.chars().count() > 60 || label.chars().any(char::is_control) {
                bail!("Plugin `{}` webhook `{}` has an invalid `label`.", self.id, wh.id);
            }
            if let WebhookVerify::HmacSha256 { header, secret, prefix, .. } = &wh.verify {
                let h = header.trim();
                if !is_valid_webhook_header(h) {
                    bail!("Plugin `{}` webhook `{}` specifies invalid signature header `{header}`.", self.id, wh.id);
                }
                let lower = h.to_ascii_lowercase();
                if lower.starts_with("cf-")
                    || lower.starts_with("x-forwarded-")
                    || matches!(lower.as_str(), "x-real-ip" | "true-client-ip" | "forwarded" | "cdn-loop")
                {
                    bail!("Plugin `{}` webhook `{}` cannot verify using stripped header `{header}`.", self.id, wh.id);
                }
                if !seen_secrets.contains(secret.as_str()) {
                    bail!(
                        "Plugin `{}` webhook `{}` references undeclared secret `{secret}` (declare it in `secrets`).",
                        self.id,
                        wh.id
                    );
                }
                if prefix.len() > 32 || !prefix.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
                    bail!("Plugin `{}` webhook `{}` has an invalid signature `prefix`.", self.id, wh.id);
                }
            }
        }
        Ok(())
    }

    /// Plain-language description of what an action is given for the targets in `on`.
    pub(super) fn describe_action_targets(on: &[PluginActionTarget]) -> String {
        let mut parts: Vec<&'static str> = Vec::with_capacity(on.len());
        for target in on {
            let desc = match target {
                PluginActionTarget::Reply => "reply text",
                PluginActionTarget::Selection => "selected text",
                PluginActionTarget::File => "file path and contents",
                PluginActionTarget::Diff => "changed file diff",
                PluginActionTarget::Pull => "pull request details",
                PluginActionTarget::Unknown => continue,
            };
            if !parts.contains(&desc) {
                parts.push(desc);
            }
        }
        parts.join(", ")
    }
    fn validate_recognizers(&self) -> Result<()> {
        if self.recognizers.is_empty() {
            return Ok(());
        }
        if self.tier != PluginTier::Subprocess || !self.can(SPEECH) {
            bail!("Plugin `{}` needs the `subprocess` tier and `{SPEECH}` in `inject` for `recognizers`.", self.id);
        }
        if self.recognizers.len() > MAX_RECOGNIZERS {
            bail!("Plugin `{}` declares more than {MAX_RECOGNIZERS} `recognizers`.", self.id);
        }
        let mut seen = BTreeSet::new();
        for one in &self.recognizers {
            let name = one.name.trim().chars().count();
            if !valid_plugin_tool_name(&one.id) || !(1..=40).contains(&name) {
                bail!(
                    "Plugin `{}` declares invalid recognizer `{}` (needs valid slug `id` and 1..=40 char `name`).",
                    self.id,
                    one.id
                );
            }
            if !seen.insert(&one.id) {
                bail!("Plugin `{}` declares duplicate recognizer `{}`.", self.id, one.id);
            }
        }
        Ok(())
    }

    /// The names of its recognizers, for a sentence.
    pub(super) fn recognizer_names(&self) -> String {
        self.recognizers.iter().map(|one| one.name.trim()).collect::<Vec<_>>().join(", ")
    }

    /// The icon the plugin names, or that of its first dock item.
    pub(super) fn shown_icon(&self) -> PluginIcon {
        self.icon.or_else(|| self.dock.first().map(|item| item.icon)).unwrap_or_default()
    }

    pub(super) fn skill_names(&self) -> Vec<String> {
        self.resolved_skills.iter().map(|s| s.name.clone()).collect()
    }

    pub(super) fn declared_tool_specs(&self) -> Vec<PluginToolSpec> {
        self.tools
            .iter()
            .filter_map(|t| {
                let mcp_name = encode_plugin_tool_name(&self.id, &t.name)?;
                Some(PluginToolSpec {
                    plugin: self.id.clone(),
                    name: t.name.clone(),
                    mcp_name,
                    description: t.description.clone(),
                    input_schema: t.input_schema.clone(),
                    read_only: t.read_only,
                    auto_allow: t.auto_allow && t.approval != PluginToolApproval::Always,
                    approval: t.approval,
                    untrusted_output: t.untrusted_output,
                })
            })
            .collect()
    }

    pub(super) fn seed_canvases(&self, plugin_dir: &Path) -> Result<Vec<ResolvedSeedCanvas>> {
        let mut out = Vec::with_capacity(self.canvases.len());
        for c in &self.canvases {
            let html = resolve_canvas_html(plugin_dir, &self.id, c)?;
            let title = Some(c.title.trim()).filter(|t| !t.is_empty()).unwrap_or(&c.id).to_owned();
            out.push(ResolvedSeedCanvas { id: c.id.clone(), title, html, state: c.state.clone(), focus: c.focus });
        }
        Ok(out)
    }

    pub(super) fn declared_command_specs(&self) -> Vec<PluginCommandSpec> {
        self.commands
            .iter()
            .map(|c| PluginCommandSpec {
                plugin: self.id.clone(),
                name: c.name.clone(),
                description: c.description.clone(),
                hint: c.hint.clone(),
                gives: c.gives,
            })
            .collect()
    }

    pub(super) fn declared_action_specs(&self) -> Vec<PluginActionSpec> {
        let fallback_icon = self.shown_icon();
        self.actions
            .iter()
            .map(|a| PluginActionSpec {
                plugin: self.id.clone(),
                id: a.id.clone(),
                label: a.label.trim().to_owned(),
                icon: a.icon.unwrap_or(fallback_icon),
                on: a.on.clone(),
            })
            .collect()
    }

    pub(super) fn resolve_action_template(&self, plugin_dir: &Path, action_id: &str) -> Result<Option<String>> {
        let Some(action) = self.actions.iter().find(|a| a.id == action_id) else {
            return Ok(None);
        };
        match (&action.prompt, &action.template) {
            (Some(rel), None) => read_plugin_asset(plugin_dir, rel).map(Some),
            (None, Some(inline)) => Ok(Some(inline.clone())),
            _ => Ok(None),
        }
    }

    pub(super) fn declared_source_specs(&self) -> Vec<PluginSourceSpec> {
        self.sources
            .iter()
            .map(|s| PluginSourceSpec {
                plugin: self.id.clone(),
                prefix: s.prefix.clone(),
                label: s.label.clone(),
                placeholder: s.placeholder.clone(),
            })
            .collect()
    }

    pub(super) fn declared_opener_specs(&self) -> Vec<PluginOpenerSpec> {
        self.openers
            .iter()
            .map(|o| PluginOpenerSpec {
                plugin: self.id.clone(),
                id: o.id.clone(),
                name: o.name.clone(),
                canvas: o.canvas.clone().unwrap_or_default(),
            })
            .collect()
    }

    pub(super) fn declared_dock_items(
        &self,
        badge_of: impl Fn(&str) -> Option<PluginDockBadge>,
    ) -> Vec<PluginDockItem> {
        self.dock
            .iter()
            .map(|item| PluginDockItem {
                plugin: self.id.clone(),
                id: item.id.clone(),
                label: item.label.trim().to_owned(),
                icon: item.icon,
                canvas: item.canvas.clone(),
                badge: badge_of(&item.id),
            })
            .collect()
    }

    pub(super) fn declared_auth_specs(&self) -> Vec<PluginAuthSpec> {
        self.auth
            .iter()
            .map(|a| {
                let provider = a.provider.trim().to_ascii_lowercase();
                let scopes: Vec<String> =
                    a.scopes.iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
                let scope_warnings = describe_scope_warnings(&provider, &scopes);
                PluginAuthSpec { id: a.id.clone(), provider, label: a.label.trim().to_owned(), scopes, scope_warnings }
            })
            .collect()
    }

    pub(super) fn declared_forge_summaries(&self) -> Vec<PluginForgeSummary> {
        self.forges
            .iter()
            .filter_map(|f| {
                let host = normalize_host(&f.host).ok()?;
                let auth_provider = self
                    .auth
                    .iter()
                    .find(|a| a.id == f.auth.trim())
                    .map(|a| a.provider.trim().to_ascii_lowercase())
                    .unwrap_or_default();
                Some(PluginForgeSummary {
                    id: f.id.clone(),
                    host,
                    name: f.name.trim().to_owned(),
                    pr_term: f.pr_term.trim().to_owned(),
                    auth_provider,
                })
            })
            .collect()
    }

    pub(super) fn compiled_forge_decls(&self) -> Vec<PluginForgeDecl> {
        self.forges
            .iter()
            .filter_map(|f| {
                let host = normalize_host(&f.host).ok()?;
                let auth_entry = self.auth.iter().find(|a| a.id == f.auth.trim())?;
                let remotes: Vec<RemotePattern> =
                    f.remotes.iter().filter_map(|r| RemotePattern::parse(r).ok()).collect();
                let pull_url = ItemUrlPattern::parse(&f.urls.pull).ok()?;
                let issue_url = f
                    .urls
                    .issue
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .and_then(|raw| ItemUrlPattern::parse(raw).ok());
                let mut capabilities = f.capabilities;
                capabilities.declared = true;
                Some(PluginForgeDecl {
                    plugin_id: self.id.clone(),
                    forge_id: f.id.clone(),
                    name: f.name.trim().to_owned(),
                    pr_term: f.pr_term.trim().to_owned(),
                    host,
                    auth_id: f.auth.trim().to_owned(),
                    auth_provider: auth_entry.provider.trim().to_ascii_lowercase(),
                    git_username: f.git_username.trim().to_owned(),
                    remotes,
                    pull_url,
                    issue_url,
                    capabilities,
                })
            })
            .collect()
    }

    pub(super) fn resolve_command_template(&self, plugin_dir: &Path, name: &str) -> Result<Option<String>> {
        let Some(cmd) = self.commands.iter().find(|c| c.name == name) else {
            return Ok(None);
        };
        match (&cmd.prompt, &cmd.template) {
            (Some(rel), None) => read_plugin_asset(plugin_dir, rel).map(Some),
            (None, Some(inline)) => Ok(Some(inline.clone())),
            _ => Ok(None),
        }
    }
}

fn is_valid_webhook_header(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn resolve_canvas_html(plugin_dir: &Path, plugin_id: &str, canvas: &DeclaredCanvas) -> Result<String> {
    let html = match (&canvas.file, &canvas.html) {
        (Some(rel), None) => read_plugin_asset(plugin_dir, rel)
            .with_context(|| format!("plugin `{plugin_id}` canvas `{}` asset `{rel}`", canvas.id))?,
        (None, Some(inline)) => inline.clone(),
        (Some(_), Some(_)) => {
            bail!("Plugin `{plugin_id}` canvas `{}` cannot set both `file` and `html`.", canvas.id)
        }
        (None, None) => {
            bail!("Plugin `{plugin_id}` canvas `{}` must set either `file` or `html`.", canvas.id)
        }
    };
    if html.len() > MAX_CANVAS_HTML {
        bail!("Plugin `{plugin_id}` canvas `{}` HTML exceeds {} KB.", canvas.id, MAX_CANVAS_HTML / 1024);
    }
    Ok(html)
}

/// Network security policy for remote plugin fetches (`Strict` in production; `AllowLoopbackHttp`
/// in unit tests against local mock HTTP servers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FetchPolicy {
    Strict,
    #[cfg(test)]
    AllowLoopbackHttp,
}

/// Validates a GitHub repository slug of the form `owner/repo`.
pub(super) fn valid_github_repo(raw: &str) -> bool {
    let Some((owner, repo)) = raw.split_once('/') else {
        return false;
    };
    if repo.contains('/') || owner.is_empty() || repo.is_empty() {
        return false;
    }
    let valid_part = |s: &str| {
        s != "."
            && s != ".."
            && s.len() <= 100
            && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    valid_part(owner) && valid_part(repo)
}

pub(super) fn validate_url_syntax(raw: &str, policy: FetchPolicy) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw.trim()).with_context(|| format!("invalid URL `{raw}`"))?;
    if !url.username().is_empty() || url.password().is_some() {
        bail!("Plugin update URL cannot include embedded credentials.");
    }
    let Some(host) = url.host_str() else {
        bail!("Plugin update URL must specify a host.");
    };
    match policy {
        FetchPolicy::Strict => {
            if url.scheme() != "https" {
                bail!("Plugin update URL `{raw}` must use `https://`.");
            }
            if host.eq_ignore_ascii_case("localhost") || host.ends_with(".local") || host.ends_with(".internal") {
                bail!("Plugin update URL host `{host}` is not allowed.");
            }
            let bare_host = host.trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = bare_host.parse::<IpAddr>()
                && crate::http::is_blocked_ip(ip)
            {
                bail!("Plugin update URL host `{host}` is a private or local address.");
            }
        }
        #[cfg(test)]
        FetchPolicy::AllowLoopbackHttp => {
            if url.scheme() != "http" && url.scheme() != "https" {
                bail!("Unsupported URL scheme `{}`.", url.scheme());
            }
        }
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_validates_assets_and_rejects_traversal_or_unknown_inject() {
        let dir = std::env::temp_dir().join(format!("icebow-plugin-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ui")).unwrap();
        std::fs::write(dir.join("ui/panel.html"), "<h1>Tunnel</h1>").unwrap();
        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{
              "id": "preview-tunnel",
              "name": "Preview Tunnel",
              "tier": "declarative",
              "inject": ["canvas"],
              "canvases": [{ "id": "panel", "file": "ui/panel.html" }],
              "tools": [{ "name": "status", "description": "Read status", "read_only": true, "auto_allow": true }]
            }"#,
        )
        .unwrap();

        let loaded = PluginManifest::load(&dir).unwrap();
        assert_eq!(loaded.seed_canvases(&dir).unwrap()[0].html, "<h1>Tunnel</h1>");
        assert_eq!(loaded.declared_tool_specs()[0].mcp_name, "plugin_preview-tunnel__status");

        assert!(read_plugin_asset(&dir, "../outside.html").is_err());

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{ "id": "preview-tunnel", "name": "Bad", "permissions": { "network": ["host"] } }"#,
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err(), "per-host network array must be rejected");

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{ "id": "preview-tunnel", "name": "Bad", "inject": ["root_shell"] }"#,
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err());

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{ "id": "legacy-mesh", "name": "Legacy Mesh", "inject": ["mesh"] }"#,
        )
        .unwrap();
        let err = PluginManifest::load(&dir).unwrap_err().to_string();
        assert!(err.contains("removed capability `mesh`"), "{err}");
        let installed = PluginManifest::load_installed(&dir).unwrap();
        assert!(installed.deprecated_trouble().is_some_and(|line| line.contains("mesh")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_url_syntax_rejects_embedded_userinfo_and_private_hosts() {
        assert!(validate_url_syntax("https://user:pass@example.com/plugin.json", FetchPolicy::Strict).is_err());
        assert!(validate_url_syntax("https://attacker.com@127.0.0.1/plugin.json", FetchPolicy::Strict).is_err());
        assert!(validate_url_syntax("https://[::1]/plugin.json", FetchPolicy::Strict).is_err());
        assert!(validate_url_syntax("http://[::1]:8080/plugin.json", FetchPolicy::AllowLoopbackHttp).is_ok());
        assert!(validate_url_syntax("https://plugins.example.com/manifest.json", FetchPolicy::Strict).is_ok());
    }

    #[test]
    fn manifest_validates_actions_limits_targets_declarative_rules_and_command_gives() {
        let dir = std::env::temp_dir().join(format!("icebow-plugin-actions-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("explain.md"), "Explain clearly:\n\n{{input}}\n").unwrap();

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{
              "id": "quick-notes",
              "name": "Quick Notes",
              "tier": "declarative",
              "icon": "sparkles",
              "commands": [
                { "name": "standup", "description": "Draft standup", "gives": "draft", "template": "Standup: {{args}}" }
              ],
              "actions": [
                { "id": "explain", "label": "Explain this", "on": ["selection", "diff"], "prompt": "explain.md" },
                { "id": "summarize", "label": "Summarize", "icon": "doc", "on": ["reply", "file", "pull"], "template": "Summarize:\n\n{{input}}" }
              ]
            }"#,
        )
        .unwrap();
        let m = PluginManifest::load(&dir).unwrap();
        let cmds = m.declared_command_specs();
        assert_eq!(cmds.len(), 1);
        assert_eq!(cmds[0].gives, icebow_proto::PluginCommandGives::Draft);
        let specs = m.declared_action_specs();
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].icon, icebow_proto::PluginIcon::Sparkles, "falls back to plugin icon when omitted");
        assert_eq!(specs[1].icon, icebow_proto::PluginIcon::Doc, "keeps explicit action icon");

        let seven: Vec<serde_json::Value> = (1..=7)
            .map(|i| {
                serde_json::json!({
                    "id": format!("act-{i}"),
                    "label": format!("Act {i}"),
                    "on": ["reply"],
                    "template": "{{input}}"
                })
            })
            .collect();
        std::fs::write(
            dir.join(MANIFEST_FILE),
            serde_json::to_string(&serde_json::json!({
                "id": "quick-notes",
                "name": "Quick Notes",
                "tier": "declarative",
                "actions": seven,
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err(), "more than 6 actions must be rejected");

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{
              "id": "quick-notes",
              "name": "Quick Notes",
              "tier": "declarative",
              "actions": [{ "id": "read", "label": "Read aloud", "on": ["reply"] }]
            }"#,
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err(), "declarative action without template/prompt must be rejected");

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{
              "id": "quick-notes",
              "name": "Quick Notes",
              "tier": "declarative",
              "actions": [{ "id": "read", "label": "Read", "on": ["terminal"], "template": "{{input}}" }]
            }"#,
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err(), "unknown `on` target must be rejected");

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{
              "id": "quick-notes",
              "name": "Quick Notes",
              "tier": "declarative",
              "actions": [{ "id": "both", "label": "Both", "on": ["reply"], "template": "a", "prompt": "explain.md" }]
            }"#,
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err(), "setting both template and prompt must be rejected");

        std::fs::write(
            dir.join(MANIFEST_FILE),
            r#"{
              "id": "quick-notes",
              "name": "Quick Notes",
              "tier": "declarative",
              "commands": [{ "name": "bad", "gives": "card", "template": "hi" }]
            }"#,
        )
        .unwrap();
        assert!(PluginManifest::load(&dir).is_err(), "unknown `gives` must be rejected");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
