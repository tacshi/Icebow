//! Each plugin as one entry across every paired computer: which computers have it, whether
//! they agree, and which computer to ask when the user acts on it.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use icebow_proto::{
    BuiltInPlugin, MAX_PINNED_DOCK_ITEMS, PluginConfigField, PluginSourceInfo, PluginSourceKind, PluginSummary,
    PluginSyncState, PluginTier, PluginWebhookStatus, PluginWebhookSummary, Schedule, SharedConfig, SyncedPlugin,
    SyncedPluginSource,
};
use nsh_core::prelude::*;
use serde_json::Value;
use web_time::SystemTime;

use crate::{
    desk::Desk,
    host::Host,
    i18n::{tr_args_string, tr_string},
};

/// Computes the next `pinned_dock` list after toggling `key`, returning `None` when `key` is not
/// pinned and `MAX_PINNED_DOCK_ITEMS` are already pinned.
pub(super) fn toggle_pin_key(current: &[String], key: &str) -> Option<Vec<String>> {
    if current.iter().any(|existing| existing == key) {
        return Some(current.iter().filter(|existing| existing.as_str() != key).cloned().collect());
    }
    if current.len() >= MAX_PINNED_DOCK_ITEMS {
        return None;
    }
    let mut next = current.to_vec();
    next.push(key.to_owned());
    Some(next)
}

pub(super) fn format_platforms_label(platforms: &[String]) -> Option<String> {
    if platforms.is_empty() {
        return None;
    }
    let names: Vec<&str> = platforms
        .iter()
        .filter_map(|p| match p.trim().to_ascii_lowercase().as_str() {
            "macos" => Some("macOS"),
            "windows" => Some("Windows"),
            "linux" => Some("Linux"),
            _ => None,
        })
        .collect();
    if names.is_empty() || names.len() >= 3 {
        return None;
    }
    let list = names.join(" / ");
    Some(tr_args_string("settings.plugins.fleet.platforms_only", &[("platforms", &list)]))
}

pub(super) fn is_portable_kind(kind: PluginSourceKind) -> bool {
    matches!(
        kind,
        PluginSourceKind::BuiltIn
            | PluginSourceKind::GitHub
            | PluginSourceKind::RemoteUrl
            | PluginSourceKind::Mcp
            | PluginSourceKind::Custom
    )
}

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |d| (d.as_millis() as u64).max(1))
}

#[derive(Debug, Clone)]
pub(super) struct HostSnapshot {
    pub(super) home: PathBuf,
    pub(super) host_id: String,
    pub(super) name: String,
    pub(super) is_own: bool,
    pub(super) connected: bool,
    pub(super) supports_plugins: bool,
    pub(super) plugins: Vec<PluginSummary>,
    pub(super) sync_states: BTreeMap<String, PluginSyncState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostPluginEntry {
    pub(super) home: PathBuf,
    pub(super) host_id: String,
    pub(super) name: String,
    pub(super) is_own: bool,
    pub(super) connected: bool,
    pub(super) summary: Option<PluginSummary>,
    pub(super) sync_state: Option<PluginSyncState>,
    pub(super) missing_secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MergedPlugin {
    /// Stable list key (`id` for synced plugins, `id@home` for local-only plugins).
    pub(super) key: String,
    pub(super) id: String,
    pub(super) canonical: PluginSummary,
    pub(super) fleet_enabled: bool,
    pub(super) platforms: Vec<String>,
    pub(super) schedule_host: Option<String>,
    pub(super) synced: bool,
    pub(super) local_only_host: Option<String>,
    pub(super) local_only_home: Option<PathBuf>,
    pub(super) any_installed: bool,
    pub(super) any_installing: bool,
    pub(super) any_secret_syncing: bool,
    pub(super) any_error: bool,
    pub(super) divergence_note: String,
    pub(super) hosts: Vec<HostPluginEntry>,
}

pub(super) fn stub_summary_from_synced(id: &str, synced: &SyncedPlugin, built_ins: &[BuiltInPlugin]) -> PluginSummary {
    // The catalog describes only Icebow's own copy: any other plugin can have the same id.
    let builtin = match synced.source {
        Some(SyncedPluginSource::BuiltIn) => built_ins.iter().find(|b| b.id == id),
        _ => None,
    };
    let (source_kind, location, tier, built_in) = match synced.source.as_ref() {
        Some(SyncedPluginSource::BuiltIn) => {
            (PluginSourceKind::BuiltIn, String::new(), builtin.map_or(PluginTier::Unknown, |b| b.tier), true)
        }
        Some(SyncedPluginSource::GitHub { repo, subdir }) => (
            PluginSourceKind::GitHub,
            match subdir {
                Some(sub) if !sub.is_empty() => format!("{repo}:{sub}"),
                _ => repo.clone(),
            },
            PluginTier::Unknown,
            false,
        ),
        Some(SyncedPluginSource::RemoteUrl { url }) => {
            (PluginSourceKind::RemoteUrl, url.clone(), PluginTier::Unknown, false)
        }
        Some(SyncedPluginSource::Mcp { .. }) => (PluginSourceKind::Mcp, String::new(), PluginTier::Mcp, false),
        Some(SyncedPluginSource::Bundle { .. }) => {
            (PluginSourceKind::Custom, String::new(), PluginTier::Unknown, false)
        }
        Some(SyncedPluginSource::Unknown) | None => {
            (PluginSourceKind::Unknown, String::new(), PluginTier::Unknown, false)
        }
    };
    let name = if !synced.name.is_empty() {
        synced.name.clone()
    } else if let Some(b) = builtin {
        b.name.clone()
    } else {
        id.to_owned()
    };
    PluginSummary {
        id: id.to_owned(),
        name,
        version: builtin.map_or_else(String::new, |b| b.version.clone()),
        description: builtin.map_or_else(|| synced.description.clone(), |b| b.description.clone()),
        icon: builtin.map(|b| b.icon).or(synced.icon).unwrap_or_default(),
        tier,
        built_in,
        source: PluginSourceInfo { kind: source_kind, location },
        installed_hash: synced.installed_hash.clone(),
        update: None,
        enabled: synced.enabled,
        notices_enabled: synced.notices_enabled(),
        running: false,
        sandboxed: false,
        network: None,
        reads_user_files: false,
        records: false,
        waits_for_node: false,
        single_host: false,
        inject: Vec::new(),
        tools: Vec::new(),
        tool_policies: Vec::new(),
        canvases: Vec::new(),
        hooks: Vec::new(),
        interceptors: Vec::new(),
        commands: Vec::new(),
        actions: Vec::new(),
        skills: Vec::new(),
        sources: Vec::new(),
        config_schema: Vec::new(),
        config_values: synced.config.iter().map(|(k, v)| (k.clone(), v.value.clone())).collect(),
        secrets: Vec::new(),
        schedules: Vec::new(),
        webhooks: Vec::new(),
        webhook_status: None,
        webhook_inbox_version: 0,
        openers: Vec::new(),
        dock: Vec::new(),
        auth: Vec::new(),
        forges: Vec::new(),
        providers: Vec::new(),
        recognizers: Vec::new(),
        trouble: String::new(),
        platforms: synced.platforms.clone(),
        local_enabled_override: None,
        scorecard: Default::default(),
    }
}

pub(super) fn format_host_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [a, b] => tr_args_string("settings.plugins.fleet.hosts_two", &[("a", a), ("b", b)]),
        [first, rest @ ..] => {
            tr_args_string("settings.plugins.fleet.hosts_more", &[("first", first), ("count", &rest.len())])
        }
    }
}

