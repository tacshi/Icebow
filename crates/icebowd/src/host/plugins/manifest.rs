use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    CanvasFocus, MAX_CANVAS_HTML, MAX_PLUGIN_DOCK_ITEMS, PluginAuthSpec, PluginCommandSpec, PluginConfigField,
    PluginConfigKind, PluginDockBadge, PluginDockIcon, PluginDockItem, PluginOpenerSpec, PluginSourceInfo,
    PluginSourceKind, PluginSourceSpec, PluginTier, PluginToolApproval, PluginToolSpec, PluginUpdateStatus,
    encode_plugin_tool_name, valid_canvas_slug, valid_plugin_id, valid_plugin_tool_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::connections::describe_scope_warnings;
use super::{
    intercept::is_valid_manifest_env_key,
    skills::{ResolvedSkill, load_plugin_skills},
    sources::{valid_plugin_command_name, valid_source_prefix},
    triggers::{ScheduleSpec, min_interval_secs},
};
use crate::machine::vault::{SecretVault, valid_secret_key};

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

const KNOWN_FS_MODES: &[&str] = &["none", "worktree_read", "worktree_write", "host"];
const KNOWN_CAPABILITIES: &[&str] = &[
    "canvas",
    "dock",
    "auth",
    "approvals",
    "tools",
    "sources",
    "sessions.read",
    "sessions.wake",
    "triggers",
    "notices",
    "providers",
    "mesh",
    "storage",
    "secrets",
];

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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) secrets: BTreeMap<String, StoredSecretSync>,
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
            secrets: BTreeMap::new(),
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
    pub(super) synced_desired: BTreeMap<String, icebow_proto::SyncedPlugin>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum NetworkPermission {
    #[default]
    Blocked,
    Unrestricted,
    Invalid(Vec<String>),
}

impl NetworkPermission {
    pub(super) fn is_allowed(&self) -> bool {
        matches!(self, Self::Unrestricted)
    }

