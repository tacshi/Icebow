//! Cross-computer LWW sync, async reconciliation, bundle relay, and in-memory secret relay for plugins.
//!
//! Syncs `BuiltIn`, `GitHub`, `RemoteUrl`, `Mcp`, and newly installed or explicitly shared `Custom`
//! plugins (the latter via on-demand `icebow/2` bundle relay, never inside `shared_config.json`),
//! along with non-secret config values, write-only secret versions, platform allowlists, single-host
//! schedule ownership, and deletion tombstones. `LocalDir` and pre-existing unshared `Custom` plugins
//! remain host-local.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Bytes, MAX_PLUGIN_BUNDLE_BYTES, MAX_PLUGIN_BUNDLE_FILES, MAX_SYNCED_MCP_MANIFEST_BYTES, PluginBundle,
    PluginSecretEntry, PluginSecretRef, PluginSummary, PluginSyncState, PluginTier, SyncedBool, SyncedConfigValue,
    SyncedPlugin, SyncedPluginSource, SyncedSecretMeta, valid_plugin_id,
};
use serde_json::Value;

use super::super::{
    INSTALL_SEQ, PluginManager, PluginSlot, SlotBackend, builtin,
    manifest::{
        FetchPolicy, MANIFEST_FILE, NOTICES, PluginManifest, PluginRecord, PluginSource, PluginsState, StoredSecretSync,
    },
    triggers::now_unix_ms,
    updates::{hash_plugin_dir, is_ignored_plugin_entry},
};
use crate::host::shared::Change;

const HASH_MISMATCH_PREFIX: &str = "PLUGIN_SYNC_HASH_MISMATCH:";
const SYNC_RETRY_INTERVAL: Duration = Duration::from_secs(60);
/// A record goes to every computer and phone with each change of the shared settings, and a manifest
/// may say as much as it likes.
const MAX_DESCRIPTION_CHARS: usize = 400;

fn bump_ms(prev: u64) -> u64 {
    now_unix_ms().max(prev.saturating_add(1))
}

pub(in crate::host::plugins) fn current_os_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        std::env::consts::OS
    }
}

pub(in crate::host::plugins) fn normalize_platforms(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for entry in raw {
        let lower = entry.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "macos" | "windows" | "linux") && !out.iter().any(|p| p == &lower) {
            out.push(lower);
        }
    }
    out
}

pub(in crate::host::plugins) fn is_platform_supported(platforms: &[String]) -> bool {
    let norm = normalize_platforms(platforms);
    norm.is_empty() || norm.iter().any(|p| p == current_os_platform())
}

/// Returns whether `desired` runs on this OS. A built-in goes by the copy bundled here, as its
/// record keeps the platforms from when it was installed and does not follow later versions.
fn is_supported_here(id: &str, desired: &SyncedPlugin) -> bool {
    let bundled = match desired.source {
        Some(SyncedPluginSource::BuiltIn) => builtin::platforms(id),
        _ => None,
    };
    is_platform_supported(bundled.as_ref().unwrap_or(&desired.platforms))
}

/// Returns whether a locally installed plugin copy is managed by cross-computer sync.
/// `LocalDir` plugins and pre-existing/unshared `Custom` plugins (`synced_origin == false`) are
/// never overwritten, deleted, or published automatically by sync.
pub(in crate::host::plugins) fn is_sync_owned(source: &PluginSource, rec: Option<&PluginRecord>) -> bool {
    match source {
        PluginSource::LocalDir { .. } => false,
        PluginSource::Custom => rec.is_some_and(|r| r.synced_origin),
        PluginSource::BuiltIn | PluginSource::GitHub { .. } | PluginSource::RemoteUrl { .. } | PluginSource::Mcp => {
            true
        }
    }
}

fn is_clean_bundle_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return false;
    }
    rel.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != ".." && !is_ignored_plugin_entry(std::ffi::OsStr::new(seg)))
}

fn collect_bundle_files(root: &Path, read_contents: bool) -> Result<(u64, u32, BTreeMap<String, Bytes>)> {
    let mut total_bytes: u64 = 0;
    let mut file_count: u32 = 0;
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir).with_context(|| format!("could not read {}", dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let os_name = entry.file_name();
            if is_ignored_plugin_entry(os_name.as_os_str()) {
                continue;
            }
            let fname = os_name.to_string_lossy().into_owned();
            let ftype = entry.file_type()?;
            if ftype.is_symlink() {
                bail!("Symlinks are not allowed in synced plugin bundles (`{fname}`).");
            }
            let path = entry.path();
            if ftype.is_dir() {
                stack.push(path);
            } else if ftype.is_file() {
                file_count = file_count.saturating_add(1);
                if file_count as usize > MAX_PLUGIN_BUNDLE_FILES {
                    bail!("Plugin bundle exceeds the {MAX_PLUGIN_BUNDLE_FILES}-file sync limit.");
                }
                let len = entry.metadata()?.len();
                total_bytes = total_bytes.saturating_add(len);
                if total_bytes as usize > MAX_PLUGIN_BUNDLE_BYTES {
                    bail!("Plugin bundle exceeds the {} KiB sync size limit.", MAX_PLUGIN_BUNDLE_BYTES / 1024);
                }
                if read_contents {
                    let rel = path.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
                    if !is_clean_bundle_rel_path(&rel) {
                        bail!("Invalid relative path `{rel}` in plugin bundle.");
                    }
                    let data = std::fs::read(&path).with_context(|| format!("could not read {}", path.display()))?;
                    files.insert(rel, Bytes(data));
                }
            }
        }
    }
    Ok((total_bytes, file_count, files))
}

fn to_synced_source(source: &PluginSource, plugin_dir: &Path) -> Option<SyncedPluginSource> {
    match source {
        PluginSource::BuiltIn => Some(SyncedPluginSource::BuiltIn),
        PluginSource::GitHub { repo, subdir } => {
            Some(SyncedPluginSource::GitHub { repo: repo.clone(), subdir: subdir.clone() })
        }
        PluginSource::RemoteUrl { url } => Some(SyncedPluginSource::RemoteUrl { url: url.clone() }),
        PluginSource::Mcp => {
            let manifest_json = std::fs::read_to_string(plugin_dir.join(MANIFEST_FILE)).ok()?;
            if manifest_json.len() > MAX_SYNCED_MCP_MANIFEST_BYTES {
                return None;
            }
            Some(SyncedPluginSource::Mcp { manifest_json })
        }
        PluginSource::Custom => {
            let (byte_size, file_count, _) = collect_bundle_files(plugin_dir, false).ok()?;
            Some(SyncedPluginSource::Bundle { byte_size, file_count })
        }
        PluginSource::LocalDir { .. } => None,
    }
}

/// Keeps in `entry` how the plugin presents itself, for the computers and phones that have only the
/// record to go by.
fn describe(entry: &mut SyncedPlugin, manifest: &PluginManifest) {
    let description = manifest.description.trim();
    entry.name = manifest.name.clone();
    entry.icon = Some(manifest.shown_icon());
    entry.description = match description.char_indices().nth(MAX_DESCRIPTION_CHARS) {
        Some((end, _)) => format!("{}\u{2026}", description[..end].trim_end()),
        None => description.to_owned(),
    };
}