/// The computers among `hosts` on which `holds` is true of their plugin, or nothing.
pub(super) fn hosts_where(hosts: &[HostPluginEntry], holds: fn(&PluginSummary) -> bool) -> String {
    let names: Vec<&str> = hosts
        .iter()
        .filter(|entry| entry.summary.as_ref().is_some_and(holds))
        .map(|entry| entry.name.as_str())
        .collect();
    format_host_list(&names)
}

pub(super) fn host_has_error(entry: &HostPluginEntry) -> bool {
    if let Some(ref s) = entry.summary
        && (s.scorecard.breaker_open || !s.trouble.is_empty())
    {
        return true;
    }
    matches!(
        entry.sync_state,
        Some(PluginSyncState::HashMismatch | PluginSyncState::Unsupported | PluginSyncState::Failed { .. })
    )
}

pub(super) fn host_status_text(entry: &HostPluginEntry, platforms: &[String]) -> String {
    if !entry.connected {
        return tr_string("common.offline");
    }
    if let Some(ref state) = entry.sync_state {
        match state {
            PluginSyncState::Installing => return tr_string("settings.agents.installing"),
            PluginSyncState::WaitingForSource => return tr_string("settings.plugins.fleet.waiting_source"),
            PluginSyncState::UnsupportedPlatform => {
                return format_platforms_label(platforms)
                    .unwrap_or_else(|| tr_string("settings.plugins.fleet.unsupported_os"));
            }
            PluginSyncState::IdConflict => return tr_string("settings.plugins.fleet.id_conflict"),
            PluginSyncState::HashMismatch => return tr_string("settings.plugins.fleet.hash_mismatch"),
            PluginSyncState::Unsupported => return tr_string("settings.plugins.fleet.requires_newer"),
            PluginSyncState::Failed { message } if !message.is_empty() => {
                return tr_args_string("settings.plugins.fleet.sync_failed_detail", &[("message", message)]);
            }
            PluginSyncState::Failed { .. } => return tr_string("settings.plugins.fleet.sync_failed"),
            PluginSyncState::Unknown => return tr_string("settings.plugins.fleet.syncing"),
        }
    }
    let Some(ref s) = entry.summary else {
        return tr_string("settings.plugins.fleet.waiting_sync");
    };
    if entry.missing_secret {
        return tr_string("settings.plugins.fleet.syncing_secret");
    }
    if !s.enabled {
        return if s.local_enabled_override == Some(false) {
            tr_string("settings.plugins.fleet.off_here")
        } else {
            tr_string("settings.plugins.fleet.disabled")
        };
    }
    if s.scorecard.breaker_open {
        return tr_string("settings.plugins.state.stopped_errors");
    }
    if !s.trouble.is_empty() {
        return tr_string("common.error");
    }
    let idle = match s.tier {
        PluginTier::Subprocess | PluginTier::Mcp => tr_string("settings.plugins.fleet.installed"),
        PluginTier::Declarative | PluginTier::Unknown => tr_string("settings.agents.merged.ready"),
    };
    let base = if s.running { tr_string("common.running") } else { idle };
    if s.local_enabled_override == Some(true) {
        tr_args_string("settings.plugins.fleet.on_locally", &[("base", &base)])
    } else {
        base
    }
}

