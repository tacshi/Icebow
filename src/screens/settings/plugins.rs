//! Settings → Plugins: unified, synced plugin catalog across paired computers, with per-computer
//! runtime health, Stage shortcuts, config fields, and Keychain-backed secrets relayed in memory
//! over encrypted `icebow/2`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::SystemTime,
};

use icebow_proto::{
    BuiltInPlugin, Call, CanvasScope, MAX_PINNED_DOCK_ITEMS, PluginConfigField, PluginConfigKind, PluginDockItem,
    PluginScheduleSummary, PluginSecretStatus, PluginSourceInfo, PluginSourceKind, PluginSummary, PluginSyncState,
    PluginTier, SharedConfig, SyncedPlugin, SyncedPluginSource,
};
use nsh_base::{input, theme};
use nsh_core::{color::rgb, file_dialog::OpenDialog, prelude::*};
use serde_json::Value;

use super::{
    sync::{self, primary_connected_host},
    workspace::{Open, offline_sync_note},
};
use crate::{
    desk::Desk,
    host::Host,
    stage::SurfaceId,
    ui::{
        Corner, Ink, NavFocusable, Pick, PickStyle, STRONG, SegmentedStyle, Size, Type, Variant, button, corner,
        fingers, group_of, ink, label, note, pick, plugin_install_bar, plugin_scorecard_strip, plugin_secret_field,
        plugin_source_card, plugin_update_box, pressable, quiet_kept_field, row_button, rule, segmented, setting,
        spaced, toggle,
    },
};

const ADD_MCP: &str = "mcp";
const ADD_FOLDER: &str = "folder";

/// Computes the next `pinned_dock` list after toggling `key`, returning `None` when `key` is not
/// pinned and `MAX_PINNED_DOCK_ITEMS` are already pinned.
fn toggle_pin_key(current: &[String], key: &str) -> Option<Vec<String>> {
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

const STARTERS: &[(&str, &str)] = &[
    (
        "@linear: issue lookup",
        "Create an Icebow plugin (`icebow-plugin.json`) that adds a `@linear:` live context source so I can reference \
         Linear issues inline, stores `LINEAR_API_KEY` in the host Keychain, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "Deploy Stage canvas",
        "Create an Icebow plugin (`icebow-plugin.json`) with an interactive offline Right Stage Canvas dashboard showing \
         git branch/deploy status and quick actions, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "Morning CI schedule",
        "Create an Icebow plugin (`icebow-plugin.json`) with a durable morning schedule that checks open PR CI health \
         and posts a summary card when checks fail, tests it, and proposes it with `propose_plugin`.",
    ),
    (
        "/release-notes",
        "Create a declarative Icebow plugin (`icebow-plugin.json`) that adds a `/release-notes` spell command summarizing \
         commits since the latest tag into clean user-facing notes, and proposes it with `propose_plugin`.",
    ),
];

const DEFAULT_CREATOR_PROMPT: &str = "Help me create an Icebow host plugin (`icebow-plugin.json`). Ask what `/spells`, \
    `@prefix:` context chips, Right Stage Canvas, MCP bridge, or background schedule I want, scaffold and test it, \
    and install it via `propose_plugin`.";

/// Converts a human plugin name or command into a valid `1..=40` char Icebow plugin id (`[a-z][a-z0-9_-]*`).
pub(crate) fn slugify_plugin_id(name: &str, command: &[String]) -> String {
    let seed = if !name.trim().is_empty() {
        name.trim()
    } else {
        command
            .iter()
            .rev()
            .find(|tok| !tok.starts_with('-'))
            .map_or("mcp-plugin", String::as_str)
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("mcp-plugin")
    };
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in seed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == ' ' || ch == '.' || ch == '@') && !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 40 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        return "mcp-plugin".to_owned();
    }
    if !out.as_bytes()[0].is_ascii_lowercase() {
        out = format!("p-{out}");
        out.truncate(40);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

/// Splits a command line string into argv tokens, honoring single and double quotes.
pub(crate) fn split_command_line(raw: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch == '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn built_in_capability_pills(p: &BuiltInPlugin) -> Vec<AnyElement> {
    let mut pills: Vec<AnyElement> = Vec::new();
    for prefix in &p.sources {
        pills.push(capability_badge(format!("@{prefix}:"), Some(0x16A34A)).into_element());
    }
    for cmd in &p.commands {
        pills.push(capability_badge(format!("/{cmd}"), Some(0x3B82F6)).into_element());
    }
    for canvas in &p.canvases {
        pills.push(capability_badge(format!("Stage: {canvas}"), Some(0xD97706)).into_element());
    }
    if !p.tools.is_empty() {
        let unit = if p.tools.len() == 1 { "tool" } else { "tools" };
        pills.push(capability_badge(format!("{} {unit}", p.tools.len()), Some(0x8B5CF6)).into_element());
    }
    if !p.skills.is_empty() {
        let unit = if p.skills.len() == 1 { "skill" } else { "skills" };
        pills.push(capability_badge(format!("{} {unit}", p.skills.len()), Some(0x0D9488)).into_element());
    }
    if !p.schedules.is_empty() {
        let unit = if p.schedules.len() == 1 { "schedule" } else { "schedules" };
        pills.push(capability_badge(format!("{} {unit}", p.schedules.len()), None).into_element());
    }
    if !p.secrets.is_empty() {
        pills.push(capability_badge("Needs a secret".to_owned(), None).into_element());
    }
    if let Some(plat_label) = format_platforms_label(&p.platforms) {
        pills.push(capability_badge(plat_label, None).into_element());
    }
    pills
}

fn format_platforms_label(platforms: &[String]) -> Option<String> {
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
    Some(format!("{} only", names.join(" / ")))
}

fn capability_badge(text_str: String, hex: Option<u32>) -> View {
    let shared = SharedString::from(text_str);
    let base = view().px_2().py_0p5().rounded(|| corner(Corner::Small));
    match hex {
        Some(c) => base
            .bg(move || rgb(c).opacity(0.13))
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(move || rgb(c))),
        None => base
            .bg(|| theme().muted)
            .child(label(shared, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground)),
    }
}

fn mcp_text_field(
    value: Signal<String>,
    placeholder: &'static str,
    a11y: &'static str,
    code_font: bool,
) -> impl IntoElement {
    let size = if fingers() { 16.0 } else { 13.5 };
    input()
        .value(move || value.get())
        .on_change(move |t: &str| value.set(t.to_owned()))
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder(placeholder)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(a11y)
        .w_full()
        .min_w_0()
        .h(px(34.0))
        .px_2p5()
        .text_size(px(size))
        .style_when(move || code_font, |s| s.font_family("ui-monospace"))
        .rounded(|| corner(Corner::Small))
        .bg(|| theme().muted.opacity(0.55))
}

fn is_portable_kind(kind: PluginSourceKind) -> bool {
    matches!(
        kind,
        PluginSourceKind::BuiltIn
            | PluginSourceKind::GitHub
            | PluginSourceKind::RemoteUrl
            | PluginSourceKind::Mcp
            | PluginSourceKind::Custom
    )
}

fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |d| (d.as_millis() as u64).max(1))
}

#[derive(Debug, Clone)]
struct HostSnapshot {
    home: PathBuf,
    host_id: String,
    name: String,
    is_own: bool,
    connected: bool,
    supports_plugins: bool,
    plugins: Vec<PluginSummary>,
    sync_states: BTreeMap<String, PluginSyncState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct HostPluginEntry {
    home: PathBuf,
    host_id: String,
    name: String,
    is_own: bool,
    connected: bool,
    summary: Option<PluginSummary>,
    sync_state: Option<PluginSyncState>,
    missing_secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MergedPlugin {
    /// Stable list key (`id` for synced plugins, `id@home` for local-only plugins).
    key: String,
    id: String,
    canonical: PluginSummary,
    fleet_enabled: bool,
    platforms: Vec<String>,
    schedule_host: Option<String>,
    synced: bool,
    local_only_host: Option<String>,
    local_only_home: Option<PathBuf>,
    any_installed: bool,
    any_installing: bool,
    any_secret_syncing: bool,
    any_error: bool,
    divergence_note: String,
    hosts: Vec<HostPluginEntry>,
}

fn stub_summary_from_synced(id: &str, synced: &SyncedPlugin, built_ins: &[BuiltInPlugin]) -> PluginSummary {
    let builtin = built_ins.iter().find(|b| b.id == id);
    let (source_kind, location, tier, built_in) = match synced.source.as_ref() {
        Some(SyncedPluginSource::BuiltIn) => (
            PluginSourceKind::BuiltIn,
            String::new(),
            builtin.map_or(PluginTier::Unknown, |b| b.tier),
            true,
        ),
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
        Some(SyncedPluginSource::Bundle { .. }) => (PluginSourceKind::Custom, String::new(), PluginTier::Unknown, false),
        Some(SyncedPluginSource::Unknown) | None => (PluginSourceKind::Unknown, String::new(), PluginTier::Unknown, false),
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
        description: builtin.map_or_else(String::new, |b| b.description.clone()),
        tier,
        built_in,
        source: PluginSourceInfo { kind: source_kind, location },
        installed_hash: synced.installed_hash.clone(),
        update: None,
        enabled: synced.enabled,
        running: false,
        sandboxed: false,
        inject: Vec::new(),
        tools: Vec::new(),
        canvases: Vec::new(),
        hooks: Vec::new(),
        interceptors: Vec::new(),
        commands: Vec::new(),
        skills: Vec::new(),
        sources: Vec::new(),
        config_schema: Vec::new(),
        config_values: synced.config.iter().map(|(k, v)| (k.clone(), v.value.clone())).collect(),
        secrets: Vec::new(),
        schedules: Vec::new(),
        openers: Vec::new(),
        dock: Vec::new(),
        auth: Vec::new(),
        providers: Vec::new(),
        trouble: String::new(),
        platforms: synced.platforms.clone(),
        local_enabled_override: None,
        scorecard: Default::default(),
    }
}

fn format_host_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [a, b] => format!("{a} and {b}"),
        [first, rest @ ..] => format!("{first} and {} others", rest.len()),
    }
}