    pub(super) fn validate(&self, plugin_id: &str) -> Result<()> {
        if let Self::Invalid(items) = self {
            bail!(
                "Plugin `{plugin_id}` specifies unsupported `permissions.network` {:?}; OS sandboxes enforce binary network isolation only (use `false`/`[]` to block network or `true`/`[\"*\"]` for unrestricted network).",
                items
            );
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for NetworkPermission {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum RawNet {
            Bool(bool),
            List(Vec<String>),
        }
        match RawNet::deserialize(deserializer)? {
            RawNet::Bool(false) => Ok(Self::Blocked),
            RawNet::Bool(true) => Ok(Self::Unrestricted),
            RawNet::List(list) if list.is_empty() => Ok(Self::Blocked),
            RawNet::List(list) if list.len() == 1 && list[0].trim() == "*" => Ok(Self::Unrestricted),
            RawNet::List(list) => Ok(Self::Invalid(list)),
        }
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
    pub(super) prompt: Option<String>,
    #[serde(default)]
    pub(super) template: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct DeclaredSource {
    pub(super) prefix: String,
    pub(super) label: String,
    #[serde(default)]
    pub(super) placeholder: String,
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
    pub(super) icon: PluginDockIcon,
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
    pub(super) sources: Vec<DeclaredSource>,
    #[serde(default)]
    pub(super) config: Vec<PluginConfigField>,
    #[serde(default)]
    pub(super) secrets: Vec<DeclaredSecret>,
    #[serde(default)]
    pub(super) schedules: Vec<ScheduleSpec>,
    #[serde(default)]
    pub(super) openers: Vec<DeclaredOpener>,
    #[serde(default)]
    pub(super) dock: Vec<DeclaredDockItem>,
    #[serde(default)]
    pub(super) auth: Vec<DeclaredAuth>,
    #[serde(default)]
    pub(super) providers: Vec<DeclaredProvider>,
    #[serde(default)]
    pub(super) skills: Option<String>,
    #[serde(skip)]
    pub(super) resolved_skills: Vec<ResolvedSkill>,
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
    pub(super) fn load(plugin_dir: &Path) -> Result<Self> {
        let path = plugin_dir.join(MANIFEST_FILE);
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("could not read plugin manifest {}", path.display()))?;
        let mut manifest: Self = serde_json::from_str(&raw)
            .with_context(|| format!("could not parse plugin manifest {}", path.display()))?;
        manifest.validate(plugin_dir)?;
        if let Some(skills_rel) = manifest.skills.as_deref() {
            manifest.resolved_skills = load_plugin_skills(&manifest.id, plugin_dir, skills_rel)?;
        }
        Ok(manifest)
    }

    fn validate(&self, plugin_dir: &Path) -> Result<()> {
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
            if !KNOWN_CAPABILITIES.contains(&cap.as_str()) {
                bail!("Plugin `{}` requests unknown `inject` capability `{cap}`.", self.id);
            }
        }
        self.permissions.network.validate(&self.id)?;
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
                    let lower = url.to_ascii_lowercase();
                    if !lower.starts_with("https://")
                        && !lower.starts_with("http://127.0.0.1:")
                        && !lower.starts_with("http://localhost:")
                    {
                        bail!(
                            "Streamable HTTP MCP plugin `{}` `runtime.url` must use `https://` (or loopback `http://127.0.0.1`).",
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
        if let Some(rt_auth) = self.runtime.auth.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if !seen_auth.contains(rt_auth) || !self.permissions.auth.iter().any(|a| a == rt_auth) {
                bail!(
                    "Plugin `{}` `runtime.auth` references `{rt_auth}` without declaring it in `auth` and `permissions.auth`.",
                    self.id
                );
            }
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
        }
        let mut seen_secrets = BTreeSet::new();
        for sec in &self.secrets {
            if !valid_secret_key(&sec.key) {
                bail!("Plugin `{}` declares invalid secret key `{}`.", self.id, sec.key);
            }
            if !seen_secrets.insert(sec.key.as_str()) {
                bail!("Plugin `{}` declares duplicate secret key `{}`.", self.id, sec.key);
            }
        }
        for perm_sec in &self.permissions.secrets {
            if !valid_secret_key(perm_sec) {
                bail!("Plugin `{}` declares invalid `permissions.secrets` key `{perm_sec}`.", self.id);
            }
            if !seen_secrets.contains(perm_sec.as_str()) {
                bail!(
                    "Plugin `{}` lists `{perm_sec}` in `permissions.secrets` without declaring it in `secrets`.",
                    self.id
                );
            }
        }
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
            })
            .collect()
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

/// Reads a UTF-8 sibling asset strictly inside `plugin_dir`, rejecting parent traversals and
/// symlink escapes outside `plugin_dir`.
pub(super) fn read_plugin_asset(plugin_dir: &Path, rel: &str) -> Result<String> {
    let rel_path = Path::new(rel);
    if !is_safe_relative(rel_path) {
        bail!("Asset path `{rel}` must be a relative path inside the plugin folder.");
    }
    let root = std::fs::canonicalize(plugin_dir)
        .with_context(|| format!("could not resolve plugin folder {}", plugin_dir.display()))?;
    let target =
        std::fs::canonicalize(plugin_dir.join(rel_path)).with_context(|| format!("could not find asset `{rel}`"))?;
    if !target.starts_with(&root) {
        bail!("Asset `{rel}` resolves outside the plugin folder.");
    }
    std::fs::read_to_string(&target).with_context(|| format!("could not read `{}`", target.display()))
}

/// Computes a deterministic SHA-256 hex digest over `(relative_path, content)` pairs.
pub(super) fn hash_files(files: &[(&str, &[u8])]) -> String {
    let mut sorted: BTreeMap<String, &[u8]> = BTreeMap::new();
    for (rel, bytes) in files {
        sorted.insert(rel.replace('\\', "/"), *bytes);
    }
    let mut hasher = Sha256::new();
    for (rel, bytes) in sorted {
        hasher.update((rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hex_lower(&hasher.finalize())
}

pub(super) fn sha256_bytes(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(super) fn is_safe_relative(path: &Path) -> bool {
    let mut has_normal = false;
    for comp in path.components() {
        match comp {
            Component::Normal(part) if part != ".git" => has_normal = true,
            _ => return false,
        }
    }
    has_normal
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

pub(super) fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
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
                && is_blocked_ip(ip)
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