/// The platforms a synced plugin runs on. A built-in goes by the catalog, as its record keeps the
/// platforms from when it was installed and does not follow later versions.
fn merged_platforms(
    canonical: &PluginSummary,
    meta: Option<&SyncedPlugin>,
    built_ins: &[BuiltInPlugin],
) -> Vec<String> {
    let is_built_in = match meta.and_then(|m| m.source.as_ref()) {
        Some(source) => matches!(source, SyncedPluginSource::BuiltIn),
        None => canonical.source.kind == PluginSourceKind::BuiltIn,
    };
    if is_built_in && let Some(bundled) = built_ins.iter().find(|b| b.id == canonical.id) {
        return bundled.platforms.clone();
    }
    meta.map(|m| &m.platforms).filter(|p| !p.is_empty()).unwrap_or(&canonical.platforms).clone()
}

pub(super) fn merge_plugin_snapshots(
    cfg: &SharedConfig,
    snapshots: &[HostSnapshot],
    built_ins: &[BuiltInPlugin],
    primary_home: Option<&Path>,
) -> Vec<MergedPlugin> {
    let mut synced_ids: BTreeSet<String> = BTreeSet::new();
    for (id, entry) in &cfg.plugins {
        if !entry.deleted {
            synced_ids.insert(id.clone());
        }
    }
    let mut local_only: Vec<MergedPlugin> = Vec::new();
    for snap in snapshots {
        if !snap.connected || !snap.supports_plugins {
            continue;
        }
        for p in &snap.plugins {
            let tombstoned = cfg.plugins.get(&p.id).is_some_and(|e| e.deleted);
            let is_conflict = matches!(snap.sync_states.get(&p.id), Some(PluginSyncState::IdConflict));
            // Oversized, legacy unshared, or conflicting `Custom` plugins stay local-only.
            let is_synced = !is_conflict
                && is_portable_kind(p.source.kind)
                && (p.source.kind != PluginSourceKind::Custom || cfg.plugins.get(&p.id).is_some_and(|e| !e.deleted));
            if is_synced {
                if !tombstoned {
                    synced_ids.insert(p.id.clone());
                }
            } else {
                let has_err = p.scorecard.breaker_open || !p.trouble.is_empty();
                let entry = HostPluginEntry {
                    home: snap.home.clone(),
                    host_id: snap.host_id.clone(),
                    name: snap.name.clone(),
                    is_own: snap.is_own,
                    connected: true,
                    summary: Some(p.clone()),
                    sync_state: None,
                    missing_secret: false,
                };
                local_only.push(MergedPlugin {
                    key: format!("{}@{}", p.id, snap.home.display()),
                    id: p.id.clone(),
                    fleet_enabled: p.enabled,
                    platforms: p.platforms.clone(),
                    schedule_host: None,
                    canonical: p.clone(),
                    synced: false,
                    local_only_host: Some(snap.name.clone()),
                    local_only_home: Some(snap.home.clone()),
                    any_installed: true,
                    any_installing: false,
                    any_secret_syncing: false,
                    any_error: has_err,
                    divergence_note: tr_args_string("settings.agents.merged.only_on", &[("host", &snap.name)]),
                    hosts: vec![entry],
                });
            }
        }
    }

    let mut out: Vec<MergedPlugin> = Vec::with_capacity(synced_ids.len() + local_only.len());
    for id in synced_ids {
        let meta = cfg.plugins.get(&id);
        let mut canonical: Option<PluginSummary> = None;
        let mut canonical_is_primary = false;
        let mut hosts: Vec<HostPluginEntry> = Vec::new();
        let mut installing_names: Vec<&str> = Vec::new();
        let mut secret_names: Vec<&str> = Vec::new();
        let mut error_names: Vec<&str> = Vec::new();
        let mut conflict_names: Vec<&str> = Vec::new();
        let mut offline_names: Vec<&str> = Vec::new();
        let mut any_installed = false;

        for snap in snapshots {
            if snap.connected && !snap.supports_plugins {
                continue;
            }
            let sync_state = snap.sync_states.get(&id).cloned();
            let is_conflict = matches!(sync_state, Some(PluginSyncState::IdConflict));
            let summary = if is_conflict {
                None
            } else {
                snap.plugins.iter().find(|p| p.id == id && is_portable_kind(p.source.kind)).cloned()
            };
            let missing_secret = match (&summary, meta) {
                (Some(s), Some(m)) if snap.connected => {
                    let missing_declared = m.secrets.iter().any(|(k, sm)| {
                        sm.configured
                            && sm.secret_version > 0
                            && s.secrets.iter().any(|ls| ls.key == *k && ls.secret_version < sm.secret_version)
                    });
                    let missing_inbox = m.webhook_inbox.as_ref().is_some_and(|wm| {
                        wm.configured && wm.secret_version > 0 && s.webhook_inbox_version < wm.secret_version
                    });
                    missing_declared || missing_inbox
                }
                _ => false,
            };
            if let Some(ref s) = summary {
                any_installed = true;
                let is_primary = primary_home.is_some_and(|ph| ph == snap.home) || snap.is_own;
                if canonical.is_none() || (is_primary && !canonical_is_primary) {
                    canonical = Some(s.clone());
                    canonical_is_primary = is_primary;
                }
            }
            let entry = HostPluginEntry {
                home: snap.home.clone(),
                host_id: snap.host_id.clone(),
                name: snap.name.clone(),
                is_own: snap.is_own,
                connected: snap.connected,
                summary,
                sync_state,
                missing_secret,
            };
            if !entry.connected {
                if meta.is_some() {
                    offline_names.push(snap.name.as_str());
                }
            } else if matches!(entry.sync_state, Some(PluginSyncState::UnsupportedPlatform)) {
                // Intentionally quiet: plugin declares `platforms` excluding this OS.
            } else if matches!(entry.sync_state, Some(PluginSyncState::IdConflict)) {
                // Quietly surfaced without treating the unrelated local plugin as an error.
                conflict_names.push(snap.name.as_str());
            } else if host_has_error(&entry) {
                error_names.push(snap.name.as_str());
            } else if matches!(
                entry.sync_state,
                Some(PluginSyncState::Installing | PluginSyncState::WaitingForSource | PluginSyncState::Unknown)
            ) || (entry.summary.is_none() && meta.is_some())
            {
                installing_names.push(snap.name.as_str());
            } else if entry.missing_secret {
                secret_names.push(snap.name.as_str());
            }
            hosts.push(entry);
        }

        let Some(canonical) = canonical.or_else(|| meta.map(|m| stub_summary_from_synced(&id, m, built_ins))) else {
            continue;
        };

        let multi = snapshots.len() > 1;
        let divergence_note = if !error_names.is_empty() && multi {
            tr_args_string("settings.plugins.fleet.issue_on", &[("hosts", &format_host_list(&error_names))])
        } else if !installing_names.is_empty() {
            if multi {
                tr_args_string("settings.plugins.fleet.syncing_to", &[("hosts", &format_host_list(&installing_names))])
            } else {
                tr_string("settings.agents.installing")
            }
        } else if !secret_names.is_empty() {
            if multi {
                tr_args_string(
                    "settings.plugins.fleet.syncing_secret_to",
                    &[("hosts", &format_host_list(&secret_names))],
                )
            } else {
                tr_string("settings.plugins.fleet.syncing_secret")
            }
        } else if !conflict_names.is_empty() && multi {
            tr_args_string("settings.plugins.fleet.local_conflict_on", &[("hosts", &format_host_list(&conflict_names))])
        } else if !offline_names.is_empty() && multi {
            tr_args_string("settings.plugins.fleet.waiting_hosts", &[("hosts", &format_host_list(&offline_names))])
        } else {
            String::new()
        };

        let fleet_enabled = meta.map_or(canonical.enabled, |m| m.enabled);
        let platforms = merged_platforms(&canonical, meta, built_ins);
        let schedule_host = meta.and_then(|m| m.schedule_host.clone());

        out.push(MergedPlugin {
            key: id.clone(),
            id,
            canonical,
            fleet_enabled,
            platforms,
            schedule_host,
            synced: true,
            local_only_host: None,
            local_only_home: None,
            any_installed,
            any_installing: !installing_names.is_empty(),
            any_secret_syncing: !secret_names.is_empty(),
            any_error: !error_names.is_empty(),
            divergence_note,
            hosts,
        });
    }

    out.extend(local_only);
    out.sort_by(|a, b| a.canonical.name.to_lowercase().cmp(&b.canonical.name.to_lowercase()).then(a.key.cmp(&b.key)));
    out
}

