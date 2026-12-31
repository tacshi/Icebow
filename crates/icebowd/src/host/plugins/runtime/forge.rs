//! Forge-plugin runtime integration: [`ForgeBridge`] implementation on [`PluginManager`],
//! host-ownership conflict checks, and subprocess-free `git-credential` manifest lookup.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{ForgeConnectionSummary, ForgeKind};
use serde_json::Value;

use super::super::{
    PluginManager,
    manifest::{MANIFEST_FILE, PluginManifest, PluginsState},
};
use crate::files::forge::{
    ForgeBridge, ForgeCallError, ForgeConnectors, ForgeFuture, ForgeOAuthSource, PluginForgeDecl,
};

impl PluginManager {
    /// Attaches the host's [`ForgeConnectors`] so plugin install/enable refuses hosts already
    /// registered as built-in or self-hosted code hosts.
    pub(crate) fn attach_forges(&self, forges: Arc<ForgeConnectors>) {
        let _ = self.forges.set(forges);
    }

    /// Refuses enabling or installing `manifest` if any of its declared forge hosts is already
    /// claimed by a connected built-in/self-hosted forge or another enabled plugin.
    pub(in crate::host::plugins) fn check_forge_host_conflicts(
        &self,
        plugin_id: &str,
        manifest: &PluginManifest,
    ) -> Result<()> {
        if manifest.forges.is_empty() {
            return Ok(());
        }
        let decls = manifest.compiled_forge_decls();
        let connected_forges = self.forges.get().cloned().or_else(|| ForgeConnectors::open(&self.icebow_home).ok());
        for decl in &decls {
            if let Some(forges) = &connected_forges
                && let Some(kind) = forges.kind_for_host(&decl.host)
            {
                bail!(
                    "Plugin `{plugin_id}` cannot claim code host `{}`: it is already connected as {}.",
                    decl.host,
                    kind.display_name()
                );
            }
            let slots = self.slots.read().unwrap_or_else(|p| p.into_inner());
            for (other_id, other_slot) in slots.iter() {
                if other_id == plugin_id || !other_slot.enabled || other_slot.decommissioned.load(Ordering::SeqCst) {
                    continue;
                }
                if other_slot
                    .manifest
                    .compiled_forge_decls()
                    .iter()
                    .any(|other| other.host.eq_ignore_ascii_case(&decl.host))
                {
                    bail!(
                        "Plugin `{plugin_id}` cannot claim code host `{}`: it is already provided by enabled plugin `{other_id}`.",
                        decl.host
                    );
                }
            }
        }
        Ok(())
    }
}

impl ForgeBridge for PluginManager {
    fn declarations(&self) -> Vec<PluginForgeDecl> {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|slot| slot.enabled && !slot.decommissioned.load(Ordering::SeqCst))
            .flat_map(|slot| slot.manifest.compiled_forge_decls())
            .collect()
    }

    fn call<'a>(
        &'a self,
        plugin_id: &'a str,
        params: Value,
        timeout: Duration,
    ) -> ForgeFuture<'a, std::result::Result<Value, ForgeCallError>> {
        Box::pin(async move {
            let slot = self.get_slot(plugin_id).map_err(|e| ForgeCallError::App(format!("{e:#}")))?;
            if !slot.enabled || slot.decommissioned.load(Ordering::SeqCst) {
                return Err(ForgeCallError::App(format!("Plugin `{plugin_id}` is disabled.")));
            }
            if !slot.manifest.inject.iter().any(|c| c == "forge") {
                return Err(ForgeCallError::App(format!("Plugin `{plugin_id}` does not declare `forge` in `inject`.")));
            }
            slot.call_subprocess_bounded_typed(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.forge",
                params,
                timeout,
            )
            .await
        })
    }

    fn connected_forges(&self) -> Vec<ForgeConnectionSummary> {
        let mut out = Vec::new();
        for decl in self.declarations() {
            if let Some(account) = self.connectors.account(&decl.auth_provider) {
                out.push(ForgeConnectionSummary {
                    kind: ForgeKind::Plugin,
                    host: decl.host,
                    configured: true,
                    account,
                    secret_version: 0,
                });
            }
        }
        out
    }
}

/// Reads enabled plugin manifests on disk without starting any subprocess to find a forge plugin
/// declaring `raw_host`, returning `(auth_provider, git_username, scopes)` for `icebowd git-credential`.
pub(crate) fn enabled_plugin_forge_for_host(home: &Path, raw_host: &str) -> Option<(String, String, Vec<String>)> {
    let target = raw_host.trim().to_ascii_lowercase();
    if target.is_empty() {
        return None;
    }
    let plugins_root = home.join("plugins");
    let state = PluginsState::load(&plugins_root);
    let entries = std::fs::read_dir(&plugins_root).ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    for dir in dirs {
        if !dir.join(MANIFEST_FILE).is_file() {
            continue;
        }
        let Ok(manifest) = PluginManifest::load_installed(&dir) else { continue };
        if !state.is_enabled(&manifest.id) {
            continue;
        }
        for decl in manifest.compiled_forge_decls() {
            if decl.host.eq_ignore_ascii_case(&target) {
                let scopes =
                    manifest.auth.iter().find(|a| a.id == decl.auth_id).map(|a| a.scopes.clone()).unwrap_or_default();
                return Some((decl.auth_provider, decl.git_username, scopes));
            }
        }
    }
    None
}