fn ensure_desired_entry<'a>(
    st: &'a mut PluginsState,
    manifest: &PluginManifest,
    source: &PluginSource,
    plugin_dir: &Path,
    own_host_id: Option<&str>,
    enabled: bool,
) -> Option<&'a mut SyncedPlugin> {
    let id = &manifest.id;
    let rec = st.record(id).cloned();
    if !is_sync_owned(source, rec.as_ref()) {
        return None;
    }
    let synced_source = to_synced_source(source, plugin_dir)?;
    let installed_hash = rec.as_ref().map(|r| r.installed_hash.clone()).unwrap_or_default();
    let entry = st.desired_or_default(id);
    if entry.updated_ms == 0 || entry.deleted {
        let prev = entry.updated_ms.max(entry.purged_ms);
        let ts = bump_ms(prev);
        entry.updated_ms = ts;
        entry.purged_ms = entry.purged_ms.max(if entry.deleted { ts } else { 0 });
        entry.source = Some(synced_source);
        describe(entry, manifest);
        entry.installed_hash = installed_hash;
        entry.platforms = normalize_platforms(&manifest.platforms);
        entry.schedule_host = if manifest.runs_on_one_host() { own_host_id.map(str::to_owned) } else { None };
        entry.enabled = enabled;
        entry.deleted = false;
        entry.normalize();
    } else {
        if entry.source.is_none() {
            entry.source = Some(synced_source);
        }
        if entry.platforms.is_empty() && !manifest.platforms.is_empty() {
            entry.platforms = normalize_platforms(&manifest.platforms);
        }
        if manifest.runs_on_one_host()
            && entry.schedule_host.is_none()
            && let Some(owner) = own_host_id
        {
            entry.schedule_host = Some(owner.to_owned());
        }
    }
    Some(entry)
}

impl PluginManager {
    /// Seeds `synced_desired` with `updated_ms = 1` for pre-existing portable user plugins on
    /// upgrade, while leaving untouched auto-seeded disabled built-ins (`preview-tunnel`) at `0`
    /// so a fresh host never overrides or resurrects fleet state.
    pub(in crate::host::plugins) fn migrate_legacy_sync_state(&self) {
        let slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        let seeded: std::collections::HashSet<&str> = builtin::seeded_ids().collect();
        let mut changed = false;
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        for slot in slots {
            let id = &slot.manifest.id;
            let source = match st.record(id).map(|r| r.source.clone()) {
                Some(s) => s,
                None if builtin::is_built_in(id) => PluginSource::BuiltIn,
                // Record-less non-builtin slots stay local-only rather than migrating retroactively.
                None => continue,
            };
            // Never migrate pre-existing `Custom` or `LocalDir` plugins retroactively: only
            // `Custom` plugins installed or explicitly shared after this change get synced.
            if matches!(source, PluginSource::Custom | PluginSource::LocalDir { .. }) {
                continue;
            }
            if st.record(id).is_some_and(|r| r.updated_ms > 0) || st.desired(id).is_some() {
                continue;
            }
            let overrides = slot.storage.raw_config_overrides();
            let has_secret = self.has_plugin_secrets(id);
            let is_untouched_seeded =
                seeded.contains(id.as_str()) && !slot.enabled && overrides.is_empty() && !has_secret;
            if is_untouched_seeded {
                continue;
            }
            let Some(synced_source) = to_synced_source(&source, &slot.dir) else {
                continue;
            };
            let installed_hash = {
                let existing = st.record(id).map(|r| r.installed_hash.clone()).unwrap_or_default();
                if existing.is_empty() { hash_plugin_dir(&slot.dir).unwrap_or_default() } else { existing }
            };
            let mut config = BTreeMap::new();
            for (k, v) in overrides.into_iter().filter(|(k, _)| !slot.manifest.keeps_config_here(k)) {
                config.insert(k, SyncedConfigValue { updated_ms: 1, value: v });
            }
            let mut secrets = BTreeMap::new();
            for sec in &slot.manifest.secrets {
                if self.secrets.is_configured(id, &sec.key) {
                    secrets.insert(
                        sec.key.clone(),
                        SyncedSecretMeta { updated_ms: 1, configured: true, secret_version: 1 },
                    );
                }
            }
            let rec = st.record_mut(id);
            rec.updated_ms = 1;
            rec.source = source;
            rec.synced_origin = true;
            if rec.installed_hash.is_empty() {
                rec.installed_hash = installed_hash.clone();
            }
            for k in config.keys() {
                rec.config_updated_ms.insert(k.clone(), 1);
            }
            for k in secrets.keys() {
                rec.secrets.insert(
                    k.clone(),
                    StoredSecretSync { updated_ms: 1, configured: true, secret_version: 1, local_secret_version: 1 },
                );
            }
            let mut entry = SyncedPlugin {
                updated_ms: 1,
                source: Some(synced_source),
                installed_hash,
                platforms: normalize_platforms(&slot.manifest.platforms),
                schedule_host: slot.manifest.runs_on_one_host().then(|| self.own_host_id()).flatten(),
                enabled: slot.enabled,
                config,
                secrets,
                ..SyncedPlugin::default()
            };
            describe(&mut entry, &slot.manifest);
            *st.desired_or_default(id) = entry;
            changed = true;
        }
        if changed {
            let _ = st.save(&self.plugins_root);
        }
    }

    /// Adds the icon and the description to records from before they kept them. The record is made just
    /// later than it was, so that it spreads and yet any change made to it elsewhere since still wins.
    pub(in crate::host::plugins) fn describe_older_records(&self) {
        let slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        let mut changed = false;
        for slot in slots {
            let id = &slot.manifest.id;
            let source = self.resolved_source(&slot);
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if !is_sync_owned(&source, st.record(id)) {
                continue;
            }
            let Some(entry) = st.desired_mut(id).filter(|p| p.updated_ms > 0 && !p.deleted && p.icon.is_none()) else {
                continue;
            };
            describe(entry, &slot.manifest);
            entry.updated_ms += 1;
            let ts = entry.updated_ms;
            if st.record(id).is_some() {
                let rec = st.record_mut(id);
                rec.updated_ms = rec.updated_ms.max(ts);
            }
            changed = true;
        }
        if changed {
            let _ = self.state.lock().unwrap_or_else(|p| p.into_inner()).save(&self.plugins_root);
        }
    }