/// A plugin's setting as its details list it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConfigRow {
    pub(super) field: PluginConfigField,
    pub(super) value: Value,
    /// The computer whose own value this is, of a setting that each computer keeps for itself.
    pub(super) home: Option<PathBuf>,
    /// That computer's name, where there are several to tell apart.
    pub(super) computer: Option<String>,
}

impl ConfigRow {
    fn of(plugin: &PluginSummary, field: &PluginConfigField) -> Self {
        let value = plugin.config_values.get(&field.key).cloned().unwrap_or(Value::Null);
        Self { field: field.clone(), value, home: None, computer: None }
    }

    pub(super) fn key(&self) -> String {
        let home = self.home.as_deref().map(Path::display);
        home.map_or_else(|| self.field.key.clone(), |home| format!("{}@{home}", self.field.key))
    }
}

/// The settings all computers share, then those each keeps for itself, computer by computer.
pub(super) fn config_rows(mp: &MergedPlugin) -> Vec<ConfigRow> {
    let shared = mp.canonical.config_schema.iter().filter(|field| !field.per_computer);
    let mut rows: Vec<ConfigRow> = shared.map(|field| ConfigRow::of(&mp.canonical, field)).collect();
    for host in mp.hosts.iter().filter(|host| host.connected) {
        let Some(plugin) = &host.summary else { continue };
        rows.extend(plugin.config_schema.iter().filter(|field| field.per_computer).map(|field| ConfigRow {
            home: Some(host.home.clone()),
            computer: (mp.hosts.len() > 1).then(|| host.name.clone()),
            ..ConfigRow::of(plugin, field)
        }));
    }
    rows
}

