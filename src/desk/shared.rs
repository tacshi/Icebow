//! The settings that are the same on every computer: instructions, the person's own words, agent
//! preferences, connections and plugins. The newest edit of each wins, wherever it was made, and a
//! computer that was away catches up as it comes back.

use icebow_ground::{
    files::{self, Lasts},
    off_thread,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use icebow_proto::{
    Call, ConnectorSecretBundle, HostSettings, Instruction, MAX_PINNED_SPELLS, PluginBundle, PluginSecretRef,
    SharedConfig, SyncedAgentPrefs, SyncedPiece, SyncedPluginSource, SyncedStringList, SyncedText,
    normalize_pinned_spells, valid_pinned_spell,
};
use nsh_core::prelude::*;
use web_time::{Instant, SystemTime};

use super::Desk;
use crate::host::Host;

const SHARED_CONFIG_FILE: &str = "shared_config.json";

pub(super) fn load_shared_config(home: &Path) -> SharedConfig {
    files::read(&home.join(SHARED_CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_slice::<SharedConfig>(&text).ok())
        .unwrap_or_default()
}

fn save_shared_config(home: &Path, config: &SharedConfig) {
    if let Ok(body) = serde_json::to_string_pretty(config) {
        let _ = files::keep(&home.join(SHARED_CONFIG_FILE), format!("{body}\n").as_bytes(), Lasts::ForGood);
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(1, |since| (since.as_millis() as u64).max(1))
}

/// When an edit was made, always after `prev`, so it wins over what it replaces.
pub(crate) fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1))
}

impl Desk {
    /// Cross-device LWW reconciliation for portable user config (instructions and connection
    /// metadata), plus strictly in-memory Keychain secret relay over encrypted `icebow/2`.
    pub(super) fn watch_shared_config(self) {
        effect(move || {
            let hosts = self.hosts();
            let snapshots: Vec<(Host, PathBuf, bool, Option<HostSettings>)> = hosts
                .into_iter()
                .map(|h| {
                    let connected = h.connected();
                    let home = h.place().home().clone();
                    let settings = if connected { h.settings() } else { None };
                    (h, home, connected, settings)
                })
                .collect();
            let local_now = self.shared_config.get();
            untracked(|| {
                let mut merged = local_now.clone();
                let mut changed = false;
                for (_, _, connected, settings) in &snapshots {
                    if *connected
                        && let Some(cfg) = settings.as_ref().and_then(|s| s.shared_config.as_ref())
                        && merged.merge(cfg)
                    {
                        changed = true;
                    }
                }
                if changed {
                    self.shared_config.set(merged.clone());
                    self.persist_shared_config(merged.clone());
                }
                for (host, home, connected, settings) in &snapshots {
                    if !*connected {
                        self.last_pushed_config.with(|map| {
                            map.remove(home);
                        });
                        self.secret_sync_attempts.with(|map| {
                            map.retain(|(h, _, _), _| h != home);
                        });
                        continue;
                    }
                    let Some(mut host_cfg) = settings.as_ref().and_then(|s| s.shared_config.clone()) else { continue };
                    if host_cfg.merge(&merged) {
                        let should_push = self.last_pushed_config.with(|map| {
                            if map.get(home) == Some(&merged) {
                                false
                            } else {
                                map.insert(home.clone(), merged.clone());
                                true
                            }
                        });
                        if should_push {
                            host.ask(Call::SyncConfig { config: merged.clone() });
                        }
                    } else {
                        self.last_pushed_config.with(|map| {
                            map.remove(home);
                        });
                    }
                }

                self.relay_missing_connector_secrets(&merged, &snapshots);
                self.relay_missing_plugin_bundles(&merged, &snapshots);
            });
        });
    }