fn host_has_error(entry: &HostPluginEntry) -> bool {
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

fn host_status_text(entry: &HostPluginEntry, platforms: &[String]) -> String {
    if !entry.connected {
        return "Offline".to_owned();
    }
    if let Some(ref state) = entry.sync_state {
        match state {
            PluginSyncState::Installing => return "Installing\u{2026}".to_owned(),
            PluginSyncState::WaitingForSource => return "Waiting for source computer\u{2026}".to_owned(),
            PluginSyncState::UnsupportedPlatform => {
                return format_platforms_label(platforms).unwrap_or_else(|| "Not available on this OS".to_owned());
            }
            PluginSyncState::IdConflict => return "Different local plugin with same ID".to_owned(),
            PluginSyncState::HashMismatch => return "Hash mismatch \u{2014} check update".to_owned(),
            PluginSyncState::Unsupported => return "Requires newer Icebow".to_owned(),
            PluginSyncState::Failed { message } if !message.is_empty() => return format!("Sync failed: {message}"),
            PluginSyncState::Failed { .. } => return "Sync failed".to_owned(),
            PluginSyncState::Unknown => return "Syncing\u{2026}".to_owned(),
        }
    }
    let Some(ref s) = entry.summary else {
        return "Waiting to sync\u{2026}".to_owned();
    };
    if entry.missing_secret {
        return "Syncing secret\u{2026}".to_owned();
    }
    if !s.enabled {
        return if s.local_enabled_override == Some(false) {
            "Off on this computer".to_owned()
        } else {
            "Disabled".to_owned()
        };
    }
    if s.scorecard.breaker_open {
        return "Stopped after errors".to_owned();
    }
    if !s.trouble.is_empty() {
        return "Error".to_owned();
    }
    let tier = match s.tier {
        PluginTier::Declarative => "Ready",
        PluginTier::Subprocess | PluginTier::Mcp if s.sandboxed => "Sandboxed",
        PluginTier::Subprocess | PluginTier::Mcp => "Installed",
        PluginTier::Unknown => "Ready",
    };
    let base = if s.scorecard.calls_ok > 0 {
        format!("{tier} \u{00b7} {}ms", s.scorecard.p50_latency_ms)
    } else if s.running {
        format!("Running \u{00b7} {tier}")
    } else {
        tier.to_owned()
    };
    if s.local_enabled_override == Some(true) { format!("{base} \u{00b7} On locally") } else { base }
}

fn merge_plugin_snapshots(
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
                    divergence_note: format!("Only on {}", snap.name),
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
                (Some(s), Some(m)) if snap.connected => m.secrets.iter().any(|(k, sm)| {
                    sm.configured
                        && sm.secret_version > 0
                        && s.secrets.iter().any(|ls| ls.key == *k && ls.secret_version < sm.secret_version)
                }),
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
            format!("Issue on {}", format_host_list(&error_names))
        } else if !installing_names.is_empty() {
            if multi {
                format!("Syncing to {}\u{2026}", format_host_list(&installing_names))
            } else {
                "Installing\u{2026}".to_owned()
            }
        } else if !secret_names.is_empty() {
            if multi {
                format!("Syncing secret to {}\u{2026}", format_host_list(&secret_names))
            } else {
                "Syncing secret\u{2026}".to_owned()
            }
        } else if !conflict_names.is_empty() && multi {
            format!("Local conflict on {}", format_host_list(&conflict_names))
        } else if !offline_names.is_empty() && multi {
            format!("Waiting for {}", format_host_list(&offline_names))
        } else {
            String::new()
        };

        let fleet_enabled = meta.map_or(canonical.enabled, |m| m.enabled);
        let platforms = meta
            .map(|m| m.platforms.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| canonical.platforms.clone());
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

fn host_by_home(desk: Desk, home: &Path) -> Option<Host> {
    untracked(|| desk.hosts().into_iter().find(|h| h.place().home().as_path() == home))
}

fn connected_plugin_hosts(desk: Desk) -> Vec<Host> {
    desk.hosts()
        .into_iter()
        .filter(|h| h.has_host() && h.connected() && h.settings().is_some_and(|s| s.supports_plugins))
        .collect()
}

fn target_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if !mp.synced {
        return mp.local_only_home.as_deref().and_then(|h| host_by_home(desk, h));
    }
    if let Some(primary) = untracked(|| primary_connected_host(desk))
        && mp.hosts.iter().any(|h| h.home == *primary.place().home() && h.connected && h.summary.is_some())
    {
        return Some(primary);
    }
    if let Some(installed) = mp.hosts.iter().find(|h| h.connected && h.summary.is_some())
        && let Some(host) = host_by_home(desk, &installed.home)
    {
        return Some(host);
    }
    untracked(|| primary_connected_host(desk))
}

fn stage_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if !mp.synced {
        return mp.local_only_home.as_deref().and_then(|h| host_by_home(desk, h));
    }
    let current = untracked(|| desk.current());
    if mp.hosts.iter().any(|h| h.home == *current.place().home() && h.connected && h.summary.is_some()) {
        return Some(current);
    }
    target_host_for_plugin(desk, mp)
}

fn update_host_for_plugin(desk: Desk, mp: &MergedPlugin) -> Option<Host> {
    if !mp.synced {
        return mp.local_only_home.as_deref().and_then(|h| host_by_home(desk, h));
    }
    if let Some(own) = untracked(|| desk.own().filter(|h| h.connected()))
        && mp.hosts.iter().any(|h| {
            h.home == *own.place().home() && h.summary.as_ref().is_some_and(|s| s.update.is_some())
        })
    {
        return Some(own);
    }
    if let Some(found) = mp.hosts.iter().find(|h| h.connected && h.summary.as_ref().is_some_and(|s| s.update.is_some())) {
        return host_by_home(desk, &found.home);
    }
    target_host_for_plugin(desk, mp)
}