pub(super) fn host_by_home(desk: Desk, home: &Path) -> Option<Host> {
    untracked(|| desk.hosts().into_iter().find(|h| h.place().home().as_path() == home))
}

pub(super) fn connected_plugin_hosts(desk: Desk) -> Vec<Host> {
    desk.hosts()
        .into_iter()
        .filter(|h| h.has_host() && h.connected() && h.settings().is_some_and(|s| s.supports_plugins))
        .collect()
}

pub(super) fn target_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if !mp.synced {
        return mp.local_only_home.as_deref().and_then(|h| host_by_home(desk, h));
    }
    if let Some(primary) = untracked(|| desk.primary_connected_host())
        && mp.hosts.iter().any(|h| h.home == *primary.place().home() && h.connected && h.summary.is_some())
    {
        return Some(primary);
    }
    if let Some(installed) = mp.hosts.iter().find(|h| h.connected && h.summary.is_some())
        && let Some(host) = host_by_home(desk, &installed.home)
    {
        return Some(host);
    }
    untracked(|| desk.primary_connected_host())
}

/// The host whose enabled agents and model/effort options populate `agent_model` pickers for `mp`:
/// prefers the configured `schedule_host` (owning `single_host` bridges like Discord/Slack) when
/// connected, falling back to `target_host_for_plugin`.
pub(super) fn agents_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if let Some(owner_id) = mp.schedule_host.as_deref().filter(|id| !id.is_empty())
        && let Some(owner) = mp.hosts.iter().find(|h| h.host_id == owner_id && h.connected)
        && let Some(host) = host_by_home(desk, &owner.home)
    {
        return Some(host);
    }
    target_host_for_plugin(desk, mp)
}

/// The host to send `ReplacePluginWebhook` to: prefers the connected `schedule_host` owning the
/// plugin's webhook relay connection, falling back to `target_host_for_plugin`.
pub(super) fn webhook_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    agents_host_for_plugin(desk, mp)
}

/// Returns the webhook summaries and live relay status from the owning computer (`schedule_host`)
/// when present, falling back to `mp.canonical`.
pub(super) fn webhook_view_for_plugin(mp: &MergedPlugin) -> (Vec<PluginWebhookSummary>, Option<PluginWebhookStatus>) {
    if let Some(owner_id) = mp.schedule_host.as_deref().filter(|id| !id.is_empty())
        && let Some(owner) = mp.hosts.iter().find(|h| h.host_id == owner_id)
        && let Some(summary) = &owner.summary
        && !summary.webhooks.is_empty()
    {
        return (summary.webhooks.clone(), summary.webhook_status.clone());
    }
    (mp.canonical.webhooks.clone(), mp.canonical.webhook_status.clone())
}

pub(super) fn stage_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if !mp.synced {
        return mp.local_only_home.as_deref().and_then(|h| host_by_home(desk, h));
    }
    let current = untracked(|| desk.current());
    if mp.hosts.iter().any(|h| h.home == *current.place().home() && h.connected && h.summary.is_some()) {
        return Some(current);
    }
    target_host_for_plugin(desk, mp)
}

pub(super) fn update_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if !mp.synced {
        return mp.local_only_home.as_deref().and_then(|h| host_by_home(desk, h));
    }
    if let Some(own) = untracked(|| desk.own().filter(|h| h.connected()))
        && mp
            .hosts
            .iter()
            .any(|h| h.home == *own.place().home() && h.summary.as_ref().is_some_and(|s| s.update.is_some()))
    {
        return Some(own);
    }
    if let Some(found) = mp.hosts.iter().find(|h| h.connected && h.summary.as_ref().is_some_and(|s| s.update.is_some()))
    {
        return host_by_home(desk, &found.home);
    }
    target_host_for_plugin(desk, mp)
}

pub(super) fn merged_built_ins(desk: Desk) -> Vec<BuiltInPlugin> {
    let mut map: BTreeMap<String, BuiltInPlugin> = BTreeMap::new();
    for h in desk.hosts() {
        if !h.connected() {
            continue;
        }
        let Some(settings) = h.settings() else { continue };
        for b in settings.built_in_plugins {
            map.entry(b.id.clone()).or_insert(b);
        }
    }
    map.into_values().collect()
}

pub(super) fn merged_plugins(desk: Desk) -> Vec<MergedPlugin> {
    let cfg = desk.shared_config();
    let built_ins = merged_built_ins(desk);
    let primary_home = desk.primary_connected_host().map(|h| h.place().home().clone());
    let snapshots: Vec<HostSnapshot> = desk
        .hosts()
        .into_iter()
        .filter(|h| h.has_host())
        .map(|h| {
            let connected = h.connected();
            let settings = if connected { h.settings() } else { None };
            HostSnapshot {
                home: h.place().home().clone(),
                host_id: settings.as_ref().map(|s| s.host_id.clone()).unwrap_or_default(),
                name: h.computer_name().to_string(),
                is_own: !h.elsewhere(),
                connected,
                supports_plugins: settings.as_ref().is_some_and(|s| s.supports_plugins),
                plugins: settings.as_ref().map(|s| s.plugins.clone()).unwrap_or_default(),
                sync_states: settings.as_ref().map(|s| s.plugin_sync_states.clone()).unwrap_or_default(),
            }
        })
        .collect();
    merge_plugin_snapshots(&cfg, &snapshots, &built_ins, primary_home.as_deref())
}