    /// Returns this host's stable cryptographic identifier (`HostId`), or `None` if `host.key`
    /// has not been generated yet.
    pub(in crate::host::plugins) fn own_host_id(&self) -> Option<String> {
        #[cfg(test)]
        if let Some(id) = self.host_id_override.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Some(id);
        }
        icebow_link::own_host(&self.icebow_home).map(|id| id.0)
    }

    #[cfg(test)]
    pub(in crate::host::plugins) fn set_test_host_id(&self, id: &str) {
        *self.host_id_override.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.to_owned());
    }

    /// Returns whether this host owns global `schedules` for `id`.
    /// When `schedule_host` is unset on a synced plugin and this host has a stable `HostId`, it
    /// claims ownership so schedules converge to a single owner instead of firing on every host.
    pub(in crate::host::plugins) fn owns_schedules(&self, id: &str) -> bool {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = st.desired_mut(id) else {
            return true;
        };
        if entry.deleted {
            return false;
        }
        if let Some(owner_id) = entry.schedule_host.as_deref().filter(|s| !s.trim().is_empty()) {
            return self.own_host_id().as_deref() == Some(owner_id);
        }
        let Some(own_id) = self.own_host_id() else {
            return true;
        };
        let ts = bump_ms(entry.updated_ms);
        entry.updated_ms = ts;
        entry.schedule_host = Some(own_id);
        if let Some(rec) = st.record(id).cloned() {
            let mut next = rec;
            next.updated_ms = next.updated_ms.max(ts);
            *st.record_mut(id) = next;
        }
        let _ = st.save(&self.plugins_root);
        drop(st);
        self.shared.tell(Change::Settings);
        true
    }

    /// Whether the person has another of the paired computers run the schedules of `id`. Unlike
    /// [`Self::owns_schedules`] this claims nothing.
    pub(in crate::host::plugins) fn runs_schedules_elsewhere(&self, id: &str) -> bool {
        let owner = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.desired(id).filter(|entry| !entry.deleted).and_then(|entry| entry.schedule_host.clone())
        };
        owner.filter(|owner| !owner.trim().is_empty()).is_some_and(|owner| self.own_host_id() != Some(owner))
    }

    pub(in crate::host::plugins) fn record_local_install_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        installed_hash: &str,
        own_host_id: Option<&str>,
        enabled: bool,
        plugin_dir: &Path,
    ) {
        let id = &manifest.id;
        let Some(synced_source) = to_synced_source(source, plugin_dir) else {
            return;
        };
        let prev =
            st.record(id).map_or(0, |r| r.updated_ms).max(st.desired(id).map_or(0, |p| p.updated_ms.max(p.purged_ms)));
        let was_deleted = st.desired(id).is_some_and(|p| p.deleted);
        let ts = bump_ms(prev);
        let rec = st.record_mut(id);
        rec.updated_ms = ts;
        rec.synced_origin = true;
        let entry = st.desired_or_default(id);
        entry.updated_ms = ts;
        entry.source = Some(synced_source);
        describe(entry, manifest);
        entry.installed_hash = installed_hash.to_owned();
        entry.platforms = normalize_platforms(&manifest.platforms);
        if manifest.runs_on_one_host() {
            if entry.schedule_host.is_none() || was_deleted {
                entry.schedule_host = own_host_id.map(str::to_owned);
            }
        } else {
            entry.schedule_host = None;
        }
        entry.enabled = enabled;
        entry.deleted = false;
        if was_deleted {
            // Re-installing after a delete advances `purged_ms` so older offline config/secret
            // writes cannot resurrect.
            entry.purged_ms = entry.purged_ms.max(ts);
            entry.config.clear();
            entry.secrets.clear();
            entry.notices = SyncedBool::default();
            entry.webhook_inbox = None;
        }
        entry.normalize();
    }

    pub(in crate::host::plugins) fn record_local_enabled_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        plugin_dir: &Path,
        own_host_id: Option<&str>,
        enabled: bool,
    ) {
        let id = &manifest.id;
        let prev = st.record(id).map_or(0, |r| r.updated_ms).max(st.desired(id).map_or(0, |p| p.updated_ms));
        let ts = bump_ms(prev);
        if let Some(entry) = ensure_desired_entry(st, manifest, source, plugin_dir, own_host_id, enabled) {
            entry.updated_ms = entry.updated_ms.max(ts);
            entry.enabled = enabled;
            let final_ts = entry.updated_ms;
            st.record_mut(id).updated_ms = final_ts;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host::plugins) fn record_local_config_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        plugin_dir: &Path,
        own_host_id: Option<&str>,
        enabled: bool,
        key: &str,
        value: Value,
    ) {
        let id = &manifest.id;
        let prev = st
            .record(id)
            .and_then(|r| r.config_updated_ms.get(key).copied())
            .unwrap_or(0)
            .max(st.desired(id).and_then(|p| p.config.get(key)).map_or(0, |c| c.updated_ms))
            .max(st.desired(id).map_or(0, |p| p.purged_ms));
        let ts = bump_ms(prev);
        if let Some(entry) = ensure_desired_entry(st, manifest, source, plugin_dir, own_host_id, enabled) {
            let final_ts = ts.max(entry.purged_ms.saturating_add(1));
            entry.config.insert(key.to_owned(), SyncedConfigValue { updated_ms: final_ts, value });
            let rec_ts = entry.updated_ms;
            let rec = st.record_mut(id);
            rec.updated_ms = rec.updated_ms.max(rec_ts);
            rec.config_updated_ms.insert(key.to_owned(), final_ts);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host::plugins) fn record_local_tool_auto_allow_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        plugin_dir: &Path,
        own_host_id: Option<&str>,
        enabled: bool,
        tool: &str,
        auto_allow: bool,
    ) {
        let id = &manifest.id;
        let prev = st
            .record(id)
            .and_then(|r| r.tool_auto_allow_updated_ms.get(tool).copied())
            .unwrap_or(0)
            .max(st.desired(id).and_then(|p| p.tool_auto_allow.get(tool)).map_or(0, |c| c.updated_ms))
            .max(st.desired(id).map_or(0, |p| p.purged_ms));
        let ts = bump_ms(prev);
        if let Some(entry) = ensure_desired_entry(st, manifest, source, plugin_dir, own_host_id, enabled) {
            let final_ts = ts.max(entry.purged_ms.saturating_add(1));
            entry
                .tool_auto_allow
                .insert(tool.to_owned(), SyncedConfigValue { updated_ms: final_ts, value: Value::Bool(auto_allow) });
            let rec_ts = entry.updated_ms;
            let rec = st.record_mut(id);
            rec.updated_ms = rec.updated_ms.max(rec_ts);
            rec.tool_auto_allow_updated_ms.insert(tool.to_owned(), final_ts);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host::plugins) fn record_local_notices_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        plugin_dir: &Path,
        own_host_id: Option<&str>,
        enabled: bool,
        notices_enabled: bool,
    ) {
        let id = &manifest.id;
        let prev = st
            .record(id)
            .map_or(0, |r| r.notices_updated_ms)
            .max(st.desired(id).map_or(0, |p| p.notices.updated_ms.max(p.purged_ms)));
        let ts = bump_ms(prev);
        if let Some(entry) = ensure_desired_entry(st, manifest, source, plugin_dir, own_host_id, enabled) {
            let final_ts = ts.max(entry.purged_ms.saturating_add(1));
            entry.notices = SyncedBool { updated_ms: final_ts, value: notices_enabled };
            let rec_ts = entry.updated_ms;
            let rec = st.record_mut(id);
            rec.updated_ms = rec.updated_ms.max(rec_ts);
            rec.notices_updated_ms = final_ts;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::host::plugins) fn record_local_secret_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        plugin_dir: &Path,
        own_host_id: Option<&str>,
        enabled: bool,
        key: &str,
        configured: bool,
    ) {
        let id = &manifest.id;
        let prev_rec = st.record(id).and_then(|r| r.secrets.get(key).cloned()).unwrap_or_default();
        let prev_des = st.desired(id).and_then(|p| p.secrets.get(key).cloned()).unwrap_or_default();
        let prev_ts = prev_rec.updated_ms.max(prev_des.updated_ms).max(st.desired(id).map_or(0, |p| p.purged_ms));
        let ts = bump_ms(prev_ts);
        let next_version =
            if configured { prev_rec.secret_version.max(prev_des.secret_version).saturating_add(1).max(1) } else { 0 };
        if let Some(entry) = ensure_desired_entry(st, manifest, source, plugin_dir, own_host_id, enabled) {
            let final_ts = ts.max(entry.purged_ms.saturating_add(1));
            entry.secrets.insert(
                key.to_owned(),
                SyncedSecretMeta { updated_ms: final_ts, configured, secret_version: next_version },
            );
            let rec_ts = entry.updated_ms;
            let rec = st.record_mut(id);
            rec.updated_ms = rec.updated_ms.max(rec_ts);
            rec.secrets.insert(
                key.to_owned(),
                StoredSecretSync {
                    updated_ms: final_ts,
                    configured,
                    secret_version: next_version,
                    local_secret_version: next_version,
                },
            );
        }
    }

    pub(in crate::host::plugins) fn record_local_webhook_inbox_in(
        st: &mut PluginsState,
        manifest: &PluginManifest,
        source: &PluginSource,
        plugin_dir: &Path,
        own_host_id: Option<&str>,
        enabled: bool,
        configured: bool,
    ) {
        let id = &manifest.id;
        let prev_rec = st.record(id).and_then(|r| r.webhook_inbox.clone()).unwrap_or_default();
        let prev_des = st.desired(id).and_then(|p| p.webhook_inbox.clone()).unwrap_or_default();
        let prev_ts = prev_rec.updated_ms.max(prev_des.updated_ms).max(st.desired(id).map_or(0, |p| p.purged_ms));
        let ts = bump_ms(prev_ts);
        let next_version =
            if configured { prev_rec.secret_version.max(prev_des.secret_version).saturating_add(1).max(1) } else { 0 };
        if let Some(entry) = ensure_desired_entry(st, manifest, source, plugin_dir, own_host_id, enabled) {
            let final_ts = ts.max(entry.purged_ms.saturating_add(1));
            entry.webhook_inbox =
                Some(SyncedSecretMeta { updated_ms: final_ts, configured, secret_version: next_version });
            let rec_ts = entry.updated_ms;
            let rec = st.record_mut(id);
            rec.updated_ms = rec.updated_ms.max(rec_ts);
            rec.webhook_inbox = Some(StoredSecretSync {
                updated_ms: final_ts,
                configured,
                secret_version: next_version,
                local_secret_version: next_version,
            });
        }
    }

    pub(in crate::host::plugins) fn record_local_remove_in(st: &mut PluginsState, id: &str) {
        let prev = st.desired(id).map_or(0, |p| p.updated_ms.max(p.purged_ms));
        let ts = bump_ms(prev);
        *st.desired_or_default(id) = SyncedPlugin {
            updated_ms: ts,
            source: None,
            name: String::new(),
            icon: None,
            description: String::new(),
            installed_hash: String::new(),
            platforms: Vec::new(),
            schedule_host: None,
            enabled: false,
            deleted: true,
            purged_ms: ts,
            config: BTreeMap::new(),
            tool_auto_allow: BTreeMap::new(),
            secrets: BTreeMap::new(),
            notices: SyncedBool::default(),
            webhook_inbox: None,
        };
    }

    /// Returns the host's non-secret LWW snapshot for `SharedConfig.plugins`.
    pub(crate) fn synced_snapshot(&self) -> BTreeMap<String, SyncedPlugin> {
        let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.desired_iter()
            .filter(|(id, p)| valid_plugin_id(id) && p.updated_ms > 0)
            .map(|(id, p)| (id.clone(), p.clone()))
            .collect()
    }

    /// Returns transient or error states from cross-computer reconciliation (keyed by plugin id).
    pub(crate) fn sync_states(&self) -> BTreeMap<String, PluginSyncState> {
        self.sync_states.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_sync_state(&self, id: &str, next: PluginSyncState) {
        if next != PluginSyncState::HashMismatch {
            self.hash_mismatch_hashes.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        }
        let mut guard = self.sync_states.lock().unwrap_or_else(|p| p.into_inner());
        if guard.get(id) != Some(&next) {
            guard.insert(id.to_owned(), next);
            drop(guard);
            self.shared.tell(Change::Settings);
        }
    }

    fn set_hash_mismatch(&self, id: &str, expected_hash: &str) {
        self.hash_mismatch_hashes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_owned(), expected_hash.trim().to_ascii_lowercase());
        self.set_sync_state(id, PluginSyncState::HashMismatch);
    }

    fn is_hash_mismatch_for(&self, id: &str, expected_hash: &str) -> bool {
        let want = expected_hash.trim();
        if want.is_empty() {
            return false;
        }
        let recorded = self
            .hash_mismatch_hashes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .is_some_and(|h| h.eq_ignore_ascii_case(want));
        recorded
            && self.sync_states.lock().unwrap_or_else(|p| p.into_inner()).get(id)
                == Some(&PluginSyncState::HashMismatch)
    }

    pub(in crate::host::plugins) fn clear_sync_state(&self, id: &str) {
        self.hash_mismatch_hashes.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        let mut guard = self.sync_states.lock().unwrap_or_else(|p| p.into_inner());
        if guard.remove(id).is_some() {
            drop(guard);
            self.shared.tell(Change::Settings);
        }
    }

    /// Synchronously merges incoming `SharedConfig.plugins` metadata and deletion tombstones,
    /// immediately clearing any remotely-unset secrets and waking the async reconciler.
    #[allow(dead_code)]
    pub(crate) fn apply_synced(&self, incoming: &BTreeMap<String, SyncedPlugin>) -> Result<bool> {
        self.apply_synced_with_policy(incoming, true)
    }

    pub(crate) fn apply_synced_with_policy(
        &self,
        incoming: &BTreeMap<String, SyncedPlugin>,
        allow_privileged: bool,
    ) -> Result<bool> {
        let mut changed = false;
        let mut secrets_to_clear: Vec<(String, String)> = Vec::new();
        let mut ownership_changed: Vec<String> = Vec::new();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            for (id, raw_value) in incoming {
                if !valid_plugin_id(id) || raw_value.updated_ms == 0 {
                    continue;
                }
                if let Some(SyncedPluginSource::Mcp { ref manifest_json }) = raw_value.source
                    && manifest_json.len() > MAX_SYNCED_MCP_MANIFEST_BYTES
                {
                    continue;
                }
                let mut value = raw_value.clone();
                if !allow_privileged
                    && !value.deleted
                    && value.source.as_ref().is_some_and(|src| !matches!(src, SyncedPluginSource::BuiltIn))
                {
                    match st.desired(id) {
                        None => continue,
                        Some(existing) => {
                            if existing.source != value.source
                                || !existing.installed_hash.eq_ignore_ascii_case(&value.installed_hash)
                            {
                                value.source = existing.source.clone();
                                value.installed_hash = existing.installed_hash.clone();
                            }
                        }
                    }
                }
                let prev_owner = st.desired(id).and_then(|d| d.schedule_host.clone());
                let entry_changed = match st.desired_mut(id) {
                    None => {
                        let mut entry = value;
                        entry.normalize();
                        *st.desired_or_default(id) = entry;
                        true
                    }
                    Some(current) => current.merge(&value),
                };
                if entry_changed {
                    changed = true;
                    if st.desired(id).and_then(|d| d.schedule_host.clone()) != prev_owner {
                        ownership_changed.push(id.clone());
                    }
                }
                let desired = st.desired(id).cloned().unwrap_or_default();
                if !desired.deleted
                    && let Some(rec) = st.record(id).cloned()
                {
                    let mut updated_rec = rec;
                    let mut rec_changed = false;
                    for (key, sm) in &desired.secrets {
                        let local = updated_rec.secrets.entry(key.clone()).or_default();
                        if sm.updated_ms > local.updated_ms {
                            local.updated_ms = sm.updated_ms;
                            local.configured = sm.configured;
                            local.secret_version = if sm.configured { sm.secret_version } else { 0 };
                            if !sm.configured {
                                local.local_secret_version = 0;
                                secrets_to_clear.push((id.clone(), key.clone()));
                            }
                            rec_changed = true;
                        }
                    }
                    if let Some(wm) = &desired.webhook_inbox {
                        let local = updated_rec.webhook_inbox.get_or_insert_with(StoredSecretSync::default);
                        if wm.updated_ms > local.updated_ms {
                            local.updated_ms = wm.updated_ms;
                            local.configured = wm.configured;
                            local.secret_version = if wm.configured { wm.secret_version } else { 0 };
                            if !wm.configured {
                                local.local_secret_version = 0;
                            }
                            rec_changed = true;
                        }
                    }
                    if rec_changed {
                        *st.record_mut(id) = updated_rec;
                        changed = true;
                    }
                }
            }
            if changed {
                st.save(&self.plugins_root)?;
            }
        }
        for (plugin_id, key) in secrets_to_clear {
            let _ = self.secrets.set(&plugin_id, &key, None);
            if let Ok(slot) = self.get_slot(&plugin_id) {
                slot.secret_gen.fetch_add(1, Ordering::SeqCst);
            }
        }
        for plugin_id in ownership_changed {
            self.refresh_host_ownership(&plugin_id);
        }
        if changed {
            self.sync_notify.notify_one();
        }
        Ok(changed)
    }

    /// Spawns the background reconciler that applies persisted `synced_desired` installs, updates,
    /// toggles, config values, and tombstones without blocking `Call::SyncConfig`.
    pub(in crate::host::plugins) fn spawn_sync_reconciler(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let notify = self.sync_notify.clone();
        let stop = self.update_stop.clone();
        tokio::spawn(async move {
            // Startup pass to catch up on any installs interrupted before restart.
            loop {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Some(mgr) = weak.upgrade() else { break };
                let has_retryable = mgr.reconcile_synced_once().await;
                drop(mgr);
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                if has_retryable {
                    tokio::select! {
                        () = notify.notified() => {}
                        () = tokio::time::sleep(SYNC_RETRY_INTERVAL) => {}
                    }
                } else {
                    notify.notified().await;
                }
            }
        });
    }

    /// Runs one reconciliation pass over `synced_desired`. Returns `true` if any entry is in a
    /// retryable `Failed` state.
    pub(crate) async fn reconcile_synced_once(&self) -> bool {
        self.reconcile_synced_with_policy(FetchPolicy::Strict).await
    }

    pub(in crate::host::plugins) async fn reconcile_synced_with_policy(&self, policy: FetchPolicy) -> bool {
        let _guard = self.sync_reconcile_lock.lock().await;
        let desired_map = self.synced_snapshot();
        let mut any_retryable = false;
        let mut any_changed = false;
        for (id, desired) in desired_map {
            if self.update_stop.load(Ordering::SeqCst) {
                break;
            }
            match self.reconcile_one(&id, &desired, policy).await {
                ReconcileOutcome::Unchanged => {}
                ReconcileOutcome::Changed => any_changed = true,
                ReconcileOutcome::RetryableFailure => any_retryable = true,
            }
        }
        if any_changed {
            self.shared.tell(Change::Settings);
        }
        any_retryable
    }

    async fn reconcile_one(&self, id: &str, desired: &SyncedPlugin, policy: FetchPolicy) -> ReconcileOutcome {
        // Re-check latest desired timestamp before acting so a concurrent local edit isn't clobbered.
        let latest_ts = self.state.lock().unwrap_or_else(|p| p.into_inner()).desired(id).map_or(0, |p| p.updated_ms);
        if latest_ts > desired.updated_ms {
            return ReconcileOutcome::Unchanged;
        }

        let current_slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(id).cloned();

        if desired.deleted {
            let Some(slot) = current_slot else {
                self.clear_sync_state(id);
                return ReconcileOutcome::Unchanged;
            };
            let source = self.resolved_source(&slot);
            let rec = self.state.lock().unwrap_or_else(|p| p.into_inner()).record(id).cloned();
            // Never delete a local-only or unsynced plugin (`LocalDir` or legacy `Custom`).
            if !is_sync_owned(&source, rec.as_ref()) {
                self.clear_sync_state(id);
                return ReconcileOutcome::Unchanged;
            }
            return match self.remove_inner(id, false).await {
                Ok(true) => ReconcileOutcome::Changed,
                Ok(false) => ReconcileOutcome::Unchanged,
                Err(why) => {
                    self.set_sync_state(id, PluginSyncState::Failed { message: format!("{why:#}") });
                    ReconcileOutcome::RetryableFailure
                }
            };
        }

        if !is_supported_here(id, desired) {
            self.set_sync_state(id, PluginSyncState::UnsupportedPlatform);
            return ReconcileOutcome::Unchanged;
        }

        let Some(ref desired_source) = desired.source else {
            return ReconcileOutcome::Unchanged;
        };
        if matches!(desired_source, SyncedPluginSource::Unknown) {
            self.set_sync_state(id, PluginSyncState::Unsupported);
            return ReconcileOutcome::Unchanged;
        }

        let mut changed = false;
        let (local_hash, local_override, local_rec) = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let rec = st.record(id).cloned();
            match &rec {
                Some(r) => (r.installed_hash.clone(), r.local_enabled_override, rec),
                None => (String::new(), None, None),
            }
        };
        let effective_enabled = local_override.unwrap_or(desired.enabled);

        // Install if missing, or refresh if a non-builtin plugin's approved hash changed.
        let needs_install = match &current_slot {
            None => true,
            Some(slot) if !is_sync_owned(&self.resolved_source(slot), local_rec.as_ref()) => {
                // Never overwrite a local-only or unsynced `Custom` plugin sharing the same ID.
                self.set_sync_state(id, PluginSyncState::IdConflict);
                return ReconcileOutcome::Unchanged;
            }
            Some(_) => match desired_source {
                SyncedPluginSource::BuiltIn => false,
                _ => !desired.installed_hash.is_empty() && !local_hash.eq_ignore_ascii_case(&desired.installed_hash),
            },
        };

        if needs_install {
            if self.is_hash_mismatch_for(id, &desired.installed_hash) {
                return ReconcileOutcome::Unchanged;
            }
            if matches!(desired_source, SyncedPluginSource::Bundle { .. }) {
                self.set_sync_state(id, PluginSyncState::WaitingForSource);
                return ReconcileOutcome::Unchanged;
            }
            self.set_sync_state(id, PluginSyncState::Installing);
            let res = self
                .install_synced_source(id, desired_source, &desired.installed_hash, effective_enabled, policy)
                .await;
            match res {
                Ok(()) => {
                    self.clear_sync_state(id);
                    changed = true;
                }
                Err(why) => {
                    let msg = format!("{why:#}");
                    if msg.contains(HASH_MISMATCH_PREFIX) {
                        self.set_hash_mismatch(id, &desired.installed_hash);
                        return ReconcileOutcome::Unchanged;
                    }
                    self.set_sync_state(id, PluginSyncState::Failed { message: msg });
                    return ReconcileOutcome::RetryableFailure;
                }
            }
        } else {
            self.clear_sync_state(id);
        }

        // Sync enabled/disabled state (respecting any host-local override).
        let slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(id).cloned();
        let Some(slot) = slot else {
            return if changed { ReconcileOutcome::Changed } else { ReconcileOutcome::Unchanged };
        };
        if slot.enabled != effective_enabled {
            if let Err(why) = self.set_enabled_inner(id, effective_enabled, false).await {
                self.set_sync_state(id, PluginSyncState::Failed { message: format!("{why:#}") });
                return ReconcileOutcome::RetryableFailure;
            }
            changed = true;
        }

        // Sync per-key config values.
        let local_cfg_ts: BTreeMap<String, u64> = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .record(id)
            .map(|r| r.config_updated_ms.clone())
            .unwrap_or_default();
        for (key, scv) in &desired.config {
            let have_ts = local_cfg_ts.get(key).copied().unwrap_or(0);
            if scv.updated_ms <= have_ts {
                continue;
            }
            if !slot.manifest.config.iter().any(|f| f.key == *key && !f.per_computer) {
                continue;
            }
            if self.set_config_inner(id, key, scv.value.clone(), Some(scv.updated_ms)).await.is_ok() {
                changed = true;
            }
        }

        // Sync per-tool auto-allow overrides.
        let local_tool_ts: BTreeMap<String, u64> = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .record(id)
            .map(|r| r.tool_auto_allow_updated_ms.clone())
            .unwrap_or_default();
        for (tool, scv) in &desired.tool_auto_allow {
            let have_ts = local_tool_ts.get(tool).copied().unwrap_or(0);
            if scv.updated_ms <= have_ts {
                continue;
            }
            let Some(auto_allow) = scv.value.as_bool() else {
                continue;
            };
            if self.set_tool_auto_allow_inner(id, tool, auto_allow, Some(scv.updated_ms)).is_ok() {
                changed = true;
            }
        }

        // Sync per-plugin Notices toggle.
        let local_notices_ts =
            self.state.lock().unwrap_or_else(|p| p.into_inner()).record(id).map_or(0, |r| r.notices_updated_ms);
        if desired.notices.updated_ms > local_notices_ts
            && slot.manifest.can(NOTICES)
            && self.set_notices_enabled_inner(id, desired.notices.value, Some(desired.notices.updated_ms)).is_ok()
        {
            changed = true;
        }

        // Claim single-host ownership when unset so synced schedules, webhooks, and persistent
        // listeners never double-run across paired computers.
        if slot.manifest.runs_on_one_host() && desired.schedule_host.as_deref().is_none_or(str::is_empty) {
            let _ = self.owns_schedules(id);
        }
        if slot.manifest.runs_on_one_host() {
            self.refresh_host_ownership(id);
        }

        // Keep local record's `updated_ms` and desired secret metadata aligned with `desired`.
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(rec) = st.record(id).cloned() {
                let mut next = rec;
                let mut rec_changed = false;
                if next.updated_ms < desired.updated_ms {
                    next.updated_ms = desired.updated_ms;
                    rec_changed = true;
                }
                for (key, sm) in &desired.secrets {
                    let local = next.secrets.entry(key.clone()).or_default();
                    if sm.updated_ms > local.updated_ms {
                        local.updated_ms = sm.updated_ms;
                        local.configured = sm.configured;
                        local.secret_version = if sm.configured { sm.secret_version } else { 0 };
                        if !sm.configured {
                            local.local_secret_version = 0;
                        }
                        rec_changed = true;
                    }
                }
                if let Some(wm) = &desired.webhook_inbox {
                    let local = next.webhook_inbox.get_or_insert_with(StoredSecretSync::default);
                    if wm.updated_ms > local.updated_ms {
                        local.updated_ms = wm.updated_ms;
                        local.configured = wm.configured;
                        local.secret_version = if wm.configured { wm.secret_version } else { 0 };
                        if !wm.configured {
                            local.local_secret_version = 0;
                        }
                        rec_changed = true;
                    }
                }
                if rec_changed {
                    *st.record_mut(id) = next;
                    let _ = st.save(&self.plugins_root);
                }
            }
        }

        if changed { ReconcileOutcome::Changed } else { ReconcileOutcome::Unchanged }
    }

    async fn install_synced_source(
        &self,
        id: &str,
        source: &SyncedPluginSource,
        expected_hash: &str,
        enabled: bool,
        policy: FetchPolicy,
    ) -> Result<()> {
        match source {
            SyncedPluginSource::BuiltIn => {
                if !builtin::is_built_in(id) {
                    bail!("Built-in plugin `{id}` is not bundled in this version of Icebow.");
                }
                self.install_built_in_inner(id, enabled, false).await?;
                Ok(())
            }
            SyncedPluginSource::GitHub { repo, subdir } => {
                let ps = PluginSource::GitHub { repo: repo.clone(), subdir: subdir.clone() };
                self.install_from_remote_inner(ps, policy, enabled, Some(id), Some(expected_hash), false).await?;
                Ok(())
            }
            SyncedPluginSource::RemoteUrl { url } => {
                let ps = PluginSource::RemoteUrl { url: url.clone() };
                self.install_from_remote_inner(ps, policy, enabled, Some(id), Some(expected_hash), false).await?;
                Ok(())
            }
            SyncedPluginSource::Mcp { manifest_json } => {
                if manifest_json.len() > MAX_SYNCED_MCP_MANIFEST_BYTES {
                    bail!("Synced MCP manifest for `{id}` exceeds {MAX_SYNCED_MCP_MANIFEST_BYTES} bytes.");
                }
                std::fs::create_dir_all(&self.plugins_root)?;
                let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
                let staging = self.plugins_root.join(format!(".sync-mcp-{id}-{}-{seq}", std::process::id()));
                let _ = std::fs::remove_dir_all(&staging);
                std::fs::create_dir_all(&staging)?;
                std::fs::write(staging.join(MANIFEST_FILE), manifest_json)?;
                let res = async {
                    let parsed = PluginManifest::load(&staging)?;
                    if parsed.tier != PluginTier::Mcp {
                        bail!("Synced MCP manifest for `{id}` must declare tier `mcp`.");
                    }
                    if parsed.id != id {
                        bail!("Synced MCP manifest id `{}` does not match `{id}`.", parsed.id);
                    }
                    let want = expected_hash.trim();
                    if !want.is_empty() {
                        let actual = hash_plugin_dir(&staging)?;
                        if !actual.eq_ignore_ascii_case(want) {
                            bail!("{HASH_MISMATCH_PREFIX} expected {want}, got {actual}");
                        }
                    }
                    self.install_from_dir_inner(&staging, PluginSource::Mcp, enabled, Some(id), false).await?;
                    Ok(())
                }
                .await;
                let _ = std::fs::remove_dir_all(&staging);
                res
            }
            SyncedPluginSource::Bundle { .. } | SyncedPluginSource::Unknown => {
                bail!("Unsupported plugin source.")
            }
        }
    }

    /// Exports a custom/shared plugin's directory files for in-memory relay over `icebow/2`.
    pub(crate) fn export_bundle(&self, id: &str, expected_hash: &str) -> Result<PluginBundle> {
        let id = id.trim();
        let want = expected_hash.trim();
        if !valid_plugin_id(id) || want.is_empty() {
            bail!("Invalid plugin bundle export request.");
        }
        let slot = self.get_slot(id)?;
        let source = self.resolved_source(&slot);
        let exportable = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            source == PluginSource::Custom
                && st.record(id).is_some_and(|r| r.synced_origin)
                && st
                    .desired(id)
                    .is_some_and(|d| !d.deleted && matches!(d.source, Some(SyncedPluginSource::Bundle { .. })))
        };
        if !exportable {
            bail!("Plugin `{id}` is not a shared bundle plugin.");
        }
        let actual = hash_plugin_dir(&slot.dir)?;
        if !actual.eq_ignore_ascii_case(want) {
            bail!("Plugin `{id}` hash changed before export.");
        }
        let (_, _, files) = collect_bundle_files(&slot.dir, true)?;
        Ok(PluginBundle { plugin: id.to_owned(), expected_hash: actual, files })
    }

    /// Imports a custom/shared plugin bundle relayed from a paired host, verifying matching synced
    /// metadata, platform compatibility, size/path bounds, and SHA-256 content hash before install.
    pub(crate) async fn import_bundle(&self, bundle: PluginBundle) -> Result<bool> {
        let id = bundle.plugin.trim().to_owned();
        let want = bundle.expected_hash.trim().to_owned();
        if !valid_plugin_id(&id) || want.is_empty() {
            bail!("Invalid plugin bundle.");
        }
        let (desired, local_override, local_hash) = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let desired = st.desired(&id).cloned();
            let rec = st.record(&id);
            (
                desired,
                rec.and_then(|r| r.local_enabled_override),
                rec.map(|r| r.installed_hash.clone()).unwrap_or_default(),
            )
        };
        let Some(desired) = desired.filter(|d| !d.deleted) else {
            return Ok(false);
        };
        if !matches!(desired.source, Some(SyncedPluginSource::Bundle { .. })) {
            return Ok(false);
        }
        if !is_platform_supported(&desired.platforms) {
            self.set_sync_state(&id, PluginSyncState::UnsupportedPlatform);
            return Ok(false);
        }
        if !desired.installed_hash.eq_ignore_ascii_case(&want) {
            return Ok(false);
        }
        if self.get_slot(&id).is_ok() && local_hash.eq_ignore_ascii_case(&want) {
            self.clear_sync_state(&id);
            return Ok(false);
        }
        if let Ok(existing) = self.get_slot(&id) {
            let rec = self.state.lock().unwrap_or_else(|p| p.into_inner()).record(&id).cloned();
            if !is_sync_owned(&self.resolved_source(&existing), rec.as_ref()) {
                self.set_sync_state(&id, PluginSyncState::IdConflict);
                return Ok(false);
            }
        }
        if bundle.files.len() > MAX_PLUGIN_BUNDLE_FILES {
            bail!("Plugin bundle exceeds {MAX_PLUGIN_BUNDLE_FILES} files.");
        }
        let total_bytes: usize = bundle.files.values().map(|b| b.0.len()).sum();
        if total_bytes > MAX_PLUGIN_BUNDLE_BYTES {
            bail!("Plugin bundle exceeds {} KiB.", MAX_PLUGIN_BUNDLE_BYTES / 1024);
        }

        std::fs::create_dir_all(&self.plugins_root)?;
        let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = self.plugins_root.join(format!(".sync-bundle-{id}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        let effective_enabled = local_override.unwrap_or(desired.enabled);
        let res = async {
            for (rel, bytes) in &bundle.files {
                if !is_clean_bundle_rel_path(rel) {
                    bail!("Invalid relative path `{rel}` in plugin bundle.");
                }
                let dst = staging.join(rel);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&dst, &bytes.0)?;
            }
            let actual = hash_plugin_dir(&staging)?;
            if !actual.eq_ignore_ascii_case(&want) {
                self.set_hash_mismatch(&id, &want);
                bail!("{HASH_MISMATCH_PREFIX} expected {want}, got {actual}");
            }
            let parsed = PluginManifest::load(&staging)?;
            if parsed.id != id {
                bail!("Bundled plugin id `{}` does not match `{id}`.", parsed.id);
            }
            self.install_from_dir_inner(&staging, PluginSource::Custom, effective_enabled, Some(&id), false).await?;
            {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                st.record_mut(&id).synced_origin = true;
                let _ = st.save(&self.plugins_root);
            }
            Ok(())
        }
        .await;
        let _ = std::fs::remove_dir_all(&staging);
        res?;
        self.clear_sync_state(&id);
        self.sync_notify.notify_one();
        self.shared.tell(Change::Settings);
        Ok(true)
    }

    /// Converts an installed `LocalDir` plugin into a synced `Bundle` plugin (`PluginSource::Custom`)
    /// so paired computers can download it over `icebow/2`.
    pub(crate) fn share_plugin(&self, id: &str) -> Result<PluginSummary> {
        let id = id.trim();
        let slot = self.get_slot(id)?;
        let cur_source = self.resolved_source(&slot);
        let already_synced_custom = cur_source == PluginSource::Custom
            && self.state.lock().unwrap_or_else(|p| p.into_inner()).record(id).is_some_and(|r| r.synced_origin);
        if !matches!(cur_source, PluginSource::LocalDir { .. })
            && !(cur_source == PluginSource::Custom && !already_synced_custom)
        {
            return Ok(self.slot_summary(&slot));
        }
        let (byte_size, file_count, _) = collect_bundle_files(&slot.dir, false)?;
        let installed_hash = hash_plugin_dir(&slot.dir)?;
        let own_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let rec = st.record_mut(id);
            rec.source = PluginSource::Custom;
            rec.installed_hash = installed_hash.clone();
            rec.synced_origin = true;
            Self::record_local_install_in(
                &mut st,
                &slot.manifest,
                &PluginSource::Custom,
                &installed_hash,
                own_id.as_deref(),
                slot.enabled,
                &slot.dir,
            );
            if let Some(entry) = st.desired_mut(id) {
                entry.source = Some(SyncedPluginSource::Bundle { byte_size, file_count });
            }
            if !slot.manifest.webhooks.is_empty() && self.webhooks.load_keys(id).is_some() {
                Self::record_local_webhook_inbox_in(
                    &mut st,
                    &slot.manifest,
                    &PluginSource::Custom,
                    &slot.dir,
                    own_id.as_deref(),
                    slot.enabled,
                    true,
                );
            }
            st.save(&self.plugins_root)?;
        }
        self.shared.tell(Change::Settings);
        Ok(self.slot_summary(&slot))
    }

    /// Updates which paired host owns global `schedules` for a synced plugin (empty clears ownership).
    pub(crate) fn set_schedule_host(&self, id: &str, host_id: &str) -> Result<()> {
        let id = id.trim();
        if !valid_plugin_id(id) {
            bail!("Invalid plugin id `{id}`.");
        }
        let next_owner = {
            let trimmed = host_id.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        if next_owner.is_none()
            && self.get_slot(id).is_ok_and(|slot| slot.manifest.runtime.single_host || slot.manifest.has_webhooks())
        {
            bail!("Plugin `{id}` must be assigned to a specific computer.");
        }
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            let Some(entry) = st.desired_mut(id) else {
                bail!("Plugin `{id}` is not synced across computers.");
            };
            if entry.deleted {
                bail!("Plugin `{id}` has been removed.");
            }
            let ts = bump_ms(entry.updated_ms);
            entry.updated_ms = ts;
            entry.schedule_host = next_owner;
            if let Some(rec) = st.record(id).cloned() {
                let mut next = rec;
                next.updated_ms = next.updated_ms.max(ts);
                *st.record_mut(id) = next;
            }
            st.save(&self.plugins_root)?;
        }
        self.refresh_host_ownership(id);
        self.shared.tell(Change::Settings);
        Ok(())
    }

    /// Starts or stops the plugin's outgoing webhook relay socket to match enabled + host ownership.
    pub(in crate::host::plugins) fn sync_plugin_webhook(&self, slot: &PluginSlot) {
        let owns_here = slot.enabled && !slot.manifest.webhooks.is_empty() && self.owns_schedules(&slot.manifest.id);
        self.webhooks.sync_connection(&slot.manifest.id, &slot.manifest.webhooks, slot.enabled, owns_here);
    }

    /// Recomputes `owns_host` for single-host / webhook plugins, notifies live subprocesses, and
    /// starts or stops the outgoing webhook relay socket when ownership moves across computers.
    pub(in crate::host::plugins) fn refresh_host_ownership(&self, id: &str) {
        let Ok(slot) = self.get_slot(id) else { return };
        if slot.manifest.has_webhooks() {
            self.sync_plugin_webhook(&slot);
        }
        if !slot.enabled || !slot.manifest.runtime.single_host {
            return;
        }
        let owns = self.owns_schedules(&slot.manifest.id);
        let prev = slot.owns_host.swap(owns, Ordering::SeqCst);
        if prev != owns {
            self.notify_host_ownership(slot, owns);
        }
    }

    /// Exports requested plugin secrets from this host's Keychain vault for in-memory relay to a
    /// paired host over encrypted `icebow/2`.
    pub(crate) fn export_secrets(&self, refs: &[PluginSecretRef]) -> Vec<PluginSecretEntry> {
        let mut out = Vec::new();
        for item in refs {
            let plugin = item.plugin.trim();
            let key = item.key.trim();
            if !valid_plugin_id(plugin) || key.is_empty() {
                continue;
            }
            let Ok(slot) = self.get_slot(plugin) else { continue };
            if !slot.manifest.secrets.iter().any(|s| s.key == key) {
                continue;
            }
            let version = self
                .state
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .record(plugin)
                .and_then(|r| r.secrets.get(key))
                .filter(|s| s.configured && s.local_secret_version > 0)
                .map(|s| s.local_secret_version);
            let Some(secret_version) = version else { continue };
            let Ok(Some(value)) = self.secrets.get(plugin, key) else { continue };
            if value.is_empty() {
                continue;
            }
            out.push(PluginSecretEntry { plugin: plugin.to_owned(), key: key.to_owned(), secret_version, value });
        }
        out
    }

    /// Imports plugin secrets relayed from a paired host into this host's Keychain vault, requiring
    /// matching synced metadata and secret version before accepting.
    pub(crate) fn import_secrets(&self, entries: &[PluginSecretEntry]) -> Result<bool> {
        let mut imported = false;
        for entry in entries {
            let plugin = entry.plugin.trim();
            let key = entry.key.trim();
            if !valid_plugin_id(plugin) || key.is_empty() || entry.secret_version == 0 || entry.value.is_empty() {
                continue;
            }
            let Ok(slot) = self.get_slot(plugin) else { continue };
            if !slot.manifest.secrets.iter().any(|s| s.key == key) {
                continue;
            }
            let allowed = {
                let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let desired_ok = st
                    .desired(plugin)
                    .filter(|p| !p.deleted)
                    .and_then(|p| p.secrets.get(key))
                    .is_some_and(|sm| sm.configured && sm.secret_version == entry.secret_version);
                let local_v = st.record(plugin).and_then(|r| r.secrets.get(key)).map_or(0, |s| s.local_secret_version);
                desired_ok && entry.secret_version > local_v
            };
            if !allowed {
                continue;
            }
            self.secrets.set(plugin, key, Some(&entry.value)).with_context(|| format!("store {plugin}.{key}"))?;
            {
                let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
                let desired_ts = st.desired(plugin).and_then(|p| p.secrets.get(key)).map_or(0, |sm| sm.updated_ms);
                let rec = st.record_mut(plugin);
                let sec = rec.secrets.entry(key.to_owned()).or_default();
                sec.updated_ms = sec.updated_ms.max(desired_ts);
                sec.configured = true;
                sec.secret_version = entry.secret_version;
                sec.local_secret_version = entry.secret_version;
                let _ = st.save(&self.plugins_root);
            }
            slot.secret_gen.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut guard) = slot.backend.try_lock() {
                match std::mem::take(&mut *guard) {
                    SlotBackend::None => {}
                    SlotBackend::Subprocess { proc, .. } => proc.terminate(),
                    SlotBackend::Mcp { proc: mcp, .. } => mcp.terminate(),
                    SlotBackend::McpHttp { client } => client.terminate(),
                }
            }
            imported = true;
        }
        Ok(imported)
    }
}

enum ReconcileOutcome {
    Unchanged,
    Changed,
    RetryableFailure,
}
