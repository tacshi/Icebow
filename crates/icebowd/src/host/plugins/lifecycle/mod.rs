//! Plugin lifecycle, configuration, secrets, and per-tool auto-allow management.

pub(super) mod builtin;
pub(super) mod sync;
pub(super) mod updates;
pub(super) mod webhooks;

use std::{
    collections::BTreeMap,
    sync::{Arc, atomic::Ordering},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{PluginSummary, PluginToolApproval};
use serde_json::{Value, json};

use super::{
    PluginManager, PluginSlot, SlotBackend,
    manifest::{NOTICES, PluginSource},
    runtime::{dispatch::spawn_persistent_supervisor, subprocess::HOOK_TIMEOUT},
    scope,
};

impl PluginManager {
    pub(crate) fn set_tool_auto_allow(&self, id: &str, tool: &str, auto_allow: bool) -> Result<PluginSummary> {
        self.set_tool_auto_allow_inner(id, tool, auto_allow, None)
    }

    pub(super) fn set_tool_auto_allow_inner(
        &self,
        id: &str,
        tool: &str,
        auto_allow: bool,
        synced_ts: Option<u64>,
    ) -> Result<PluginSummary> {
        let slot = self.get_slot(id)?;
        let tool = tool.trim();
        if tool.is_empty() {
            bail!("Tool name cannot be empty.");
        }
        if slot.enabled {
            slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_tool_auto_allow_override(tool, auto_allow)?;
        } else {
            let declared = slot
                .manifest
                .tools
                .iter()
                .find(|t| t.name == tool)
                .with_context(|| format!("Plugin `{}` does not declare tool `{tool}`.", slot.manifest.id))?;
            if declared.approval == PluginToolApproval::Always {
                bail!("Tool `{tool}` always requires explicit approval and cannot be auto-allowed.");
            }
        }
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.record_mut(&slot.manifest.id).tool_auto_allow.insert(tool.to_owned(), auto_allow);
            match synced_ts {
                Some(ts) => {
                    st.record_mut(&slot.manifest.id).tool_auto_allow_updated_ms.insert(tool.to_owned(), ts);
                }
                None if sync::is_sync_owned(&source, st.record(&slot.manifest.id)) => {
                    Self::record_local_tool_auto_allow_in(
                        &mut st,
                        &slot.manifest,
                        &source,
                        &slot.dir,
                        own_host_id.as_deref(),
                        slot.enabled,
                        tool,
                        auto_allow,
                    );
                }
                None => {}
            }
            st.save(&self.plugins_root)?;
        }
        crate::agent::sync_plugin_tool_policies(&self.tools());
        Ok(self.slot_summary(&slot))
    }

    pub(crate) fn set_notices_enabled(&self, id: &str, enabled: bool) -> Result<PluginSummary> {
        self.set_notices_enabled_inner(id, enabled, None)
    }

    pub(super) fn set_notices_enabled_inner(
        &self,
        id: &str,
        enabled: bool,
        synced_ts: Option<u64>,
    ) -> Result<PluginSummary> {
        let slot = self.get_slot(id)?;
        if !slot.manifest.can(NOTICES) {
            bail!("Plugin `{}` does not declare `notices`.", slot.manifest.id);
        }
        self.notices.set_allowed(&slot.manifest.id, enabled);
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.record_mut(&slot.manifest.id).notices_enabled = enabled;
            match synced_ts {
                Some(ts) => {
                    st.record_mut(&slot.manifest.id).notices_updated_ms = ts;
                }
                None if sync::is_sync_owned(&source, st.record(&slot.manifest.id)) => {
                    Self::record_local_notices_in(
                        &mut st,
                        &slot.manifest,
                        &source,
                        &slot.dir,
                        own_host_id.as_deref(),
                        slot.enabled,
                        enabled,
                    );
                }
                None => {}
            }
            st.save(&self.plugins_root)?;
        }
        Ok(self.slot_summary(&slot))
    }

    pub(crate) async fn set_config(&self, id: &str, key: &str, value: Value) -> Result<PluginSummary> {
        self.set_config_inner(id, key, value, None).await
    }

    pub(super) async fn set_config_inner(
        &self,
        id: &str,
        key: &str,
        value: Value,
        synced_ts: Option<u64>,
    ) -> Result<PluginSummary> {
        let slot = self.get_slot(id)?;
        let normalized = slot.storage.set_config_value(&slot.manifest.config, key, value)?;
        slot.refresh_network_policy();
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            match synced_ts {
                Some(ts) => {
                    let rec = st.record_mut(&slot.manifest.id);
                    rec.config_updated_ms.insert(key.trim().to_owned(), ts);
                }
                None if !slot.manifest.keeps_config_here(key.trim())
                    && sync::is_sync_owned(&source, st.record(&slot.manifest.id)) =>
                {
                    Self::record_local_config_in(
                        &mut st,
                        &slot.manifest,
                        &source,
                        &slot.dir,
                        own_host_id.as_deref(),
                        slot.enabled,
                        key.trim(),
                        normalized,
                    );
                }
                None => {}
            }
            let _ = st.save(&self.plugins_root);
        }
        let maybe_proc = match &*slot.backend.lock().await {
            SlotBackend::Subprocess { proc: p, .. } if p.is_alive() => Some(p.clone()),
            _ => None,
        };
        if let Some(proc) = maybe_proc {
            let resolved = slot.storage.resolved_config(&slot.manifest.config);
            let project_config = slot.storage.project_configs();
            let _ = proc
                .request(
                    "plugin.config_changed",
                    json!({ "config": resolved, "project_config": project_config }),
                    HOOK_TIMEOUT,
                )
                .await;
        }
        Ok(self.slot_summary(&slot))
    }

    /// Whether plugin `id` was installed from Icebow's own copy, and not only given a bundled plugin's id.
    pub(crate) fn is_built_in(&self, id: &str) -> bool {
        self.get_slot(id).is_ok_and(|slot| self.resolved_source(&slot) == PluginSource::BuiltIn)
    }

    pub(crate) async fn set_project_config(
        &self,
        id: &str,
        project: &str,
        values: BTreeMap<String, Value>,
    ) -> Result<Value> {
        let slot = self.get_slot(id)?;
        let roots = self.bridge.workspace_roots();
        let canon = scope::resolve_permitted_workspace_folder(&roots, project, "`plugins.setProjectConfig`")?;
        let project_key = canon.to_string_lossy().into_owned();
        let all_project_configs =
            slot.storage.set_project_config_values(&slot.manifest.config, &project_key, values)?;

        let maybe_proc = match &*slot.backend.lock().await {
            SlotBackend::Subprocess { proc: p, .. } if p.is_alive() => Some(p.clone()),
            _ => None,
        };
        if let Some(proc) = maybe_proc {
            let resolved = slot.storage.resolved_config(&slot.manifest.config);
            let _ = proc
                .request(
                    "plugin.config_changed",
                    json!({
                        "config": resolved,
                        "project_config": all_project_configs,
                        "updated_project": project_key,
                    }),
                    HOOK_TIMEOUT,
                )
                .await;
        }
        Ok(json!({
            "project": project_key,
            "project_config": all_project_configs,
        }))
    }

    pub(crate) fn set_secret(&self, id: &str, key: &str, value: Option<&str>) -> Result<PluginSummary> {
        let slot = self.get_slot(id)?;
        let key = key.trim();
        if key.starts_with(super::manifest::INTERNAL_SECRET_PREFIX)
            || !slot.manifest.secrets.iter().any(|s| s.key == key)
        {
            bail!("Plugin `{}` does not declare a secret named `{key}`.", slot.manifest.id);
        }
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            // One that comes from another computer meanwhile does not take its place.
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            self.secrets.set(&slot.manifest.id, key, value)?;
            if sync::is_sync_owned(&source, st.record(&slot.manifest.id)) {
                Self::record_local_secret_in(
                    &mut st,
                    &slot.manifest,
                    &source,
                    &slot.dir,
                    own_host_id.as_deref(),
                    slot.enabled,
                    key,
                    value.is_some(),
                );
                let _ = st.save(&self.plugins_root);
            }
        }
        self.start_with_new_secrets(&slot);
        Ok(self.slot_summary(&slot))
    }

    /// Ends the process of `slot`, which has its secrets as they were, and starts another if it keeps one.
    fn start_with_new_secrets(&self, slot: &Arc<PluginSlot>) {
        slot.secret_gen.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut guard) = slot.backend.try_lock() {
            match std::mem::take(&mut *guard) {
                SlotBackend::None => {}
                SlotBackend::Subprocess { proc, .. } => proc.terminate(),
                SlotBackend::Mcp { proc: mcp, .. } => mcp.terminate(),
                SlotBackend::McpHttp { client } => client.terminate(),
            }
        }
        if slot.enabled
            && slot.should_prewarm()
            && !slot.waits_for_node()
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let slot_warm = Arc::clone(slot);
            let home = self.icebow_home.clone();
            let bridge = self.bridge.clone();
            let triggers = self.triggers.clone();
            let stop = self.update_stop.clone();
            let stop_notify = self.update_stop_notify.clone();
            rt.spawn(async move {
                let _ = slot_warm.ensure_warm(&home, &bridge, &triggers).await;
                spawn_persistent_supervisor(slot_warm, home, bridge, triggers, stop, stop_notify);
            });
        }
    }
}