    /// Relays missing forge/OAuth secrets between connected paired hosts strictly in memory over
    /// encrypted `icebow/2`. Secrets are never persisted to `shared_config.json` or logged.
    fn relay_missing_connector_secrets(
        self,
        merged: &SharedConfig,
        snapshots: &[(Host, PathBuf, bool, Option<HostSettings>)],
    ) {
        if merged.forges.is_empty()
            && merged.oauth_apps.is_empty()
            && merged.connectors.is_empty()
            && merged.plugins.is_empty()
        {
            return;
        }
        let online: Vec<(&Host, &PathBuf, &HostSettings)> = snapshots
            .iter()
            .filter_map(|(h, home, connected, settings)| {
                (*connected).then_some(settings.as_ref()).flatten().map(|s| (h, home, s))
            })
            .collect();
        if online.len() < 2 {
            return;
        }

        const RETRY_COOLDOWN: Duration = Duration::from_secs(30);
        let now = Instant::now();
        let claim = |target_home: &PathBuf, key: String, version: u64| -> bool {
            self.secret_sync_attempts.with(|map| {
                let entry_key = (target_home.clone(), key, version);
                if let Some(prev) = map.get(&entry_key)
                    && now.duration_since(*prev) < RETRY_COOLDOWN
                {
                    return false;
                }
                map.insert(entry_key, now);
                true
            })
        };

        #[derive(Default)]
        struct Batch {
            forges: Vec<String>,
            oauth_apps: Vec<String>,
            accounts: Vec<String>,
            plugins: Vec<PluginSecretRef>,
            webhook_inboxes: Vec<String>,
        }
        let mut batches: HashMap<(PathBuf, PathBuf), (Host, Host, Batch)> = HashMap::new();
        fn enqueue<'a>(
            batches: &'a mut HashMap<(PathBuf, PathBuf), (Host, Host, Batch)>,
            src_host: Host,
            src_home: &Path,
            dst_host: Host,
            dst_home: &Path,
        ) -> &'a mut Batch {
            &mut batches
                .entry((src_home.to_path_buf(), dst_home.to_path_buf()))
                .or_insert_with(|| (src_host, dst_host, Batch::default()))
                .2
        }

        for (host_key, meta) in &merged.forges {
            if meta.deleted || !meta.has_secret || meta.secret_version == 0 {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.forge_connections.iter().any(|f| {
                    f.host == *host_key
                        && f.kind == meta.kind
                        && f.configured
                        && f.secret_version >= meta.secret_version
                })
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home {
                    continue;
                }
                // Wait until `SyncConfig` metadata has landed on `dst` so `ImportConnectorSecrets` accepts it.
                let Some(local) = dst_s.forge_connections.iter().find(|f| f.host == *host_key && f.kind == meta.kind)
                else {
                    continue;
                };
                if local.secret_version < meta.secret_version
                    && claim(dst_home, format!("forge:{host_key}"), meta.secret_version)
                {
                    enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home).forges.push(host_key.clone());
                }
            }
        }

        for (provider, meta) in &merged.oauth_apps {
            if meta.deleted || !meta.has_secret || meta.secret_version == 0 {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.oauth_apps
                    .iter()
                    .any(|a| a.provider == *provider && a.has_client_secret && a.secret_version >= meta.secret_version)
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home {
                    continue;
                }
                let Some(local) = dst_s.oauth_apps.iter().find(|a| a.provider == *provider) else { continue };
                if local.secret_version < meta.secret_version
                    && claim(dst_home, format!("app:{provider}"), meta.secret_version)
                {
                    enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home).oauth_apps.push(provider.clone());
                }
            }
        }

        for (account_id, meta) in &merged.connectors {
            if meta.deleted || meta.secret_version == 0 {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.connectors.iter().any(|c| c.id == *account_id && c.secret_version >= meta.secret_version)
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home {
                    continue;
                }
                let Some(local) = dst_s.connectors.iter().find(|c| c.id == *account_id) else { continue };
                if local.secret_version < meta.secret_version
                    && claim(dst_home, format!("acc:{account_id}"), meta.secret_version)
                {
                    enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home).accounts.push(account_id.clone());
                }
            }
        }

        for (plugin_id, meta) in &merged.plugins {
            if meta.deleted {
                continue;
            }
            for (key, sm) in &meta.secrets {
                if !sm.configured || sm.secret_version == 0 {
                    continue;
                }
                let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                    s.plugins.iter().any(|p| {
                        p.id == *plugin_id
                            && p.secrets
                                .iter()
                                .any(|sec| sec.key == *key && sec.configured && sec.secret_version >= sm.secret_version)
                    })
                }) else {
                    continue;
                };
                for (dst_h, dst_home, dst_s) in &online {
                    if dst_home == src_home {
                        continue;
                    }
                    // Wait until the plugin is installed on `dst` so `ImportConnectorSecrets` accepts it.
                    let Some(local_plugin) = dst_s.plugins.iter().find(|p| p.id == *plugin_id) else {
                        continue;
                    };
                    let Some(local_sec) = local_plugin.secrets.iter().find(|sec| sec.key == *key) else {
                        continue;
                    };
                    if local_sec.secret_version < sm.secret_version
                        && claim(dst_home, format!("plugin:{plugin_id}:{key}"), sm.secret_version)
                    {
                        enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home)
                            .plugins
                            .push(PluginSecretRef { plugin: plugin_id.clone(), key: key.clone() });
                    }
                }
            }
            if let Some(wm) = meta.webhook_inbox.as_ref().filter(|w| w.configured && w.secret_version > 0) {
                let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                    s.plugins.iter().any(|p| p.id == *plugin_id && p.webhook_inbox_version >= wm.secret_version)
                }) else {
                    continue;
                };
                for (dst_h, dst_home, dst_s) in &online {
                    if dst_home == src_home {
                        continue;
                    }
                    let Some(local_plugin) = dst_s.plugins.iter().find(|p| p.id == *plugin_id) else {
                        continue;
                    };
                    if local_plugin.webhook_inbox_version < wm.secret_version
                        && claim(dst_home, format!("webhook:{plugin_id}"), wm.secret_version)
                    {
                        enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home)
                            .webhook_inboxes
                            .push(plugin_id.clone());
                    }
                }
            }
        }

        for (_, (src_host, dst_host, batch)) in batches {
            let src_asker = src_host.asker();
            let dst_asker = dst_host.asker();
            self.owner.run(|| {
                drop(spawn(async move {
                    let _ = async {
                        let raw = src_asker
                            .answer(
                                Call::ExportConnectorSecrets {
                                    forges: batch.forges,
                                    oauth_apps: batch.oauth_apps,
                                    accounts: batch.accounts,
                                    plugins: batch.plugins,
                                    webhook_inboxes: batch.webhook_inboxes,
                                },
                                Duration::from_secs(15),
                            )
                            .await?;
                        let bundle_val = raw.get("bundle").cloned().unwrap_or(raw);
                        let bundle: ConnectorSecretBundle =
                            serde_json::from_value(bundle_val).map_err(|e| format!("bad secret bundle: {e}"))?;
                        if !bundle.is_empty() {
                            let _ = dst_asker
                                .answer(Call::ImportConnectorSecrets { bundle }, Duration::from_secs(15))
                                .await?;
                        }
                        Ok::<(), String>(())
                    }
                    .await;
                }));
            });
        }
    }

    /// Relays missing custom/shared plugin bundles (`SyncedPluginSource::Bundle`) between connected
    /// paired hosts over encrypted `icebow/2`. File bytes are never written to `shared_config.json`.
    fn relay_missing_plugin_bundles(
        self,
        merged: &SharedConfig,
        snapshots: &[(Host, PathBuf, bool, Option<HostSettings>)],
    ) {
        if merged.plugins.is_empty() {
            return;
        }
        let online: Vec<(&Host, &PathBuf, &HostSettings)> = snapshots
            .iter()
            .filter_map(|(h, home, connected, settings)| {
                (*connected).then_some(settings.as_ref()).flatten().map(|s| (h, home, s))
            })
            .collect();
        if online.len() < 2 {
            return;
        }

        const RETRY_COOLDOWN: Duration = Duration::from_secs(30);
        let now = Instant::now();
        let claim = |target_home: &PathBuf, plugin_id: &str, hash: &str| -> bool {
            self.secret_sync_attempts.with(|map| {
                let entry_key = (target_home.clone(), format!("bundle:{plugin_id}:{hash}"), 0);
                if let Some(prev) = map.get(&entry_key)
                    && now.duration_since(*prev) < RETRY_COOLDOWN
                {
                    return false;
                }
                map.insert(entry_key, now);
                true
            })
        };

        for (plugin_id, meta) in &merged.plugins {
            if meta.deleted || meta.installed_hash.is_empty() {
                continue;
            }
            if !matches!(meta.source, Some(SyncedPluginSource::Bundle { .. })) {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.plugins.iter().any(|p| {
                    p.id == *plugin_id
                        && !p.installed_hash.is_empty()
                        && p.installed_hash.eq_ignore_ascii_case(&meta.installed_hash)
                })
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home || !dst_s.supports_plugins {
                    continue;
                }
                // Wait until `SyncConfig` metadata has landed on `dst` so `ImportPluginBundle` accepts it.
                let Some(dst_meta) = dst_s.shared_config.as_ref().and_then(|c| c.plugins.get(plugin_id)) else {
                    continue;
                };
                if dst_meta.deleted || !dst_meta.installed_hash.eq_ignore_ascii_case(&meta.installed_hash) {
                    continue;
                }
                if matches!(
                    dst_s.plugin_sync_states.get(plugin_id),
                    Some(
                        icebow_proto::PluginSyncState::UnsupportedPlatform
                            | icebow_proto::PluginSyncState::HashMismatch
                            | icebow_proto::PluginSyncState::IdConflict
                    )
                ) {
                    continue;
                }
                let already_have = dst_s
                    .plugins
                    .iter()
                    .any(|p| p.id == *plugin_id && p.installed_hash.eq_ignore_ascii_case(&meta.installed_hash));
                if already_have || !claim(dst_home, plugin_id, &meta.installed_hash) {
                    continue;
                }
                let src_asker = src_h.asker();
                let dst_asker = dst_h.asker();
                let pid = plugin_id.clone();
                let expected_hash = meta.installed_hash.clone();
                self.owner.run(|| {
                    drop(spawn(async move {
                        let _ = async {
                            let raw = src_asker
                                .answer(
                                    Call::ExportPluginBundle { plugin: pid, expected_hash },
                                    Duration::from_secs(20),
                                )
                                .await?;
                            let bundle_val = raw.get("bundle").cloned().unwrap_or(raw);
                            let bundle: PluginBundle =
                                serde_json::from_value(bundle_val).map_err(|e| format!("bad plugin bundle: {e}"))?;
                            if !bundle.files.is_empty() {
                                let _ = dst_asker
                                    .answer(Call::ImportPluginBundle { bundle }, Duration::from_secs(30))
                                    .await?;
                            }
                            Ok::<(), String>(())
                        }
                        .await;
                    }));
                });
            }
        }
    }

    fn persist_shared_config(&self, config: SharedConfig) {
        let home = self.home.with(|home| home.clone());
        self.owner.run(|| drop(spawn(async move { off_thread(move || save_shared_config(&home, &config)).await })));
    }

    pub(crate) fn shared_config(&self) -> SharedConfig {
        self.shared_config.get()
    }

    pub(crate) fn update_shared_config(&self, edit: impl FnOnce(&mut SharedConfig)) {
        let mut next = self.shared_config.get_untracked();
        edit(&mut next);
        self.shared_config.set(next.clone());
        self.persist_shared_config(next);
    }

    /// Updates the shared cross-computer agent preferences (`SharedConfig.agents`) and triggers
    /// `Call::SyncConfig` push to all connected paired hosts.
    pub(crate) fn update_agent_prefs(&self, edit: impl FnOnce(&mut SyncedAgentPrefs)) {
        self.update_shared_config(|cfg| edit(&mut cfg.agents));
    }

    /// Asks every known host for its latest settings so cross-device config can reconcile.
    pub(crate) fn look_all_settings(&self) {
        for host in untracked(|| self.hosts()) {
            host.look_settings();
        }
    }

    /// Preferred paired host for unified cross-computer views (connected local host first, then any
    /// connected host, then disconnected local host, then any known host).
    pub(crate) fn primary_host(&self) -> Option<Host> {
        self.own()
            .filter(|h| h.connected())
            .or_else(|| self.hosts().into_iter().find(|h| h.has_host() && h.connected()))
            .or_else(|| self.own().filter(|h| h.has_host()))
            .or_else(|| self.hosts().into_iter().find(|h| h.has_host()))
    }

    /// Same as [`Self::primary_host`], returning `None` when no paired host is currently connected.
    pub(crate) fn primary_connected_host(&self) -> Option<Host> {
        self.primary_host().filter(|h| h.connected())
    }

    /// Names of paired remote computers that are currently offline (will catch up on reconnect).
    pub(crate) fn offline_computers(&self) -> Vec<SharedString> {
        self.hosts()
            .into_iter()
            .filter(|host| host.elsewhere() && host.has_host() && !host.connected())
            .map(|host| host.computer_name())
            .collect()
    }

    /// Unified Icebow instructions list across paired computers (changeable pieces overlaid with
    /// LWW synced state; fixed "How Icebow works" pieces taken from the reference host).
    pub(crate) fn synced_instructions(&self) -> Vec<Instruction> {
        let base = self
            .current()
            .settings()
            .map(|s| s.instructions)
            .filter(|list| !list.is_empty())
            .or_else(|| {
                self.hosts()
                    .into_iter()
                    .find_map(|h| h.settings().map(|s| s.instructions).filter(|list| !list.is_empty()))
            })
            .unwrap_or_default();
        if base.is_empty() {
            return base;
        }
        let cfg = self.shared_config();
        base.into_iter()
            .map(|mut piece| {
                if piece.changeable
                    && let Some(synced) = cfg.instructions.get(&piece.id)
                {
                    piece.yours = synced.yours.clone();
                    piece.moved = synced.yours.is_some() && !synced.from.is_empty() && synced.from != piece.icebows;
                    piece.off = synced.off;
                    piece.deleted = synced.deleted;
                }
                piece
            })
            .collect()
    }

    /// Unified "Your own words" across paired computers.
    pub(crate) fn synced_own_words(&self) -> String {
        let cfg = self.shared_config();
        let has_synced = cfg.own_words.updated_ms > 0
            || !cfg.own_words.text.is_empty()
            || self.hosts().iter().any(|h| h.shared_config().is_some());
        if has_synced {
            return cfg.own_words.text;
        }
        self.current().settings().map(|s| s.own_words).unwrap_or_default()
    }

    /// Saves replacement words (or resets to Icebow's words / off) for an instruction piece across computers.
    pub(crate) fn set_synced_instruction_words(&self, id: &str, words: String) {
        let icebows = untracked(|| {
            self.synced_instructions()
                .into_iter()
                .find(|piece| piece.id == id)
                .map(|piece| piece.icebows)
                .unwrap_or_default()
        });
        let trimmed = words.trim();
        self.update_shared_config(|cfg| {
            let prev = cfg.instructions.get(id).map_or(0, |p| p.updated_ms);
            let next = if trimmed.is_empty() {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: true, deleted: false }
            } else if trimmed == icebows {
                SyncedPiece { updated_ms: bump_ms(prev), yours: None, from: String::new(), off: false, deleted: false }
            } else {
                SyncedPiece {
                    updated_ms: bump_ms(prev),
                    yours: Some(words.clone()),
                    from: icebows.clone(),
                    off: false,
                    deleted: false,
                }
            };
            cfg.instructions.insert(id.to_owned(), next);
        });
    }

    /// Turns an instruction piece on or off across computers.
    pub(crate) fn set_synced_instruction_off(&self, id: &str, off: bool) {
        self.update_shared_config(|cfg| {
            let entry = cfg.instructions.entry(id.to_owned()).or_default();
            entry.off = off;
            entry.updated_ms = bump_ms(entry.updated_ms);
        });
    }

    /// Removes or restores an instruction template (`"*"` restores all removed templates) across computers.
    pub(crate) fn set_synced_instruction_deleted(&self, id: &str, deleted: bool) {
        self.update_shared_config(|cfg| {
            if !deleted && id == "*" {
                for entry in cfg.instructions.values_mut() {
                    if entry.deleted {
                        entry.deleted = false;
                        entry.off = false;
                        entry.yours = None;
                        entry.from.clear();
                        entry.updated_ms = bump_ms(entry.updated_ms);
                    }
                }
                return;
            }
            let entry = cfg.instructions.entry(id.to_owned()).or_default();
            if deleted {
                entry.deleted = true;
            } else {
                entry.deleted = false;
                entry.off = false;
                entry.yours = None;
                entry.from.clear();
            }
            entry.updated_ms = bump_ms(entry.updated_ms);
        });
    }

    /// Saves "Your own words" across computers.
    pub(crate) fn set_synced_own_words(&self, words: String) {
        self.update_shared_config(|cfg| {
            let prev = cfg.own_words.updated_ms;
            cfg.own_words = SyncedText { updated_ms: bump_ms(prev), text: words.clone() };
        });
    }

    /// Saves the person's words for one agent, or for one of its models, across computers.
    pub(crate) fn set_synced_words_for(&self, agent: &str, model: &str, words: String) {
        self.update_shared_config(|cfg| {
            let entry = cfg.scoped_words.entry(agent.to_owned()).or_default().for_model_mut(model);
            entry.updated_ms = bump_ms(entry.updated_ms);
            entry.text = words;
        });
    }

    /// Ordered slash-command / `/spell` names pinned above the Line, synced across paired devices.
    pub(crate) fn pinned_spells(&self) -> Vec<String> {
        let cfg = self.shared_config();
        normalize_pinned_spells(cfg.pinned_spells.items.iter().map(String::as_str))
    }

    /// Whether `name` is currently pinned above the Line.
    pub(crate) fn is_spell_pinned(&self, name: &str) -> bool {
        let clean = name.trim().strip_prefix('/').unwrap_or(name.trim());
        self.pinned_spells().iter().any(|existing| existing.eq_ignore_ascii_case(clean))
    }

    /// Whether pinning `name` is currently blocked by the `MAX_PINNED_SPELLS` cap.
    pub(crate) fn pinned_spell_at_limit(&self, name: &str) -> bool {
        let clean = name.trim().strip_prefix('/').unwrap_or(name.trim());
        let current = self.pinned_spells();
        current.len() >= MAX_PINNED_SPELLS && !current.iter().any(|existing| existing.eq_ignore_ascii_case(clean))
    }

    /// Toggles `name` in the synced list of pinned `/spells` above the Line.
    /// Returns `true` when the list changed, or `false` if invalid or blocked by the pin cap.
    pub(crate) fn toggle_pinned_spell(&self, name: &str) -> bool {
        let current = untracked(|| self.pinned_spells());
        let Some(next) = toggle_pinned_spell_list(&current, name) else {
            return false;
        };
        self.update_shared_config(|cfg| {
            let prev = cfg.pinned_spells.updated_ms;
            cfg.pinned_spells = SyncedStringList { updated_ms: bump_ms(prev), items: next.clone() };
        });
        true
    }
}