/// The schedules `mp` keeps, each once however many computers have it.
pub(super) fn kept_schedules(desk: Desk, mp: &MergedPlugin) -> Vec<Schedule> {
    let mut kept: Vec<Schedule> = Vec::new();
    for host in desk.hosts() {
        if !mp.hosts.iter().any(|entry| entry.home == *host.place().home()) {
            continue;
        }
        for one in host.settings().and_then(|settings| settings.schedules).unwrap_or_default() {
            if one.plugin.as_ref().is_some_and(|keeper| keeper.plugin == mp.id)
                && !kept.iter().any(|had| had.id == one.id)
            {
                kept.push(one);
            }
        }
    }
    kept
}

pub(super) fn synced_pinned_dock(desk: Desk) -> Vec<String> {
    if let Some(primary) = desk.primary_connected_host()
        && let Some(settings) = primary.settings()
    {
        return settings.pinned_dock;
    }
    desk.shared_config().pinned_dock.items
}

pub(super) fn write_synced_pinned_dock(desk: Desk, next: &[String]) {
    if let Some(primary) = untracked(|| desk.primary_connected_host()) {
        primary.set("pinned_dock", &next.join(","));
    } else {
        desk.update_shared_config(|cfg| {
            let prev = cfg.pinned_dock.updated_ms;
            cfg.pinned_dock.updated_ms = now_unix_ms().max(prev.saturating_add(1));
            cfg.pinned_dock.items = next.to_vec();
        });
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::PluginIcon;

    use super::*;

    #[test]
    fn toggle_pin_key_enforces_three_item_cap_and_unpins_cleanly() {
        let empty: Vec<String> = Vec::new();
        let one = toggle_pin_key(&empty, "a:1").unwrap();
        assert_eq!(one, vec!["a:1"]);
        let two = toggle_pin_key(&one, "b:2").unwrap();
        let three = toggle_pin_key(&two, "c:3").unwrap();
        assert_eq!(three, vec!["a:1", "b:2", "c:3"]);
        assert!(toggle_pin_key(&three, "d:4").is_none(), "4th pin must be refused");
        let unpinned = toggle_pin_key(&three, "b:2").unwrap();
        assert_eq!(unpinned, vec!["a:1", "c:3"]);
    }

    #[test]
    fn a_stub_is_described_by_the_catalog_only_for_icebows_own_copy() {
        let linear: BuiltInPlugin = serde_json::from_value(serde_json::json!({
            "id": "linear", "name": "Linear", "version": "2.0.0", "description": "Issues", "icon": "board",
        }))
        .unwrap();
        let stub = |source| {
            let (icon, description) = (Some(PluginIcon::Chart), "Not the catalog's".to_owned());
            let synced = SyncedPlugin { updated_ms: 1, source, icon, description, enabled: true, ..Default::default() };
            stub_summary_from_synced("linear", &synced, std::slice::from_ref(&linear))
        };

        let own = stub(Some(SyncedPluginSource::BuiltIn));
        assert!(own.is_built_in());
        assert_eq!((own.name.as_str(), own.version.as_str(), own.icon), ("Linear", "2.0.0", linear.icon));
        assert_eq!(own.description, "Issues");

        let github = SyncedPluginSource::GitHub { repo: "someone/linear".into(), subdir: None };
        for source in [Some(github), Some(SyncedPluginSource::Unknown), None] {
            let other = stub(source.clone());
            assert!(!other.is_built_in(), "{source:?}");
            assert_eq!(other.name, "linear", "{source:?}");
            assert_eq!(other.version, "", "{source:?}");
            assert_eq!(
                (other.icon, other.description.as_str()),
                (PluginIcon::Chart, "Not the catalog's"),
                "its own, as recorded: {source:?}"
            );
        }
    }

    fn sample_summary(id: &str, name: &str, kind: PluginSourceKind) -> PluginSummary {
        PluginSummary {
            id: id.into(),
            name: name.into(),
            version: "0.1.0".into(),
            description: String::new(),
            icon: Default::default(),
            tier: PluginTier::Subprocess,
            built_in: kind == PluginSourceKind::BuiltIn,
            source: PluginSourceInfo { kind, location: String::new() },
            installed_hash: String::new(),
            update: None,
            enabled: true,
            notices_enabled: true,
            running: false,
            sandboxed: true,
            network: None,
            reads_user_files: false,
            records: false,
            waits_for_node: false,
            single_host: false,
            inject: Vec::new(),
            tools: Vec::new(),
            tool_policies: Vec::new(),
            canvases: Vec::new(),
            hooks: Vec::new(),
            interceptors: Vec::new(),
            commands: Vec::new(),
            actions: Vec::new(),
            skills: Vec::new(),
            sources: Vec::new(),
            config_schema: Vec::new(),
            config_values: BTreeMap::new(),
            secrets: Vec::new(),
            schedules: Vec::new(),
            webhooks: Vec::new(),
            webhook_status: None,
            webhook_inbox_version: 0,
            openers: Vec::new(),
            dock: Vec::new(),
            auth: Vec::new(),
            forges: Vec::new(),
            providers: Vec::new(),
            recognizers: Vec::new(),
            trouble: String::new(),
            platforms: Vec::new(),
            local_enabled_override: None,
            scorecard: Default::default(),
        }
    }

    #[test]
    fn merge_plugin_snapshots_stays_quiet_when_healthy_and_surfaces_divergence() {
        let mut cfg = SharedConfig::default();
        cfg.plugins.insert(
            "linear".into(),
            SyncedPlugin {
                updated_ms: 100,
                source: Some(SyncedPluginSource::BuiltIn),
                name: "Linear".into(),
                enabled: true,
                ..Default::default()
            },
        );
        cfg.plugins.insert(
            "removed".into(),
            SyncedPlugin { updated_ms: 200, deleted: true, purged_ms: 200, ..Default::default() },
        );

        let mac = HostSnapshot {
            home: PathBuf::from("/mac"),
            host_id: "host-mac".into(),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            supports_plugins: true,
            plugins: vec![
                sample_summary("linear", "Linear", PluginSourceKind::BuiltIn),
                sample_summary("local", "Local", PluginSourceKind::LocalDir),
            ],
            sync_states: BTreeMap::new(),
        };
        let mut pc = HostSnapshot {
            home: PathBuf::from("/pc"),
            host_id: "host-pc".into(),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            supports_plugins: true,
            plugins: vec![
                sample_summary("linear", "Linear", PluginSourceKind::BuiltIn),
                sample_summary("removed", "Removed", PluginSourceKind::BuiltIn),
            ],
            sync_states: BTreeMap::new(),
        };

        // Healthy fleet: no divergence note on `linear`, tombstoned `removed` hidden, `local` labeled.
        let merged = merge_plugin_snapshots(&cfg, &[mac.clone(), pc.clone()], &[], Some(Path::new("/mac")));
        assert_eq!(merged.len(), 2);
        let linear = merged.iter().find(|m| m.id == "linear").unwrap();
        assert_eq!(linear.divergence_note, "");
        assert!(!linear.any_error);
        let local = merged.iter().find(|m| m.id == "local").unwrap();
        assert!(!local.synced);
        assert_eq!(local.divergence_note, "Only on This Mac");

        // Offline PC: `Waiting for ROCKYPC`.
        pc.connected = false;
        let merged = merge_plugin_snapshots(&cfg, &[mac.clone(), pc.clone()], &[], Some(Path::new("/mac")));
        assert_eq!(merged.iter().find(|m| m.id == "linear").unwrap().divergence_note, "Waiting for ROCKYPC");

        // Online PC missing `linear` and installing: `Syncing to ROCKYPC…`.
        pc.connected = true;
        pc.plugins.clear();
        pc.sync_states.insert("linear".into(), PluginSyncState::Installing);
        let merged = merge_plugin_snapshots(&cfg, &[mac.clone(), pc.clone()], &[], Some(Path::new("/mac")));
        assert_eq!(merged.iter().find(|m| m.id == "linear").unwrap().divergence_note, "Syncing to ROCKYPC\u{2026}");

        // Hash mismatch on PC: `Issue on ROCKYPC`.
        pc.sync_states.insert("linear".into(), PluginSyncState::HashMismatch);
        let merged = merge_plugin_snapshots(&cfg, &[mac.clone(), pc.clone()], &[], Some(Path::new("/mac")));
        let linear = merged.iter().find(|m| m.id == "linear").unwrap();
        assert!(linear.any_error);
        assert_eq!(linear.divergence_note, "Issue on ROCKYPC");

        // UnsupportedPlatform on PC stays quiet (no error, no divergence note).
        pc.sync_states.insert("linear".into(), PluginSyncState::UnsupportedPlatform);
        let merged = merge_plugin_snapshots(&cfg, &[mac.clone(), pc.clone()], &[], Some(Path::new("/mac")));
        let linear = merged.iter().find(|m| m.id == "linear").unwrap();
        assert!(!linear.any_error);
        assert_eq!(linear.divergence_note, "");
        assert_eq!(format_platforms_label(&["macos".into()]), Some("macOS only".into()));

        // IdConflict on PC is shown quietly (not an error) and keeps the local copy visible.
        pc.sync_states.insert("linear".into(), PluginSyncState::IdConflict);
        let merged = merge_plugin_snapshots(&cfg, &[mac, pc], &[], Some(Path::new("/mac")));
        let linear = merged.iter().find(|m| m.id == "linear").unwrap();
        assert!(!linear.any_error);
        assert_eq!(linear.divergence_note, "Local conflict on ROCKYPC");
    }

    #[test]
    fn built_in_platforms_come_from_the_catalog_and_not_an_outdated_record() {
        let entry = |source| SyncedPlugin {
            updated_ms: 100,
            source: Some(source),
            platforms: vec!["macos".into()],
            enabled: true,
            ..Default::default()
        };
        let catalog = [BuiltInPlugin {
            id: "tv-remote".into(),
            name: "TV Remote".into(),
            version: "0.1.0".into(),
            description: String::new(),
            icon: Default::default(),
            tier: PluginTier::Declarative,
            commands: Vec::new(),
            skills: Vec::new(),
            sources: Vec::new(),
            canvases: Vec::new(),
            tools: Vec::new(),
            schedules: Vec::new(),
            secrets: Vec::new(),
            connectors: Vec::new(),
            platforms: vec!["macos".into(), "windows".into()],
        }];
        let platforms_of = |source| {
            let mut cfg = SharedConfig::default();
            cfg.plugins.insert("tv-remote".into(), entry(source));
            merge_plugin_snapshots(&cfg, &[], &catalog, None).remove(0).platforms
        };

        assert_eq!(platforms_of(SyncedPluginSource::BuiltIn), ["macos", "windows"]);
        // Another plugin that took the same id keeps the platforms it was shared with.
        let github = SyncedPluginSource::GitHub { repo: "someone/tv-remote".into(), subdir: None };
        assert_eq!(platforms_of(github), ["macos"]);
    }

    #[test]
    fn host_status_text_omits_sandboxed_label() {
        let mut summary = sample_summary("linear", "Linear", PluginSourceKind::BuiltIn);
        summary.sandboxed = true;
        let mut entry = HostPluginEntry {
            home: PathBuf::from("/mac"),
            host_id: "host-mac".into(),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            summary: Some(summary.clone()),
            sync_state: None,
            missing_secret: false,
        };
        assert_eq!(host_status_text(&entry, &[]), "Installed");

        summary.running = true;
        entry.summary = Some(summary.clone());
        assert_eq!(host_status_text(&entry, &[]), "Running");

        summary.scorecard.calls_ok = 3;
        summary.scorecard.p50_latency_ms = 14;
        entry.summary = Some(summary);
        assert_eq!(host_status_text(&entry, &[]), "Running", "how fast its calls are is not a state");
    }

    #[test]
    fn a_setting_each_computer_keeps_is_listed_once_for_each_that_can_change_it() {
        let field = |key: &str, per_computer| PluginConfigField {
            key: key.into(),
            label: key.into(),
            description: String::new(),
            kind: Default::default(),
            default_value: Value::Null,
            options: Vec::new(),
            per_computer,
        };
        let snapshot = |name: &str, tunnel: &str| {
            let mut plugin = sample_summary("ota", "OTA", PluginSourceKind::BuiltIn);
            plugin.config_schema = vec![field("tunnel", true), field("ttl", false)];
            plugin.config_values = BTreeMap::from([("tunnel".into(), tunnel.into()), ("ttl".into(), "30".into())]);
            HostSnapshot {
                home: PathBuf::from("/").join(name),
                host_id: name.into(),
                name: name.into(),
                is_own: false,
                connected: true,
                supports_plugins: true,
                plugins: vec![plugin],
                sync_states: BTreeMap::new(),
            }
        };
        let mut cfg = SharedConfig::default();
        let synced = SyncedPlugin {
            updated_ms: 1,
            source: Some(SyncedPluginSource::BuiltIn),
            enabled: true,
            ..Default::default()
        };
        cfg.plugins.insert("ota".into(), synced);
        let listed = |snapshots: &[HostSnapshot]| -> Vec<(String, Value, Option<String>)> {
            let merged = merge_plugin_snapshots(&cfg, snapshots, &[], None);
            config_rows(&merged[0]).into_iter().map(|row| (row.key(), row.value, row.computer)).collect()
        };

        let (mac, mut pc) = (snapshot("Mac", "mac-ota"), snapshot("PC", "pc-ota"));
        let ttl = ("ttl".to_owned(), Value::from("30"), None);
        let on_mac =
            |computer: Option<&str>| ("tunnel@/Mac".to_owned(), Value::from("mac-ota"), computer.map(str::to_owned));
        assert_eq!(listed(std::slice::from_ref(&mac)), [ttl.clone(), on_mac(None)]);
        let on_pc = ("tunnel@/PC".to_owned(), Value::from("pc-ota"), Some("PC".to_owned()));
        assert_eq!(listed(&[mac.clone(), pc.clone()]), [ttl.clone(), on_mac(Some("Mac")), on_pc]);

        // One that is away cannot be changed, and the other still says which it is.
        pc.connected = false;
        assert_eq!(listed(&[mac, pc]), [ttl, on_mac(Some("Mac"))]);
    }

    #[test]
    fn names_only_the_computers_where_something_holds_of_a_plugin() {
        let entry = |name: &str, reads_user_files: bool| {
            let mut summary = sample_summary("git", "Git", PluginSourceKind::LocalDir);
            summary.reads_user_files = reads_user_files;
            HostPluginEntry {
                home: PathBuf::from("/").join(name),
                host_id: name.into(),
                name: name.into(),
                is_own: false,
                connected: true,
                summary: Some(summary),
                sync_state: None,
                missing_secret: false,
            }
        };
        let mut missing = entry("Old PC", true);
        missing.summary = None;
        let hosts = [entry("This Mac", false), entry("Work PC", true), missing];
        assert_eq!(hosts_where(&hosts, |plugin| plugin.reads_user_files), "Work PC");
        assert_eq!(hosts_where(&hosts[..1], |plugin| plugin.reads_user_files), "");
    }
}