fn merged_built_ins(desk: Desk) -> Vec<BuiltInPlugin> {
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

fn merged_plugins(desk: Desk) -> Vec<MergedPlugin> {
    let cfg = desk.shared_config();
    let built_ins = merged_built_ins(desk);
    let primary_home = primary_connected_host(desk).map(|h| h.place().home().clone());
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

fn synced_pinned_dock(desk: Desk) -> Vec<String> {
    if let Some(primary) = primary_connected_host(desk)
        && let Some(settings) = primary.settings()
    {
        return settings.pinned_dock;
    }
    desk.shared_config().pinned_dock.items
}

fn write_synced_pinned_dock(desk: Desk, next: &[String]) {
    if let Some(primary) = untracked(|| primary_connected_host(desk)) {
        primary.set("pinned_dock", &next.join(","));
    } else {
        desk.update_shared_config(|cfg| {
            let prev = cfg.pinned_dock.updated_ms;
            cfg.pinned_dock.updated_ms = now_unix_ms().max(prev.saturating_add(1));
            cfg.pinned_dock.items = next.to_vec();
        });
    }
}

pub(super) fn page(desk: Desk, open: Open) -> impl IntoElement {
    sync::look_all_settings(desk);
    let any_supported = move || {
        desk.hosts().iter().any(|h| h.connected() && h.settings().is_some_and(|s| s.supports_plugins))
            || desk.shared_config().plugins.values().any(|p| !p.deleted)
    };
    let status_note = move || {
        let hosts = desk.hosts();
        let any_loaded = hosts.iter().any(|h| h.connected() && h.settings().is_some());
        if any_loaded {
            SharedString::from("Icebow on your connected computers is too old for plugins. Update it there.")
        } else {
            SharedString::from("Asking your computers about their plugins\u{2026}")
        }
    };
    view()
        .child(offline_sync_note(desk))
        .child(when(move || !any_supported(), move || note(status_note)))
        .child(when(any_supported, move || plugins_body(desk, open)))
}

fn remove_plugin_button(
    plugin_id: &str,
    expanded: Signal<Option<String>>,
    on_remove: impl Fn(String) + 'static,
) -> impl IntoElement {
    let pid_remove = stored(plugin_id.to_owned());
    let on_remove = Rc::new(on_remove);
    let on_remove_nav = Rc::clone(&on_remove);
    row_button("Remove", true)
        .test_id(&format!("settings-plugin-remove-{plugin_id}"))
        .on_press(move || {
            // Read the owner-scoped `Stored` id BEFORE collapsing `expanded`, because setting
            // `expanded` to `None` immediately disposes the `when(is_open, ...)` owner that owns it.
            let plugin = pid_remove.get();
            expanded.set(None);
            on_remove(plugin);
        })
        .nav_focus_in_trap(2, 180, false, move || {
            let plugin = pid_remove.get();
            expanded.set(None);
            on_remove_nav(plugin);
            true
        })
}

fn plugins_body(desk: Desk, open: Open) -> impl IntoElement {
    let plugins = move || merged_plugins(desk);
    let built_ins = move || merged_built_ins(desk);
    let expanded: Signal<Option<String>> = signal(None);
    let installing: Signal<Option<String>> = signal(None);
    let checking_updates = signal(false);
    let previewing_update: Signal<Option<String>> = signal(None);
    let applying_update: Signal<Option<String>> = signal(None);
    let add_mode: Signal<&'static str> = signal(ADD_MCP);
    let install_path = signal(String::new());
    let mcp_name = signal(String::new());
    let mcp_command = signal(String::new());
    let mcp_secret = signal(String::new());

    effect(move || {
        let installed = plugins();
        let failed = desk.trouble().is_some();
        if let Some(pending) = installing.get_untracked()
            && (failed || installed.iter().any(|p| p.id == pending))
        {
            installing.set(None);
        }
        if checking_updates.get_untracked() {
            checking_updates.set(false);
        }
        if let Some(pid) = applying_update.get_untracked()
            && (failed || installed.iter().find(|p| p.id == pid).is_some_and(|p| p.canonical.update.is_none()))
        {
            applying_update.set(None);
        }
    });

    effect(move || {
        let preview_pid = desk.hosts().into_iter().find_map(|h| h.plugin_update_preview().map(|p| p.plugin));
        let failed = desk.trouble().is_some();
        if let Some(pid) = previewing_update.get_untracked()
            && (failed || preview_pid.as_deref() == Some(pid.as_str()))
        {
            previewing_update.set(None);
        }
    });

    let start_creator_chat = move |prompt: &'static str| {
        let Some(host) = untracked(|| primary_connected_host(desk)) else { return };
        batch(|| {
            host.close_session();
            desk.show(&host);
        });
        desk.drafts().draft().set(prompt.to_owned());
        open.set(None);
    };

    // Build one with an agent
    let starter_chips: Vec<AnyElement> = STARTERS
        .iter()
        .copied()
        .enumerate()
        .map(|(idx, (caption, prompt))| {
            button(Variant::Soft, Size::Xs, caption)
                .on_press(move || start_creator_chat(prompt))
                .nav_focus_in_trap(2, (70 + idx * 5) as u16, false, move || {
                    start_creator_chat(prompt);
                    true
                })
                .into_element()
        })
        .collect();

    let creator_card = view()
        .mb_6()
        .p_4()
        .gap_3()
        .rounded(|| corner(Corner::Large))
        .border_1()
        .border_color(|| theme().border.opacity(0.65))
        .bg(|| theme().muted.opacity(0.28))
        .test_id("plugins-creator-card")
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(200.0))
                        .gap_1()
                        .child(label("Create a plugin with an agent", Type::Body).font_weight(STRONG))
                        .child(note(
                            "Say what you want. The agent builds it, tests it, and asks you before installing.",
                        )),
                )
                .child(
                    button(Variant::Primary, Size::Sm, "New plugin chat")
                        .test_id("plugins-new-chat")
                        .on_press(move || start_creator_chat(DEFAULT_CREATOR_PROMPT))
                        .nav_focus_ring_in_trap_when(
                            2,
                            60,
                            false,
                            || true,
                            move || {
                                start_creator_chat(DEFAULT_CREATOR_PROMPT);
                                true
                            },
                        ),
                ),
        )
        .child(view().flex_row().flex_wrap().gap_1p5().children(starter_chips));

    // Add an existing MCP server, local folder, or remote GitHub/HTTPS plugin
    let install_section = dynamic(move || {
        let Some(own_host) = desk.own().filter(|h| h.connected()) else {
            return view()
                .mb_6()
                .gap_2()
                .child(label("Add an existing plugin", Type::Step).font_weight(STRONG))
                .child(note(
                    "Add MCP servers, folders, and secrets from a paired computer \u{2014} they sync to your other \
                     computers automatically.",
                ))
                .into_element();
        };

        let submit_source = move || {
            let raw = install_path.get_untracked().trim().to_owned();
            if raw.is_empty() {
                return;
            }
            install_path.set(String::new());
            own_host.command(Call::AddPlugin { path: raw });
        };

        let submit_mcp = move || {
            let command = split_command_line(&mcp_command.get_untracked());
            if command.is_empty() {
                return;
            }
            let raw_name = mcp_name.get_untracked().trim().to_owned();
            let id = slugify_plugin_id(&raw_name, &command);
            let name = (!raw_name.is_empty()).then_some(raw_name);
            let mut secret_env = BTreeMap::new();
            let raw_sec = mcp_secret.get_untracked().trim().to_owned();
            if !raw_sec.is_empty() {
                secret_env.insert(raw_sec.clone(), raw_sec.to_ascii_lowercase());
            }
            mcp_name.set(String::new());
            mcp_command.set(String::new());
            mcp_secret.set(String::new());
            own_host.command(Call::AddMcpPlugin { id, name, command, env: BTreeMap::new(), secret_env });
        };

        let switcher = segmented(
            "Add plugin source",
            SegmentedStyle::Standard,
            vec![(ADD_MCP, None, "MCP server"), (ADD_FOLDER, None, "Folder or URL")],
            move || add_mode.get(),
            move |next| add_mode.set(next),
        );

        let mcp_box = when(
            move || add_mode.get() == ADD_MCP,
            move || {
                view()
                    .gap_2()
                    .p_3()
                    .rounded(|| corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .bg(|| theme().card)
                    .test_id("plugins-mcp-form")
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(view().w(px(140.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_name,
                                "Name (e.g. Sentry)",
                                "MCP plugin name",
                                false,
                            )))
                            .child(view().min_w(px(210.0)).flex_grow(2.0).child(mcp_text_field(
                                mcp_command,
                                "npx -y @sentry/mcp-server",
                                "MCP server command",
                                true,
                            )))
                            .child(view().w(px(148.0)).flex_grow(1.0).child(mcp_text_field(
                                mcp_secret,
                                "Secret ENV key",
                                "Optional secret environment variable",
                                true,
                            )))
                            .child(
                                button(Variant::Soft, Size::Md, "Add")
                                    .test_id("plugins-add-mcp")
                                    .disabled(move || mcp_command.with(|s| s.trim().is_empty()))
                                    .on_press(submit_mcp)
                                    .nav_focus_in_trap_when(
                                        2,
                                        115,
                                        false,
                                        move || !mcp_command.with(|s| s.trim().is_empty()),
                                        move || {
                                            submit_mcp();
                                            true
                                        },
                                    ),
                            ),
                    )
                    .child(note(
                        "Runs sandboxed and syncs to your other computers. Secrets stay in each computer's Keychain.",
                    ))
            },
        );

        let folder_box = when(
            move || add_mode.get() == ADD_FOLDER,
            move || {
                let browse_clone: Option<Box<dyn Fn()>> = is_desktop().then(|| {
                    Box::new(move || {
                        spawn(async move {
                            let dialog = OpenDialog::folders().title("Select plugin folder").button_label("Select");
                            if let Ok(Some(mut folders)) = pick_paths(dialog).await
                                && let Some(chosen) = folders.pop()
                            {
                                install_path.set(chosen.to_string_lossy().into_owned());
                            }
                        });
                    }) as Box<dyn Fn()>
                });
                plugin_source_card()
                    .child(plugin_install_bar(
                        install_path,
                        "/path/to/plugin, github:owner/repo, or https://.../release.json",
                        submit_source,
                        browse_clone,
                    ))
                    .child(note(
                        "Local folders stay on this computer. GitHub and URL plugins sync across computers.",
                    ))
            },
        );

        view()
            .mb_6()
            .gap_2p5()
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(label("Add an existing plugin", Type::Step).font_weight(STRONG))
                    .child(switcher),
            )
            .child(mcp_box)
            .child(folder_box)
            .into_element()
    });

    // Installed plugins list with capability pills and Stage quick-open
    let render_plugin = move |item: ReadSignal<MergedPlugin>, _| {
        let (id, row_key) = item.with_untracked(|m| (m.id.clone(), m.key.clone()));
        let id_stored = stored(id.clone());
        let key_stored = stored(row_key);
        let is_open = move || expanded.with(|cur| cur.as_deref() == Some(key_stored.get().as_str()));
        let toggle_open = move || {
            let rk = key_stored.get();
            expanded.update(|cur| {
                if cur.as_deref() == Some(rk.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(rk);
                }
            });
        };

        let title = move || {
            item.with(|m| {
                if m.canonical.version.is_empty() {
                    SharedString::from(m.canonical.name.clone())
                } else {
                    SharedString::from(format!("{} \u{00b7} v{}", m.canonical.name, m.canonical.version))
                }
            })
        };
        let summary = move || {
            item.with(|m| {
                let p = &m.canonical;
                let tier = match p.tier {
                    PluginTier::Declarative => "No code",
                    PluginTier::Subprocess if p.sandboxed => "Sandboxed",
                    PluginTier::Subprocess => "Runs a program",
                    PluginTier::Mcp if p.sandboxed => "MCP server \u{00b7} Sandboxed",
                    PluginTier::Mcp => "MCP server",
                    PluginTier::Unknown => "Plugin",
                };
                let origin = if p.built_in { "Built-in \u{00b7} " } else { "" };
                let state = if !m.any_installed && m.any_installing {
                    "Installing\u{2026}"
                } else if !p.enabled {
                    return SharedString::from(format!("{origin}{tier}"));
                } else if m.any_error && m.hosts.len() <= 1 {
                    if p.scorecard.breaker_open { "Stopped after errors" } else { "Error" }
                } else if p.scorecard.calls_ok > 0 {
                    return SharedString::from(format!("{origin}{tier} \u{00b7} {}ms", p.scorecard.p50_latency_ms));
                } else if p.running {
                    "Running"
                } else {
                    return SharedString::from(format!("{origin}{tier}"));
                };
                SharedString::from(format!("{origin}{tier} \u{00b7} {state}"))
            })
        };

        let dot_color = move || {
            item.with(|m| {
                if m.any_error {
                    theme().destructive
                } else if !m.any_installed || m.any_installing || m.any_secret_syncing {
                    ink(Ink::Attention)
                } else if !m.fleet_enabled {
                    theme().muted_foreground.opacity(0.45)
                } else {
                    ink(Ink::Live)
                }
            })
        };

        let badges = dynamic(move || {
            let m = item.get();
            let p = &m.canonical;
            let mut pills: Vec<AnyElement> = Vec::new();
            if let Some(ref host_name) = m.local_only_host {
                pills.push(capability_badge(format!("Only on {host_name}"), None).into_element());
            } else if !m.divergence_note.is_empty() {
                let tint = if m.any_error { Some(0xDC2626) } else if m.any_installing || m.any_secret_syncing { Some(0xD97706) } else { None };
                pills.push(capability_badge(m.divergence_note.clone(), tint).into_element());
            }
            if let Some(plat_label) = format_platforms_label(&m.platforms) {
                pills.push(capability_badge(plat_label, None).into_element());
            }
            if p.enabled && m.any_installed {
                for src in &p.sources {
                    pills.push(capability_badge(format!("@{}:", src.prefix), Some(0x16A34A)).into_element());
                }
                for cmd in &p.commands {
                    pills.push(capability_badge(format!("/{}", cmd.name), Some(0x3B82F6)).into_element());
                }
                for canvas in &p.canvases {
                    pills.push(capability_badge(format!("Stage: {canvas}"), Some(0xD97706)).into_element());
                }
                if !p.tools.is_empty() {
                    let unit = if p.tools.len() == 1 { "tool" } else { "tools" };
                    pills.push(capability_badge(format!("{} {unit}", p.tools.len()), Some(0x8B5CF6)).into_element());
                }
                if !p.skills.is_empty() {
                    let unit = if p.skills.len() == 1 { "skill" } else { "skills" };
                    pills.push(capability_badge(format!("{} {unit}", p.skills.len()), Some(0x0D9488)).into_element());
                }
                if !p.schedules.is_empty() {
                    let unit = if p.schedules.len() == 1 { "schedule" } else { "schedules" };
                    pills.push(capability_badge(format!("{} {unit}", p.schedules.len()), None).into_element());
                }
            } else if let Some(catalog_entry) = built_ins().into_iter().find(|b| b.id == p.id) {
                pills.extend(built_in_capability_pills(&catalog_entry));
                if !p.secrets.is_empty() {
                    pills.pop();
                }
            }
            if !p.secrets.is_empty() {
                let all_set = p.secrets.iter().all(|s| s.configured);
                let text = if all_set { "Secret set".to_owned() } else { "Needs a secret".to_owned() };
                pills.push(capability_badge(text, None).into_element());
            }
            let any_update = m
                .hosts
                .iter()
                .find_map(|h| h.summary.as_ref().and_then(|s| s.update.as_ref()))
                .or(p.update.as_ref());
            if let Some(upd) = any_update {
                let text = if upd.modified_locally {
                    format!("Bundled v{} available", upd.available_version)
                } else {
                    format!("Update v{}", upd.available_version)
                };
                pills.push(capability_badge(text, None).into_element());
            }
            if pills.is_empty() {
                return view().into_element();
            }
            view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills).into_element()
        });

        let row_desc = move || item.with(|m| SharedString::from(m.canonical.description.clone()));
        let has_row_desc = move || item.with(|m| !m.canonical.description.is_empty());
        let narrow = crate::ui::compact();

        let header_left = pressable()
            .flex_1()
            .min_w_0()
            .flex_row()
            .items_start()
            .gap_2()
            .py_2p5()
            .test_id(&format!("settings-plugin-{id}"))
            .on_press(toggle_open)
            .nav_focus_in_trap(2, 120, false, move || {
                toggle_open();
                true
            })
            .child(
                view()
                    .w(px(7.0))
                    .h(px(18.0))
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(view().size(px(7.0)).rounded_full().bg(dot_color)),
            )
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .flex_row()
                    .flex_wrap()
                    .items_baseline()
                    .gap_1p5()
                    .child(label(title, Type::Step).font_weight(STRONG))
                    .child(label(summary, Type::Micro).text_color(|| theme().muted_foreground)),
            );

        let pid_stage = stored(id.clone());
        let open_primary_stage = move |p_id: &str| {
            let m = item.get_untracked();
            if let Some(slug) = m.canonical.canvases.first().cloned()
                && let Some(host) = stage_host_for_plugin(desk, &m)
            {
                desk.show(&host);
                open.set(None);
                desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, p_id, &slug));
            }
        };
        let make_quick_stage = move || {
            when(
                move || item.with(|m| m.any_installed && m.canonical.enabled && !m.canonical.canvases.is_empty()),
                move || {
                    let p_id = pid_stage.get();
                    let p_id_nav = p_id.clone();
                    button(Variant::Soft, Size::Xs, "Open Stage")
                        .on_press(move || open_primary_stage(&p_id))
                        .nav_focus_in_trap(2, 130, false, move || {
                            open_primary_stage(&p_id_nav);
                            true
                        })
                },
            )
        };

        let pid_toggle = stored(id.clone());
        let enabled_switch = when(
            move || item.with(|m| m.any_installed),
            move || {
                toggle(
                    format!("Enable {}", pid_toggle.get()),
                    move || item.with(|m| m.fleet_enabled),
                    move |on| {
                        let m = item.get_untracked();
                        if let Some(host) = target_host_for_plugin(desk, &m) {
                            host.command(Call::SetPluginEnabled {
                                plugin: pid_toggle.get(),
                                enabled: on,
                                local_only: false,
                            });
                        }
                    },
                )
            },
        );

        let header = view().flex_row().items_center().justify_between().gap_2p5().child(header_left).child(
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child((!narrow).then(make_quick_stage))
                .child(
                    pressable().flex_shrink_0().px_1p5().py_1().on_press(toggle_open).child(
                        label(move || if is_open() { "Hide" } else { "Details" }, Type::Meta)
                            .number_of_lines(1)
                            .text_color(|| theme().muted_foreground),
                    ),
                )
                .child(enabled_switch),
        );

        let row_body =
            view().pl(px(15.0)).pb_2p5().gap_1().child(when(has_row_desc, move || note(row_desc))).child(badges).child(
                narrow.then(move || {
                    when(
                        move || item.with(|m| m.any_installed && m.canonical.enabled && !m.canonical.canvases.is_empty()),
                        move || view().pt_1().child(make_quick_stage()),
                    )
                }),
            );

        let trouble = move || {
            item.with(|m| {
                if !m.canonical.trouble.is_empty() && m.hosts.len() <= 1 {
                    SharedString::from(m.canonical.trouble.clone())
                } else if m.hosts.len() <= 1
                    && let Some(first) = m.hosts.first()
                    && let Some(ref st) = first.sync_state
                {
                    match st {
                        PluginSyncState::HashMismatch => SharedString::from("Synced plugin hash did not match."),
                        PluginSyncState::Unsupported => SharedString::from("Requires a newer version of Icebow."),
                        PluginSyncState::Failed { message } if !message.is_empty() => SharedString::from(message.clone()),
                        _ => SharedString::default(),
                    }
                } else {
                    SharedString::default()
                }
            })
        };
        let has_trouble = move || !trouble().is_empty();
        let trouble_banner = when(has_trouble, move || {
            view().pb_2().pl(px(15.0)).child(label(trouble, Type::Micro).text_color(|| theme().destructive))
        });

        let details = when(is_open, move || {
            let pid = id_stored.get();

            let scorecard = when(
                move || item.with(|m| m.any_installed && m.canonical.tier != PluginTier::Declarative),
                move || {
                    plugin_scorecard_strip(
                        move || item.with(|m| m.canonical.enabled),
                        move || item.with(|m| m.canonical.running),
                        move || item.with(|m| m.canonical.sandboxed),
                        move || item.with(|m| m.canonical.scorecard.clone()),
                    )
                },
            );

            let computers_section = {
                let pid_hosts = stored(pid.clone());
                let show_hosts = move || item.with(|m| m.synced && m.hosts.len() > 1);
                when(show_hosts, move || {
                    let host_entries = move || item.with(|m| m.hosts.clone());
                    let one_host = move |entry: ReadSignal<HostPluginEntry>, _| {
                        let home = entry.with_untracked(|e| e.home.clone());
                        let home_stored = stored(home);
                        let host_name = move || entry.with(|e| SharedString::from(e.name.clone()));
                        let status_line = move || {
                            let plats = item.with(|m| m.platforms.clone());
                            entry.with(|e| SharedString::from(host_status_text(e, &plats)))
                        };
                        let entry_dot = move || {
                            entry.with(|e| {
                                if !e.connected
                                    || matches!(
                                        e.sync_state,
                                        Some(PluginSyncState::UnsupportedPlatform | PluginSyncState::IdConflict)
                                    )
                                {
                                    theme().muted_foreground.opacity(0.45)
                                } else if host_has_error(e) {
                                    theme().destructive
                                } else if matches!(
                                    e.sync_state,
                                    Some(
                                        PluginSyncState::Installing
                                            | PluginSyncState::WaitingForSource
                                            | PluginSyncState::Unknown
                                    )
                                ) || e.summary.is_none()
                                    || e.missing_secret
                                {
                                    ink(Ink::Attention)
                                } else if e.summary.as_ref().is_some_and(|s| s.enabled) {
                                    ink(Ink::Live)
                                } else {
                                    theme().muted_foreground.opacity(0.45)
                                }
                            })
                        };
                        let can_stage = move || {
                            entry.with(|e| {
                                e.connected
                                    && e.summary.as_ref().is_some_and(|s| s.enabled && !s.canvases.is_empty())
                            })
                        };
                        let can_reload = move || entry.with(|e| e.connected && e.summary.is_some());
                        let host_trouble = move || {
                            entry.with(|e| {
                                e.summary
                                    .as_ref()
                                    .filter(|s| !s.trouble.is_empty())
                                    .map(|s| SharedString::from(s.trouble.clone()))
                                    .unwrap_or_default()
                            })
                        };
                        let has_host_trouble = move || !host_trouble().is_empty();
                        view()
                            .gap_1()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .min_w_0()
                                            .flex_1()
                                            .child(view().size(px(6.0)).rounded_full().bg(entry_dot).flex_shrink_0())
                                            .child(label(host_name, Type::Meta).font_weight(STRONG))
                                            .child(
                                                label(status_line, Type::Micro)
                                                    .text_color(|| theme().muted_foreground),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_1p5()
                                            .flex_shrink_0()
                                            .child(when(can_stage, move || {
                                                button(Variant::Soft, Size::Xs, "Open Stage").on_press(move || {
                                                    let h_path = home_stored.get();
                                                    let slug = entry.with_untracked(|e| {
                                                        e.summary.as_ref().and_then(|s| s.canvases.first().cloned())
                                                    });
                                                    if let Some(slug) = slug
                                                        && let Some(host) = host_by_home(desk, &h_path)
                                                    {
                                                        desk.show(&host);
                                                        open.set(None);
                                                        desk.stage().open(SurfaceId::canvas_scoped(
                                                            &CanvasScope::Host,
                                                            &pid_hosts.get(),
                                                            &slug,
                                                        ));
                                                    }
                                                })
                                            }))
                                            .child(when(can_reload, move || {
                                                button(Variant::Default, Size::Xs, "Reload").on_press(move || {
                                                    let h_path = home_stored.get();
                                                    if let Some(host) = host_by_home(desk, &h_path) {
                                                        host.command(Call::ReloadPlugin { plugin: pid_hosts.get() });
                                                    }
                                                })
                                            }))
                                            .child(when(can_reload, move || {
                                                let label_str = format!(
                                                    "Enable {} on {}",
                                                    pid_hosts.get(),
                                                    entry.with_untracked(|e| e.name.clone())
                                                );
                                                toggle(
                                                    label_str,
                                                    move || entry.with(|e| e.summary.as_ref().is_some_and(|s| s.enabled)),
                                                    move |on| {
                                                        let h_path = home_stored.get();
                                                        if let Some(host) = host_by_home(desk, &h_path) {
                                                            host.command(Call::SetPluginEnabled {
                                                                plugin: pid_hosts.get(),
                                                                enabled: on,
                                                                local_only: true,
                                                            });
                                                        }
                                                    },
                                                )
                                            })),
                                    ),
                            )
                            .child(when(has_host_trouble, move || {
                                view()
                                    .pl(px(14.0))
                                    .child(label(host_trouble, Type::Micro).text_color(|| theme().destructive))
                            }))
                    };
                    view()
                        .gap_1p5()
                        .p_2p5()
                        .rounded(|| corner(Corner::Small))
                        .bg(|| theme().muted.opacity(0.35))
                        .child(label("Computers", Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground))
                        .child(each(host_entries, |e: &HostPluginEntry| e.home.to_string_lossy().into_owned(), one_host))
                })
            };

            let schedule_owner_row = {
                let pid_sched = stored(pid.clone());
                let show_owner = move || {
                    item.with(|m| {
                        m.synced
                            && m.hosts.len() > 1
                            && !m.canonical.schedules.is_empty()
                            && m.hosts.iter().any(|h| !h.host_id.is_empty())
                    })
                };
                when(show_owner, move || {
                    let choices = move || {
                        item.with(|m| {
                            let mut opts: Vec<Pick> = Vec::new();
                            if m.schedule_host.as_deref().is_none_or(str::is_empty) {
                                opts.push(Pick {
                                    key: SharedString::default(),
                                    name: SharedString::from("Every computer"),
                                    about: SharedString::default(),
                                });
                            }
                            for h in &m.hosts {
                                if h.host_id.is_empty() {
                                    continue;
                                }
                                opts.push(Pick {
                                    key: SharedString::from(h.host_id.clone()),
                                    name: SharedString::from(h.name.clone()),
                                    about: SharedString::default(),
                                });
                            }
                            opts
                        })
                    };
                    let selected = move || {
                        SharedString::from(item.with(|m| m.schedule_host.clone().unwrap_or_default()))
                    };
                    let owner_warning = move || {
                        item.with(|m| {
                            let owner_id = m.schedule_host.as_deref().unwrap_or_default();
                            if owner_id.is_empty() {
                                return SharedString::default();
                            }
                            let Some(owner) = m.hosts.iter().find(|h| h.host_id == owner_id) else {
                                return SharedString::default();
                            };
                            if matches!(owner.sync_state, Some(PluginSyncState::UnsupportedPlatform)) {
                                SharedString::from(format!(
                                    "Schedules won't run anywhere because this plugin isn't supported on {}.",
                                    owner.name
                                ))
                            } else if owner
                                .summary
                                .as_ref()
                                .is_some_and(|s| s.local_enabled_override == Some(false))
                            {
                                SharedString::from(format!(
                                    "Schedules won't run anywhere because this plugin is turned off on {}.",
                                    owner.name
                                ))
                            } else {
                                SharedString::default()
                            }
                        })
                    };
                    let has_owner_warning = move || !owner_warning().is_empty();
                    view()
                        .gap_1()
                        .child(setting(
                            "Run schedules on",
                            "Only one computer runs scheduled triggers so they don't fire twice.",
                            pick(
                                PickStyle::Standard,
                                || SharedString::new_static("Run schedules on"),
                                choices,
                                selected,
                                || false,
                                move |chosen: &SharedString| {
                                    let m = item.get_untracked();
                                    if let Some(host) = target_host_for_plugin(desk, &m) {
                                        host.command(Call::SetPluginScheduleHost {
                                            plugin: pid_sched.get(),
                                            host_id: chosen.to_string(),
                                        });
                                    }
                                },
                            ),
                            false,
                        ))
                        .child(when(has_owner_warning, move || {
                            label(owner_warning, Type::Micro).text_color(|| ink(Ink::AttentionText))
                        }))
                })
            };

            let schedules_row = {
                let schedules = move || item.with(|m| m.canonical.schedules.clone());
                when(
                    move || !schedules().is_empty(),
                    move || {
                        let one_sched = move |sched: ReadSignal<PluginScheduleSummary>, _| {
                            let line = move || {
                                sched.with(|s| {
                                    let status = if s.last_status.is_empty() { "scheduled" } else { &s.last_status };
                                    SharedString::from(format!(
                                        "Schedule `{}` \u{00b7} {} \u{00b7} {status}",
                                        s.id, s.cadence
                                    ))
                                })
                            };
                            label(line, Type::Micro).tabular_nums().text_color(|| theme().muted_foreground)
                        };
                        view().gap_1().child(each(schedules, |s: &PluginScheduleSummary| s.id.clone(), one_sched))
                    },
                )
            };

            let canvases_row = {
                let pid_canvas = stored(pid.clone());
                let canvases = move || item.with(|m| m.any_installed && m.canonical.canvases.len() > 1);
                when(canvases, move || {
                    let list = move || item.with(|m| m.canonical.canvases.clone());
                    let one_canvas = move |cid: ReadSignal<String>, _| {
                        let slug = cid.get_untracked();
                        let p_id = pid_canvas.get();
                        let (slug_nav, p_id_nav) = (slug.clone(), p_id.clone());
                        let caption = format!("Open Stage: {slug}");
                        button(Variant::Soft, Size::Xs, caption)
                            .on_press(move || {
                                let m = item.get_untracked();
                                if let Some(host) = stage_host_for_plugin(desk, &m) {
                                    desk.show(&host);
                                    open.set(None);
                                    desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id, &slug));
                                }
                            })
                            .nav_focus_in_trap(2, 140, false, move || {
                                let m = item.get_untracked();
                                if let Some(host) = stage_host_for_plugin(desk, &m) {
                                    desk.show(&host);
                                    open.set(None);
                                    desk.stage().open(SurfaceId::canvas_scoped(&CanvasScope::Host, &p_id_nav, &slug_nav));
                                }
                                true
                            })
                    };
                    view().flex_row().flex_wrap().items_center().gap_2().child(each(
                        list,
                        |c: &String| c.clone(),
                        one_canvas,
                    ))
                })
            };

            let dock_row = {
                let dock_items = move || item.with(|m| m.canonical.dock.clone());
                when(
                    move || !dock_items().is_empty(),
                    move || {
                        let one_dock = move |d_item: ReadSignal<PluginDockItem>, _| {
                            let dock_key = d_item.with_untracked(PluginDockItem::key);
                            let dock_label = d_item.with_untracked(|it| it.label.clone());
                            let key_a = dock_key.clone();
                            let key_b = dock_key.clone();
                            let key_c = dock_key.clone();
                            let key_d = dock_key.clone();
                            let is_pinned = move || synced_pinned_dock(desk).iter().any(|existing| existing == &key_a);
                            let at_limit = move || {
                                let cur = synced_pinned_dock(desk);
                                cur.len() >= MAX_PINNED_DOCK_ITEMS && !cur.iter().any(|existing| existing == &key_b)
                            };
                            let toggle_pin = move |key: &str| {
                                let cur = untracked(|| synced_pinned_dock(desk));
                                if let Some(next) = toggle_pin_key(&cur, key) {
                                    write_synced_pinned_dock(desk, &next);
                                }
                            };
                            let caption = move || {
                                if is_pinned() {
                                    SharedString::from(format!("Pinned to dock: {dock_label}"))
                                } else {
                                    SharedString::from(format!("Pin to dock: {dock_label}"))
                                }
                            };
                            button(Variant::Soft, Size::Xs, caption)
                                .disabled(at_limit)
                                .on_press(move || toggle_pin(&key_c))
                                .nav_focus_in_trap(2, 145, false, move || {
                                    toggle_pin(&key_d);
                                    true
                                })
                        };
                        view().flex_row().flex_wrap().items_center().gap_2().child(each(
                            dock_items,
                            PluginDockItem::key,
                            one_dock,
                        ))
                    },
                )
            };

            let config_fields = {
                let pid_cfg = stored(pid.clone());
                let schema = move || item.with(|m| m.canonical.config_schema.clone());
                when(
                    move || !schema().is_empty(),
                    move || {
                        let one_field = move |field: ReadSignal<PluginConfigField>, _| {
                            let key = field.with_untracked(|f| f.key.clone());
                            let kind = field.with_untracked(|f| f.kind);
                            let lbl_reactive = move || field.with(|f| SharedString::from(f.label.clone()));
                            let about_reactive = move || field.with(|f| SharedString::from(f.description.clone()));
                            let lbl_initial = field.with_untracked(|f| f.label.clone());
                            let p_id = stored(pid_cfg.get());
                            let key_stored = stored(key.clone());
                            let cur_val = move || {
                                let k = key_stored.get();
                                item.with(|m| m.canonical.config_values.get(&k).cloned().unwrap_or(Value::Null))
                            };
                            let send_cfg = move |value: Value| {
                                let m = item.get_untracked();
                                if let Some(host) = target_host_for_plugin(desk, &m) {
                                    host.command(Call::SetPluginConfig {
                                        plugin: p_id.get(),
                                        key: key_stored.get(),
                                        value,
                                    });
                                }
                            };
                            let control: AnyElement = match kind {
                                PluginConfigKind::Boolean => toggle(
                                    lbl_initial,
                                    move || cur_val().as_bool().unwrap_or(false),
                                    move |on| send_cfg(Value::Bool(on)),
                                )
                                .into_element(),
                                PluginConfigKind::Select => {
                                    let choices = move || {
                                        field.with(|f| {
                                            f.options
                                                .iter()
                                                .map(|o| Pick {
                                                    key: o.value.clone().into(),
                                                    name: o.name.clone().into(),
                                                    about: o.about.clone().into(),
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                    };
                                    pick(
                                        PickStyle::Standard,
                                        lbl_reactive,
                                        choices,
                                        move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                        || false,
                                        move |chosen: &SharedString| send_cfg(Value::String(chosen.to_string())),
                                    )
                                    .into_element()
                                }
                                PluginConfigKind::String => quiet_kept_field(
                                    lbl_initial,
                                    move || SharedString::from(cur_val().as_str().unwrap_or_default().to_owned()),
                                    "",
                                    false,
                                    move |val| send_cfg(Value::String(val)),
                                )
                                .into_element(),
                                PluginConfigKind::Unknown => note("Requires a newer Icebow app.").into_element(),
                            };
                            let stack_field = matches!(kind, PluginConfigKind::String);
                            setting(lbl_reactive, about_reactive, control, stack_field)
                        };
                        view().gap_2p5().child(each(schema, |f: &PluginConfigField| f.key.clone(), one_field))
                    },
                )
            };

            let secret_fields = {
                let pid_sec = stored(pid.clone());
                let secrets = move || item.with(|m| m.canonical.secrets.clone());
                when(
                    move || !secrets().is_empty(),
                    move || {
                        let one_sec = move |sec: ReadSignal<PluginSecretStatus>, _| {
                            let key = sec.with_untracked(|s| s.key.clone());
                            let lbl_reactive = move || sec.with(|s| SharedString::from(s.label.clone()));
                            let desc_reactive = move || sec.with(|s| SharedString::from(s.description.clone()));
                            let has_sec_desc = move || sec.with(|s| !s.description.is_empty());
                            let p_id = stored(pid_sec.get());
                            let key_stored = stored(key);
                            let control = dynamic(move || {
                                let m = item.get();
                                let editable_host = desk.own().filter(|h| {
                                    h.connected()
                                        && (m.synced
                                            || m.local_only_home.as_deref() == Some(h.place().home().as_path()))
                                        && h.settings()
                                            .is_some_and(|s| s.plugins.iter().any(|p| p.id == m.id))
                                });
                                if let Some(own_host) = editable_host {
                                    plugin_secret_field(
                                        lbl_reactive,
                                        move || sec.with(|s| s.configured),
                                        move |secret_val| {
                                            own_host.command(Call::SetPluginSecret {
                                                plugin: p_id.get(),
                                                key: key_stored.get(),
                                                value: Some(secret_val),
                                            });
                                        },
                                        move || {
                                            own_host.command(Call::SetPluginSecret {
                                                plugin: p_id.get(),
                                                key: key_stored.get(),
                                                value: None,
                                            });
                                        },
                                    )
                                    .into_element()
                                } else {
                                    let status = move || {
                                        let set = sec.with(|s| s.configured);
                                        if let Some(ref where_at) = m.local_only_host {
                                            if set {
                                                SharedString::from(format!("Set on {where_at}"))
                                            } else {
                                                SharedString::from(format!("Set on {where_at}'s own screen"))
                                            }
                                        } else if set {
                                            SharedString::from("Set \u{00b7} Manage from a paired computer")
                                        } else {
                                            SharedString::from("Not set \u{00b7} Add from a paired computer (syncs automatically)")
                                        }
                                    };
                                    label(status, Type::Micro).text_color(|| theme().muted_foreground).into_element()
                                }
                            });
                            view()
                                .gap_1()
                                .child(label(lbl_reactive, Type::Meta).font_weight(STRONG))
                                .child(when(has_sec_desc, move || note(desc_reactive)))
                                .child(control)
                        };
                        view().gap_2p5().child(each(secrets, |s: &PluginSecretStatus| s.key.clone(), one_sec))
                    },
                )
            };

            let pid_update = stored(pid.clone());
            let source_line = move || {
                item.with(|m| {
                    let p = &m.canonical;
                    let text = match p.source.kind {
                        PluginSourceKind::BuiltIn => "Built-in \u{00b7} Syncs across computers".to_owned(),
                        PluginSourceKind::LocalDir if !p.source.location.is_empty() => {
                            let where_at = m.local_only_host.as_deref().unwrap_or("this computer");
                            format!("Local folder on {where_at} \u{00b7} {}", p.source.location)
                        }
                        PluginSourceKind::LocalDir => "Local folder (not synced)".to_owned(),
                        PluginSourceKind::GitHub if !p.source.location.is_empty() => {
                            format!("GitHub \u{00b7} {} \u{00b7} Syncs across computers", p.source.location)
                        }
                        PluginSourceKind::GitHub => "GitHub \u{00b7} Syncs across computers".to_owned(),
                        PluginSourceKind::RemoteUrl if !p.source.location.is_empty() => {
                            format!("URL \u{00b7} {} \u{00b7} Syncs across computers", p.source.location)
                        }
                        PluginSourceKind::RemoteUrl => "Remote URL \u{00b7} Syncs across computers".to_owned(),
                        PluginSourceKind::Mcp => "MCP server \u{00b7} Syncs across computers".to_owned(),
                        PluginSourceKind::Custom | PluginSourceKind::Unknown => {
                            if m.synced {
                                "Custom \u{00b7} Syncs across computers".to_owned()
                            } else if let Some(ref where_at) = m.local_only_host {
                                format!("Custom \u{00b7} Only on {where_at}")
                            } else {
                                "Custom".to_owned()
                            }
                        }
                    };
                    SharedString::from(text)
                })
            };

            let update_panel = dynamic(move || {
                let m = item.get();
                let Some(upd_host) = update_host_for_plugin(desk, &m) else {
                    return view().into_element();
                };
                let p = m
                    .hosts
                    .iter()
                    .find(|h| h.home == *upd_host.place().home())
                    .and_then(|h| h.summary.as_ref())
                    .unwrap_or(&m.canonical);
                let preview = upd_host.plugin_update_preview().filter(|pr| pr.plugin == p.id);
                let Some(upd) = p.update.clone() else {
                    return view().into_element();
                };
                let pid_for_preview = pid_update.get();
                let pid_for_apply = pid_update.get();
                let is_previewing =
                    move || previewing_update.with(|cur| cur.as_deref() == Some(pid_update.get().as_str()));
                let is_applying = move || applying_update.with(|cur| cur.as_deref() == Some(pid_update.get().as_str()));

                let heading = if upd.modified_locally {
                    format!("Modified locally \u{00b7} Bundled v{} available", upd.available_version)
                } else {
                    format!("Update available \u{00b7} v{} \u{2192} v{}", p.version, upd.available_version)
                };

                let mut box_el = plugin_update_box(&format!("settings-plugin-update-{}", p.id))
                    .child(label(heading, Type::Meta).font_weight(STRONG));

                if !upd.notes.is_empty() {
                    box_el = box_el.child(note(upd.notes.clone()));
                }

                if let Some(prev) = preview {
                    let files_line = format!(
                        "Staged v{} ({} {})",
                        prev.next_version,
                        prev.files.len(),
                        if prev.files.len() == 1 { "file" } else { "files" }
                    );
                    box_el = box_el.child(label(files_line, Type::Micro).text_color(|| theme().muted_foreground));
                    if prev.warnings.is_empty() {
                        box_el = box_el.child(
                            label("No new permissions requested.", Type::Micro).text_color(|| theme().muted_foreground),
                        );
                    } else {
                        for w in prev.warnings {
                            box_el = box_el.child(
                                label(format!("Permission notice: {w}"), Type::Micro)
                                    .font_weight(STRONG)
                                    .text_color(|| theme().foreground),
                            );
                        }
                    }
                    let next_ver = prev.next_version.clone();
                    let expected_hash = prev.staged_hash.clone();
                    let apply_caption = move || {
                        if is_applying() {
                            SharedString::from("Updating")
                        } else {
                            SharedString::from(format!("Update to v{next_ver}"))
                        }
                    };
                    let pid_for_apply_nav = pid_for_apply.clone();
                    let expected_hash_nav = expected_hash.clone();
                    box_el = box_el.child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                button(Variant::Primary, Size::Xs, apply_caption)
                                    .test_id(&format!("settings-plugin-apply-update-{}", p.id))
                                    .disabled(is_applying)
                                    .on_press(move || {
                                        applying_update.set(Some(pid_for_apply.clone()));
                                        upd_host.clear_plugin_update_preview();
                                        upd_host.command(Call::ApplyPluginUpdate {
                                            plugin: pid_for_apply.clone(),
                                            expected_hash: expected_hash.clone(),
                                        });
                                    })
                                    .nav_focus_ring_in_trap_when(
                                        2,
                                        150,
                                        false,
                                        move || !is_applying(),
                                        move || {
                                            applying_update.set(Some(pid_for_apply_nav.clone()));
                                            upd_host.clear_plugin_update_preview();
                                            upd_host.command(Call::ApplyPluginUpdate {
                                                plugin: pid_for_apply_nav.clone(),
                                                expected_hash: expected_hash_nav.clone(),
                                            });
                                            true
                                        },
                                    ),
                            )
                            .child(
                                button(Variant::Default, Size::Xs, "Cancel")
                                    .on_press(move || upd_host.clear_plugin_update_preview())
                                    .nav_focus_in_trap(2, 155, false, move || {
                                        upd_host.clear_plugin_update_preview();
                                        true
                                    }),
                            ),
                    );
                } else if upd.can_apply {
                    let review_caption = move || {
                        if is_previewing() {
                            SharedString::from("Preparing review")
                        } else if upd.modified_locally {
                            SharedString::from("Review reset")
                        } else {
                            SharedString::from("Review update")
                        }
                    };
                    let pid_for_preview_nav = pid_for_preview.clone();
                    box_el = box_el.child(
                        view().flex_row().items_center().gap_2().child(
                            button(Variant::Primary, Size::Xs, review_caption)
                                .test_id(&format!("settings-plugin-review-update-{}", p.id))
                                .disabled(is_previewing)
                                .on_press(move || {
                                    previewing_update.set(Some(pid_for_preview.clone()));
                                    upd_host.command(Call::PreviewPluginUpdate { plugin: pid_for_preview.clone() });
                                })
                                .nav_focus_ring_in_trap_when(
                                    2,
                                    150,
                                    false,
                                    move || !is_previewing(),
                                    move || {
                                        previewing_update.set(Some(pid_for_preview_nav.clone()));
                                        upd_host.command(Call::PreviewPluginUpdate { plugin: pid_for_preview_nav.clone() });
                                        true
                                    },
                                ),
                        ),
                    );
                } else if !upd.url.is_empty() {
                    box_el = box_el.child(note(format!("Download manually from {}", upd.url)));
                }

                box_el.into_element()
            });

            let pid_reload = stored(pid.clone());
            let reload_all = move || {
                let m = item.get_untracked();
                let pid_now = pid_reload.get();
                for entry in &m.hosts {
                    if entry.connected
                        && entry.summary.is_some()
                        && let Some(host) = host_by_home(desk, &entry.home)
                    {
                        host.command(Call::ReloadPlugin { plugin: pid_now.clone() });
                    }
                }
            };
            let pid_share = stored(pid.clone());
            let can_share = move || {
                item.with(|m| {
                    !m.synced
                        && m.canonical.source.kind == PluginSourceKind::LocalDir
                        && desk
                            .own()
                            .filter(|h| h.connected())
                            .is_some_and(|h| m.local_only_home.as_deref() == Some(h.place().home().as_path()))
                })
            };
            let actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2()
                .pt_1()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_3()
                        .child(when(
                            move || item.with(|m| m.any_installed),
                            move || {
                                row_button("Reload plugin", false)
                                    .on_press(reload_all)
                                    .nav_focus_in_trap(2, 175, false, move || {
                                        reload_all();
                                        true
                                    })
                            },
                        ))
                        .child(when(can_share, move || {
                            view()
                                .gap_0p5()
                                .child(row_button("Share to other computers", false).on_press(move || {
                                    if let Some(own_host) = untracked(|| desk.own().filter(|h| h.connected())) {
                                        own_host.command(Call::SharePlugin { plugin: pid_share.get() });
                                    }
                                }))
                                .child(note(
                                    "Turns this into a synced copy; later edits in the original folder won't flow in.",
                                ))
                        })),
                )
                .child(remove_plugin_button(&pid, expanded, move |plugin| {
                    let m = item.get_untracked();
                    if let Some(host) = target_host_for_plugin(desk, &m)
                        && m.any_installed
                    {
                        host.command(Call::RemovePlugin { plugin });
                    } else if m.synced {
                        desk.update_shared_config(|cfg| {
                            let prev = cfg.plugins.get(&plugin).map_or(0, |p| p.updated_ms.max(p.purged_ms));
                            let ts = now_unix_ms().max(prev.saturating_add(1));
                            cfg.plugins.insert(
                                plugin.clone(),
                                SyncedPlugin {
                                    updated_ms: ts,
                                    purged_ms: ts,
                                    deleted: true,
                                    ..SyncedPlugin::default()
                                },
                            );
                        });
                    }
                }));

            view()
                .gap_3()
                .pt_1()
                .pb_3()
                .pl(px(15.0))
                .child(label(source_line, Type::Micro).text_color(|| theme().muted_foreground))
                .child(computers_section)
                .child(update_panel)
                .child(scorecard)
                .child(schedules_row)
                .child(schedule_owner_row)
                .child(canvases_row)
                .child(dock_row)
                .child(config_fields)
                .child(secret_fields)
                .child(actions)
        });

        view().child(header).child(row_body).child(trouble_banner).child(details).child(rule())
    };

    // 5. Optional and removed built-in plugins available to install in one tap
    let available_built_ins = move || {
        let installed = plugins();
        built_ins().into_iter().filter(|b| !installed.iter().any(|p| p.id == b.id)).collect::<Vec<_>>()
    };

    let render_built_in = move |item: ReadSignal<BuiltInPlugin>, _| {
        let id = item.with_untracked(|p| p.id.clone());
        let id_stored = stored(id.clone());
        let title = move || item.with(|p| SharedString::from(format!("{} \u{00b7} v{}", p.name, p.version)));
        let tier_label = move || {
            item.with(|p| {
                SharedString::from(match p.tier {
                    PluginTier::Declarative => "No code",
                    PluginTier::Subprocess => "Runs a program",
                    PluginTier::Mcp => "MCP server",
                    PluginTier::Unknown => "Plugin",
                })
            })
        };
        let desc = move || item.with(|p| SharedString::from(p.description.clone()));
        let has_desc = move || item.with(|p| !p.description.is_empty());
        let is_installing = move || installing.with(|cur| cur.as_deref() == Some(id_stored.get().as_str()));

        let badges = dynamic(move || {
            let pills = built_in_capability_pills(&item.get());
            if pills.is_empty() {
                return view().into_element();
            }
            view().flex_row().flex_wrap().gap_1p5().pt_1().children(pills).into_element()
        });

        let install_test_id = format!("settings-builtin-plugin-install-{id}");
        let caption = move || {
            if is_installing() { SharedString::from("Installing\u{2026}") } else { SharedString::from("Install") }
        };
        let do_install = move || {
            let pid = id_stored.get();
            let Some(host) = untracked(|| primary_connected_host(desk)) else { return };
            if host.ask(Call::InstallBuiltInPlugin { plugin: pid.clone() }) {
                installing.set(Some(pid));
            } else {
                host.say("The host did not hear that.");
            }
        };
        let action = button(Variant::Soft, Size::Xs, caption)
            .test_id(&install_test_id)
            .disabled(is_installing)
            .on_press(do_install)
            .nav_focus_in_trap_when(
                2,
                190,
                false,
                move || !is_installing(),
                move || {
                    do_install();
                    true
                },
            );

        let row = view()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_3()
            .py_2p5()
            .test_id(&format!("settings-builtin-plugin-{id}"))
            .child(
                view()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        view()
                            .flex_row()
                            .flex_wrap()
                            .items_baseline()
                            .gap_2()
                            .child(label(title, Type::Step).font_weight(STRONG))
                            .child(label(tier_label, Type::Micro).text_color(|| theme().muted_foreground)),
                    )
                    .child(when(has_desc, move || note(desc)))
                    .child(badges),
            )
            .child(view().flex_shrink_0().pt_0p5().child(action));

        let last = move || available_built_ins().last().is_some_and(|p| p.id == id_stored.get());
        view().child(row).child(when(move || !last(), rule))
    };

    let built_in_section = when(
        move || !available_built_ins().is_empty(),
        move || {
            group_of(
                "Available",
                spaced(view().child(each(available_built_ins, |p: &BuiltInPlugin| p.id.clone(), render_built_in))),
            )
        },
    );

    let check_updates_bar = when(
        move || !plugins().is_empty(),
        move || {
            let caption = move || {
                if checking_updates.get() {
                    SharedString::from("Checking")
                } else {
                    SharedString::from("Check for updates")
                }
            };
            let check_updates = move || {
                let hosts = untracked(|| connected_plugin_hosts(desk));
                if hosts.is_empty() {
                    return;
                }
                let mut sent = false;
                for h in hosts {
                    sent |= h.ask(Call::CheckPluginUpdates { plugin: None });
                }
                if sent {
                    checking_updates.set(true);
                }
            };
            view().flex_row().items_center().justify_end().pt_2().child(
                button(Variant::Soft, Size::Xs, caption)
                    .test_id("plugins-check-updates")
                    .disabled(move || checking_updates.get())
                    .on_press(check_updates)
                    .nav_focus_in_trap_when(
                        2,
                        185,
                        false,
                        move || !checking_updates.get(),
                        move || {
                            check_updates();
                            true
                        },
                    ),
            )
        },
    );

    view()
        .child(creator_card)
        .child(install_section)
        .child(group_of(
            "Installed plugins",
            spaced(
                view()
                    .child(when(move || plugins().is_empty(), move || note("No plugins installed yet.")))
                    .child(each(plugins, |p: &MergedPlugin| p.key.clone(), render_plugin))
                    .child(check_updates_bar),
            ),
        ))
        .child(built_in_section)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_plugin_id_produces_valid_icebow_plugin_slugs() {
        let cmd = vec!["npx".to_owned(), "-y".to_owned(), "@sentry/mcp-server".to_owned()];
        assert_eq!(slugify_plugin_id("Sentry Triage", &cmd), "sentry-triage");
        assert_eq!(slugify_plugin_id("", &cmd), "mcp-server");
        assert_eq!(slugify_plugin_id("123 Tool!", &[]), "p-123-tool");
        let long = "a".repeat(60);
        assert_eq!(slugify_plugin_id(&long, &[]).len(), 40);
    }

    #[test]
    fn split_command_line_handles_quotes_and_flags() {
        assert_eq!(
            split_command_line(r#"npx -y @modelcontextprotocol/server-filesystem "/Users/ada/My Docs""#),
            vec!["npx", "-y", "@modelcontextprotocol/server-filesystem", "/Users/ada/My Docs"]
        );
        assert_eq!(split_command_line("   "), Vec::<String>::new());
    }

    #[test]
    fn remove_plugin_button_reads_id_before_collapsing_details_owner() -> Result<(), String> {
        use std::sync::{Arc, Mutex};

        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static REMOVED: Mutex<Option<Arc<Mutex<Vec<String>>>>> = Mutex::new(None);
        let removed_log = Arc::new(Mutex::new(Vec::<String>::new()));
        *REMOVED.lock().unwrap() = Some(removed_log.clone());

        #[component]
        fn RemovePluginBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let expanded: Signal<Option<String>> = signal(Some("ops-pulse".to_owned()));
                let is_open = move || expanded.with(|cur| cur.as_deref() == Some("ops-pulse"));
                let log = REMOVED.lock().unwrap().clone().unwrap();
                let details = when(is_open, move || {
                    let log = log.clone();
                    remove_plugin_button("ops-pulse", expanded, move |pid| {
                        log.lock().unwrap().push(pid);
                    })
                });
                view()
                    .child(details)
                    .child(label(move || if expanded.get().is_none() { "collapsed" } else { "open" }, Type::Meta))
            })
        }

        let config = EngineConfig::new(Root::of::<RemovePluginBench>());
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:settings-plugin-remove-ops-pulse")?;
        app.press("id:settings-plugin-remove-ops-pulse")?;
        app.wait_for("text:/^collapsed$/")?;

        let calls = removed_log.lock().unwrap().clone();
        assert_eq!(calls, vec!["ops-pulse".to_owned()], "Remove must fire RemovePlugin before owner disposal");
        Ok(())
    }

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

    fn sample_summary(id: &str, name: &str, kind: PluginSourceKind) -> PluginSummary {
        PluginSummary {
            id: id.into(),
            name: name.into(),
            version: "0.1.0".into(),
            description: String::new(),
            tier: PluginTier::Subprocess,
            built_in: kind == PluginSourceKind::BuiltIn,
            source: PluginSourceInfo { kind, location: String::new() },
            installed_hash: String::new(),
            update: None,
            enabled: true,
            running: false,
            sandboxed: true,
            inject: Vec::new(),
            tools: Vec::new(),
            canvases: Vec::new(),
            hooks: Vec::new(),
            interceptors: Vec::new(),
            commands: Vec::new(),
            skills: Vec::new(),
            sources: Vec::new(),
            config_schema: Vec::new(),
            config_values: BTreeMap::new(),
            secrets: Vec::new(),
            schedules: Vec::new(),
            openers: Vec::new(),
            dock: Vec::new(),
            auth: Vec::new(),
            providers: Vec::new(),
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
}