/// Computes the next `pinned_spells` list after toggling `name`. Returns `None` when `name` is
/// invalid or already at `MAX_PINNED_SPELLS` and not currently pinned.
pub(crate) fn toggle_pinned_spell_list(current: &[String], name: &str) -> Option<Vec<String>> {
    let clean = name.trim().strip_prefix('/').unwrap_or(name.trim());
    if !valid_pinned_spell(clean) {
        return None;
    }
    let mut next = normalize_pinned_spells(current.iter().map(String::as_str));
    if let Some(pos) = next.iter().position(|existing| existing.eq_ignore_ascii_case(clean)) {
        next.remove(pos);
        return Some(next);
    }
    if next.len() >= MAX_PINNED_SPELLS {
        return None;
    }
    next.push(clean.to_owned());
    Some(next)
}

#[cfg(test)]
mod pinned_spells_tests {
    use super::*;

    #[test]
    fn toggle_pinned_spell_list_enforces_cap_validation_and_case_insensitive_unpin() {
        let empty: Vec<String> = Vec::new();
        assert_eq!(toggle_pinned_spell_list(&empty, "artifact"), None);
        assert_eq!(toggle_pinned_spell_list(&empty, "bad name"), None);

        let one = toggle_pinned_spell_list(&empty, "/review").unwrap();
        assert_eq!(one, vec!["review"]);
        let two = toggle_pinned_spell_list(&one, "test").unwrap();
        let three = toggle_pinned_spell_list(&two, "linear-triage").unwrap();
        assert_eq!(three, vec!["review", "test", "linear-triage"]);
        assert_eq!(toggle_pinned_spell_list(&three, "extra"), None, "4th pin is refused");

        let unpinned = toggle_pinned_spell_list(&three, "TEST").unwrap();
        assert_eq!(unpinned, vec!["review", "linear-triage"]);
    }
}
