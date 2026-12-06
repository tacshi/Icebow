//! Host-owned Plugin System (`alton-plugin/1` + `"tier": "mcp"` bridge).
//!
//! Loads `alton-plugin.json` packages from `<ALTON_HOME>/plugins/<id>`, manages reversible
//! `EffectScope`s, supervises OS-sandboxed Tier 1 and MCP subprocesses behind capability-gated
//! JSON-RPC 2.0, runs bounded synchronous `plugin.intercept` pre-hooks with a 5-strike circuit
//! breaker, executes durable schedules, and drains `Seq` post-hooks from `state.sqlite`.

mod extensions;
mod intercept;
mod manifest;
mod mcp_bridge;
mod outbox;
mod sandbox;
mod scope;
mod secrets;
mod sources;
mod subprocess;
#[cfg(test)]
mod tests;
mod triggers;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use alton_proto::{
    AgentQuota, CanvasFocus, CanvasScope, Opener, PluginLink, PluginProposal, PluginScheduleSummary,
    PluginSecretStatus, PluginSourceItem, PluginSummary, PluginTier, PluginToolSpec, SessionId, valid_plugin_id,
};
use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

pub(crate) use self::{
    extensions::{
        PluginOpenTarget, PluginProviderEntry, StagedPluginProposal, build_plugin_delete_request,
        build_plugin_save_request,
    },
    intercept::{PluginVerdict, SpawnInterceptPatch, TurnInterceptPatch, WorktreeSetupPatch},
    subprocess::{CanvasMutation, CanvasUpsert, HostBridge},
};
use self::{
    extensions::{
        ProviderQuotaStore, build_canvas_opener_state, build_provider_entry, execute_command_opener, opener_entry,
        parse_plugin_opener_id, stage_plugin_proposal, synthesize_mcp_manifest_json,
    },
    intercept::{
        CLASSIFY_INTERCEPT_TIMEOUT, SPAWN_INTERCEPT_TIMEOUT, TURN_INTERCEPT_TIMEOUT, WORKTREE_SETUP_TIMEOUT,
        WORKTREE_TEARDOWN_TIMEOUT, parse_verdict,
    },
    manifest::{MANIFEST_FILE, PluginManifest, PluginsState, install_plugin_dir, read_plugin_asset},
    mcp_bridge::McpBridgeProcess,
    outbox::OutboxSignal,
    scope::{EffectScope, PluginStorage},
    secrets::SecretVault,
    sources::{expand_spell_template, extract_source_refs, parse_leading_spell},
    subprocess::{CALL_TIMEOUT, HOOK_TIMEOUT, HostContext, PluginProcess, sanitize_tray_url},
    triggers::{ScheduleSpec, StoredSchedule, TriggerSignal, now_unix_ms},
};

#[derive(Default)]
enum SlotBackend {
    #[default]
    None,
    Subprocess(Arc<PluginProcess>),
    Mcp(Arc<McpBridgeProcess>),
}

impl SlotBackend {
    fn status(&self) -> (bool, bool) {
        match self {
            SlotBackend::None => (false, false),
            SlotBackend::Subprocess(p) => (p.is_alive(), p.is_sandboxed()),
            SlotBackend::Mcp(m) => (m.is_alive(), m.is_sandboxed()),
        }
    }
}

struct PluginSlot {
    dir: PathBuf,
    manifest: PluginManifest,
    enabled: bool,
    scope: Arc<Mutex<EffectScope>>,
    storage: Arc<PluginStorage>,
    secrets: Arc<SecretVault>,
    backend: Arc<tokio::sync::Mutex<SlotBackend>>,
}

impl PluginSlot {
    fn summary(&self, schedules: Vec<PluginScheduleSummary>) -> PluginSummary {
        let (running, sandboxed) = self.backend.try_lock().map_or((false, false), |g| g.status());
        let mut scope = self.scope.lock().unwrap_or_else(|p| p.into_inner());
        let secrets = self
            .manifest
            .secrets
            .iter()
            .map(|sec| PluginSecretStatus {
                key: sec.key.clone(),
                label: sec.label.clone(),
                description: sec.description.clone(),
                configured: self.secrets.is_configured(&self.manifest.id, &sec.key),
            })
            .collect();
        PluginSummary {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            description: self.manifest.description.clone(),
            tier: self.manifest.tier,
            enabled: self.enabled,
            running,
            sandboxed,
            inject: self.manifest.inject.clone(),
            tools: scope.tool_names(),
            canvases: scope.canvas_ids(),
            hooks: scope.hook_names(),
            interceptors: scope.interceptor_names(),
            commands: if self.enabled { self.manifest.declared_command_specs() } else { Vec::new() },
            sources: if self.enabled { self.manifest.declared_source_specs() } else { Vec::new() },
            config_schema: self.manifest.config.clone(),
            config_values: self.storage.resolved_config(&self.manifest.config),
            secrets,
            schedules: if self.enabled { schedules } else { Vec::new() },
            openers: if self.enabled { self.manifest.declared_opener_specs() } else { Vec::new() },
            providers: if self.enabled {
                self.manifest.providers.iter().map(|p| p.id.clone()).collect()
            } else {
                Vec::new()
            },
            trouble: scope.trouble().to_owned(),
            scorecard: scope.scorecard(),
        }
    }

    fn build_host_context(&self, bridge: &Arc<dyn HostBridge>, triggers: &Arc<TriggerSignal>) -> Arc<HostContext> {
        let sig = triggers.clone();
        Arc::new(HostContext {
            plugin_id: self.manifest.id.clone(),
            inject: self.manifest.inject.iter().cloned().collect::<HashSet<_>>(),
            allowed_secrets: self.manifest.permissions.secrets.iter().cloned().collect::<HashSet<_>>(),
            config_schema: self.manifest.config.clone(),
            scope: self.scope.clone(),
            storage: self.storage.clone(),
            secrets: self.secrets.clone(),
            bridge: bridge.clone(),
            trigger_nudge: Arc::new(move || sig.nudge()),
        })
    }

    async fn ensure_process(
        &self,
        alton_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<TriggerSignal>,
    ) -> Result<Arc<PluginProcess>> {
        if !self.enabled {
            bail!("Plugin `{}` is disabled.", self.manifest.id);
        }
        if self.manifest.tier != PluginTier::Subprocess {
            bail!("Plugin `{}` does not run an `alton-plugin/1` subprocess.", self.manifest.id);
        }
        let mut guard = self.backend.lock().await;
        if let SlotBackend::Subprocess(existing) = &*guard {
            if existing.is_alive() {
                return Ok(existing.clone());
            }
            self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_restart();
        }
        let ctx = self.build_host_context(bridge, triggers);
        let child_env = self.manifest.runtime.resolve_child_env(&self.manifest.id, &self.secrets);
        let spawned = PluginProcess::spawn(
            alton_home,
            &self.dir,
            &self.manifest.runtime.command,
            &child_env,
            &self.manifest.permissions,
            ctx,
        )
        .await?;
        *guard = SlotBackend::Subprocess(spawned.clone());
        Ok(spawned)
    }

    async fn ensure_mcp_process(
        &self,
        alton_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<TriggerSignal>,
    ) -> Result<Arc<McpBridgeProcess>> {
        if !self.enabled {
            bail!("Plugin `{}` is disabled.", self.manifest.id);
        }
        if self.manifest.tier != PluginTier::Mcp {
            bail!("Plugin `{}` is not an MCP-tier plugin.", self.manifest.id);
        }
        let mut guard = self.backend.lock().await;
        if let SlotBackend::Mcp(existing) = &*guard {
            if existing.is_alive() {
                return Ok(existing.clone());
            }
            self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_restart();
        }
        let ctx = self.build_host_context(bridge, triggers);
        let child_env = self.manifest.runtime.resolve_child_env(&self.manifest.id, &self.secrets);
        let spawned = McpBridgeProcess::spawn(
            alton_home,
            &self.dir,
            &self.manifest.runtime.command,
            &child_env,
            &self.manifest.permissions,
            !self.manifest.strict,
            ctx,
        )
        .await?;
        *guard = SlotBackend::Mcp(spawned.clone());
        Ok(spawned)
    }

    async fn ensure_warm(
        &self,
        alton_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<TriggerSignal>,
    ) -> Result<()> {
        match self.manifest.tier {
            PluginTier::Declarative => Ok(()),
            PluginTier::Subprocess if self.manifest.runtime.persistent => {
                let _ = self.ensure_process(alton_home, bridge, triggers).await?;
                Ok(())
            }
            PluginTier::Subprocess => Ok(()),
            PluginTier::Mcp => {
                let _ = self.ensure_mcp_process(alton_home, bridge, triggers).await?;
                Ok(())
            }
        }
    }

    async fn stop_process(&self) {
        let mut guard = self.backend.lock().await;
        match std::mem::take(&mut *guard) {
            SlotBackend::None => {}
            SlotBackend::Subprocess(proc) => {
                let _ = proc.request("plugin.shutdown", json!({}), Duration::from_millis(500)).await;
                proc.terminate();
            }
            SlotBackend::Mcp(mcp) => {
                mcp.terminate();
            }
        }
    }

    async fn run_intercept(
        &self,
        alton_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<TriggerSignal>,
        interceptor: &str,
        payload: &Value,
        timeout: Duration,
    ) -> Result<Option<Value>> {
        if self.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open() {
            return Ok(None);
        }
        let started = Instant::now();
        let proc = match self.ensure_process(alton_home, bridge, triggers).await {
            Ok(p) => p,
            Err(why) => {
                self.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                return Err(why);
            }
        };
        match proc.request("plugin.intercept", json!({ "interceptor": interceptor, "payload": payload }), timeout).await
        {
            Ok(val) => {
                self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(started.elapsed().as_millis() as u64);
                Ok(Some(val))
            }
            Err(why) => {
                self.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                Err(why)
            }
        }
    }
}

pub(crate) struct PluginManager {
    alton_home: PathBuf,
    plugins_root: PathBuf,
    data_root: PathBuf,
    secrets: Arc<SecretVault>,
    quotas: Arc<ProviderQuotaStore>,
    bridge: Arc<dyn HostBridge>,
    outbox: Arc<OutboxSignal>,
    triggers: Arc<TriggerSignal>,
    state: Mutex<PluginsState>,
    slots: RwLock<BTreeMap<String, Arc<PluginSlot>>>,
    session_origins: Mutex<HashMap<SessionId, String>>,
}

impl PluginManager {
    pub(crate) fn open(home: &Path, bridge: Arc<dyn HostBridge>) -> Result<Arc<Self>> {
        let plugins_root = home.join("plugins");
        let data_root = plugins_root.join("data");
        let secrets = Arc::new(SecretVault::open(&plugins_root)?);
        let state = PluginsState::load(&plugins_root);
        let mgr = Arc::new(Self {
            alton_home: home.to_path_buf(),
            plugins_root,
            data_root,
            secrets,
            quotas: Arc::new(ProviderQuotaStore::default()),
            bridge,
            outbox: Arc::new(OutboxSignal::default()),
            triggers: Arc::new(TriggerSignal::default()),
            state: Mutex::new(state),
            slots: RwLock::new(BTreeMap::new()),
            session_origins: Mutex::new(HashMap::new()),
        });
        mgr.discover_installed();
        Ok(mgr)
    }

    /// Starts persistent/MCP plugins, the durable `Seq` outbox worker, and the durable schedule loop.
    pub(crate) fn begin(self: &Arc<Self>) {
        let weak_outbox = Arc::downgrade(self);
        outbox::spawn_loop(self.outbox.clone(), move || {
            let maybe_mgr = weak_outbox.upgrade();
            Box::pin(async move {
                let Some(mgr) = maybe_mgr else { return false };
                mgr.drain_outbox_once().await;
                true
            })
        });
        let weak_triggers = Arc::downgrade(self);
        triggers::spawn_loop(self.triggers.clone(), move || {
            let maybe_mgr = weak_triggers.upgrade();
            Box::pin(async move {
                let Some(mgr) = maybe_mgr else { return false };
                mgr.tick_due_schedules_once().await;
                true
            })
        });
        let warm_slots: Vec<Arc<PluginSlot>> = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| {
                s.enabled
                    && (s.manifest.tier == PluginTier::Mcp
                        || (s.manifest.tier == PluginTier::Subprocess && s.manifest.runtime.persistent))
            })
            .cloned()
            .collect();
        for slot in warm_slots {
            let home = self.alton_home.clone();
            let bridge = self.bridge.clone();
            let triggers = self.triggers.clone();
            tokio::spawn(async move {
                if let Err(why) = slot.ensure_warm(&home, &bridge, &triggers).await {
                    slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
                }
            });
        }
        self.outbox.nudge();
        self.triggers.nudge();
    }

    fn discover_installed(&self) {
        let Ok(entries) = std::fs::read_dir(&self.plugins_root) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join(MANIFEST_FILE).is_file() {
                continue;
            }
            if let Err(why) = self.mount_dir(&path) {
                crate::host_log!("skipping plugin {}: {why:#}", path.display());
            }
        }
    }

    fn mount_dir(&self, dir: &Path) -> Result<Arc<PluginSlot>> {
        let manifest = PluginManifest::load(dir)?;
        let enabled = self.state.lock().unwrap_or_else(|p| p.into_inner()).is_enabled(&manifest.id);
        let storage = Arc::new(PluginStorage::open(&self.data_root, &manifest.id)?);
        let scope = Arc::new(Mutex::new(EffectScope::default()));
        if enabled {
            if !manifest.hooks.is_empty() {
                let _ = self.bridge.ensure_outbox_cursor(&manifest.id);
            }
            self.seed_effects(dir, &manifest, &scope)?;
        }
        let slot = Arc::new(PluginSlot {
            dir: dir.to_path_buf(),
            manifest,
            enabled,
            scope,
            storage,
            secrets: self.secrets.clone(),
            backend: Arc::new(tokio::sync::Mutex::new(SlotBackend::None)),
        });
        self.slots.write().unwrap_or_else(|p| p.into_inner()).insert(slot.manifest.id.clone(), slot.clone());
        crate::agent::sync_plugin_tool_policies(&self.tools());
        Ok(slot)
    }

    fn seed_effects(&self, dir: &Path, manifest: &PluginManifest, scope: &Mutex<EffectScope>) -> Result<()> {
        let mut guard = scope.lock().unwrap_or_else(|p| p.into_inner());
        guard.seed(manifest.declared_tool_specs(), &manifest.hooks, &manifest.interceptors);
        for seed in manifest.seed_canvases(dir)? {
            let created = self.bridge.canvas_open(CanvasUpsert {
                scope: &CanvasScope::Host,
                producer: &manifest.id,
                id: &seed.id,
                title: &seed.title,
                html: &seed.html,
                state: &seed.state,
                focus: seed.focus,
            })?;
            guard.track_canvas(CanvasScope::Host, created.id);
        }
        let now = now_unix_ms();
        let mut decl_schedules = Vec::with_capacity(manifest.schedules.len());
        for sched in &manifest.schedules {
            if let Some(next_ms) = sched.compute_next_ms(now)
                && let Ok(spec_json) = serde_json::to_string(sched)
            {
                decl_schedules.push((sched.id.clone(), spec_json, next_ms));
            }
        }
        let _ = self.bridge.schedule_sync_declarative(&manifest.id, &decl_schedules);
        Ok(())
    }

    fn unwind_slot(&self, slot: &PluginSlot) {
        let unwound = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).unwind();
        for (scope, canvas_id) in unwound.canvases {
            let _ = self.bridge.canvas_close(&scope, &slot.manifest.id, &canvas_id);
        }
        let _ = self.bridge.remove_plugin_links(&slot.manifest.id);
        self.quotas.clear_plugin(&slot.manifest.id);
        crate::agent::sync_plugin_tool_policies(&self.tools());
    }

    fn schedule_summaries_for(&self, plugin_id: &str) -> Vec<PluginScheduleSummary> {
        let Ok(rows) = self.bridge.schedules_list(plugin_id) else {
            return Vec::new();
        };
        rows.into_iter()
            .filter_map(|row| {
                let spec: ScheduleSpec = serde_json::from_str(&row.spec_json).ok()?;
                Some(
                    StoredSchedule {
                        plugin: row.plugin,
                        spec,
                        declarative: row.declarative,
                        next_run_ms: row.next_run_ms,
                        last_run_ms: row.last_run_ms,
                        last_status: row.last_status,
                    }
                    .summary(),
                )
            })
            .collect()
    }

    fn slot_summary(&self, slot: &PluginSlot) -> PluginSummary {
        let schedules = if slot.enabled { self.schedule_summaries_for(&slot.manifest.id) } else { Vec::new() };
        slot.summary(schedules)
    }

    fn get_slot(&self, id: &str) -> Result<Arc<PluginSlot>> {
        let id = id.trim();
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("No plugin called `{id}` is installed on this host."))
    }

    fn hook_subscribed_slots(&self) -> Vec<Arc<PluginSlot>> {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| {
                s.enabled
                    && s.manifest.tier == PluginTier::Subprocess
                    && s.scope.lock().unwrap_or_else(|p| p.into_inner()).has_any_hooks()
            })
            .cloned()
            .collect()
    }

    fn interceptor_slots(&self, interceptor: &str) -> Vec<Arc<PluginSlot>> {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| {
                s.enabled
                    && s.manifest.tier == PluginTier::Subprocess
                    && s.scope.lock().unwrap_or_else(|p| p.into_inner()).intercepts(interceptor)
            })
            .cloned()
            .collect()
    }

    pub(crate) fn list(&self) -> Vec<PluginSummary> {
        let slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        slots.into_iter().map(|slot| self.slot_summary(&slot)).collect()
    }

    pub(crate) fn summary_of(&self, id: &str) -> Option<PluginSummary> {
        let slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(id.trim()).cloned()?;
        Some(self.slot_summary(&slot))
    }

    pub(crate) fn tools(&self) -> Vec<PluginToolSpec> {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|slot| slot.enabled)
            .flat_map(|slot| slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tools())
            .collect()
    }

    pub(crate) fn tool_policy(&self, mcp_name: &str) -> Option<(bool, bool)> {
        let (plugin_id, tool_name) = alton_proto::decode_plugin_tool_name(mcp_name)?;
        let slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(plugin_id)?.clone();
        if !slot.enabled {
            return None;
        }
        let guard = slot.scope.lock().unwrap_or_else(|p| p.into_inner());
        let spec = guard.tool(tool_name)?;
        Some((spec.auto_allow, spec.read_only))
    }

    pub(crate) async fn add_from_dir(&self, source: &Path) -> Result<PluginSummary> {
        let prelim = PluginManifest::load(source)?;
        if let Ok(existing) = self.get_slot(&prelim.id) {
            existing.stop_process().await;
            self.unwind_slot(&existing);
        }
        let (installed_dir, _) = install_plugin_dir(source, &self.plugins_root)?;
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.set_enabled(&prelim.id, true);
            st.save(&self.plugins_root)?;
        }
        let slot = self.mount_dir(&installed_dir)?;
        if let Err(why) = slot.ensure_warm(&self.alton_home, &self.bridge, &self.triggers).await {
            slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
        }
        self.outbox.nudge();
        self.triggers.nudge();
        Ok(self.slot_summary(&slot))
    }

    pub(crate) async fn add_mcp_plugin(
        &self,
        id: &str,
        name: Option<&str>,
        command: &[String],
        env: &BTreeMap<String, String>,
        secret_env: &BTreeMap<String, String>,
    ) -> Result<PluginSummary> {
        let manifest_text = synthesize_mcp_manifest_json(id, name, command, env, secret_env)?;
        std::fs::create_dir_all(&self.plugins_root)?;
        let staging = self.plugins_root.join(format!(".mcp-stage-{id}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        std::fs::write(staging.join(MANIFEST_FILE), manifest_text)?;
        let res = self.add_from_dir(&staging).await;
        let _ = std::fs::remove_dir_all(&staging);
        res
    }

    pub(crate) fn stage_proposal(
        &self,
        proposal: &PluginProposal,
        session_folders: &[PathBuf],
    ) -> Result<StagedPluginProposal> {
        stage_plugin_proposal(proposal, session_folders, &self.plugins_root)
    }

    pub(crate) async fn apply_staged_proposal(&self, staged: StagedPluginProposal) -> Result<PluginSummary> {
        self.add_from_dir(&staged.dir).await
    }

    pub(crate) async fn remove(&self, id: &str) -> Result<bool> {
        let id = id.trim();
        if !valid_plugin_id(id) {
            bail!("Invalid plugin id `{id}`.");
        }
        let removed_slot = self.slots.write().unwrap_or_else(|p| p.into_inner()).remove(id);
        let Some(slot) = removed_slot else {
            return Ok(false);
        };
        slot.stop_process().await;
        self.unwind_slot(&slot);
        self.secrets.forget_plugin(id);
        let _ = self.bridge.delete_outbox_cursor(id);
        let _ = self.bridge.schedule_delete_all(id);
        if slot.dir.exists() {
            let _ = std::fs::remove_dir_all(&slot.dir);
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.forget(id);
        let _ = st.save(&self.plugins_root);
        Ok(true)
    }

    pub(crate) async fn reload(&self, id: &str) -> Result<PluginSummary> {
        let prev = self.get_slot(id)?;
        prev.stop_process().await;
        self.unwind_slot(&prev);
        let fresh = self.mount_dir(&prev.dir)?;
        if fresh.enabled {
            fresh.ensure_warm(&self.alton_home, &self.bridge, &self.triggers).await?;
        }
        self.outbox.nudge();
        self.triggers.nudge();
        Ok(self.slot_summary(&fresh))
    }

    pub(crate) async fn set_enabled(&self, id: &str, enabled: bool) -> Result<PluginSummary> {
        let prev = self.get_slot(id)?;
        prev.stop_process().await;
        self.unwind_slot(&prev);
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.set_enabled(&prev.manifest.id, enabled);
            st.save(&self.plugins_root)?;
        }
        let fresh = self.mount_dir(&prev.dir)?;
        if enabled {
            if let Err(why) = fresh.ensure_warm(&self.alton_home, &self.bridge, &self.triggers).await {
                fresh.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
            }
            self.outbox.nudge();
            self.triggers.nudge();
        }
        Ok(self.slot_summary(&fresh))
    }

    pub(crate) async fn set_config(&self, id: &str, key: &str, value: Value) -> Result<PluginSummary> {
        let slot = self.get_slot(id)?;
        slot.storage.set_config_value(&slot.manifest.config, key, value)?;
        let maybe_proc = match &*slot.backend.lock().await {
            SlotBackend::Subprocess(p) if p.is_alive() => Some(p.clone()),
            _ => None,
        };
        if let Some(proc) = maybe_proc {
            let resolved = slot.storage.resolved_config(&slot.manifest.config);
            let _ = proc.request("plugin.config_changed", json!({ "config": resolved }), HOOK_TIMEOUT).await;
        }
        Ok(self.slot_summary(&slot))
    }

    pub(crate) fn set_secret(&self, id: &str, key: &str, value: Option<&str>) -> Result<PluginSummary> {
        let slot = self.get_slot(id)?;
        let key = key.trim();
        if !slot.manifest.secrets.iter().any(|s| s.key == key) {
            bail!("Plugin `{}` does not declare a secret named `{key}`.", slot.manifest.id);
        }
        self.secrets.set(&slot.manifest.id, key, value)?;
        Ok(self.slot_summary(&slot))
    }

    pub(crate) fn record_provider_quota(&self, plugin: &str, agent_id: &str, quota: AgentQuota) {
        self.quotas.report(plugin, agent_id, quota);
    }

    pub(crate) fn quota_for(&self, agent_id: &str) -> Option<AgentQuota> {
        self.quotas.get(agent_id)
    }

    pub(crate) fn provider_entries(&self, disabled_agents: &HashSet<String>) -> Vec<PluginProviderEntry> {
        let slots: Vec<Arc<PluginSlot>> = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| s.enabled && !s.manifest.providers.is_empty())
            .cloned()
            .collect();
        let mut out = Vec::new();
        for slot in slots {
            for prov in &slot.manifest.providers {
                let quota = self.quotas.get(&prov.id);
                let is_disabled = disabled_agents.contains(&prov.id);
                out.push(build_provider_entry(
                    &slot.manifest.id,
                    &slot.manifest.name,
                    prov,
                    &self.secrets,
                    quota,
                    is_disabled,
                ));
            }
        }
        out
    }

    pub(crate) fn openers(&self, local_screen: bool) -> Vec<Opener> {
        let slots: Vec<Arc<PluginSlot>> = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| s.enabled && !s.manifest.openers.is_empty())
            .cloned()
            .collect();
        let mut out = Vec::new();
        for slot in slots {
            for op in &slot.manifest.openers {
                if let Some(entry) = opener_entry(&slot.manifest.id, op, local_screen) {
                    out.push(entry);
                }
            }
        }
        out
    }

    pub(crate) fn open_in(&self, opener_raw: &str, local_screen: bool, target: PluginOpenTarget<'_>) -> Result<bool> {
        let Some((plugin_id, opener_id)) = parse_plugin_opener_id(opener_raw) else {
            return Ok(false);
        };
        let slot = self.get_slot(plugin_id)?;
        if !slot.enabled {
            bail!("Plugin `{plugin_id}` is disabled.");
        }
        let opener = slot
            .manifest
            .openers
            .iter()
            .find(|o| o.id == opener_id)
            .ok_or_else(|| anyhow!("Plugin `{plugin_id}` has no opener `{opener_id}`."))?;
        if let Some(canvas_slug) = &opener.canvas {
            let patch_state =
                build_canvas_opener_state(target.session, target.worktree, target.changed_files, target.patch_text);
            let existing = self.bridge.canvas_read(&CanvasScope::Host, plugin_id, canvas_slug, true);
            match existing {
                Ok(cur) => {
                    let mut merged_state = cur.get("state").cloned().unwrap_or_else(|| json!({}));
                    alton_proto::merge_json_state(&mut merged_state, patch_state);
                    let html = cur["html"].as_str().unwrap_or_default().to_owned();
                    let title = cur["title"].as_str().unwrap_or(opener.name.as_str()).to_owned();
                    let _ = self.bridge.canvas_open(CanvasUpsert {
                        scope: &CanvasScope::Host,
                        producer: plugin_id,
                        id: canvas_slug,
                        title: &title,
                        html: &html,
                        state: &merged_state,
                        focus: CanvasFocus::Auto,
                    })?;
                }
                Err(_) => {
                    let seed = slot
                        .manifest
                        .seed_canvases(&slot.dir)?
                        .into_iter()
                        .find(|c| &c.id == canvas_slug)
                        .ok_or_else(|| anyhow!("Canvas `{canvas_slug}` not found in plugin `{plugin_id}`."))?;
                    let mut merged_state = seed.state;
                    alton_proto::merge_json_state(&mut merged_state, patch_state);
                    let _ = self.bridge.canvas_open(CanvasUpsert {
                        scope: &CanvasScope::Host,
                        producer: plugin_id,
                        id: canvas_slug,
                        title: &seed.title,
                        html: &seed.html,
                        state: &merged_state,
                        focus: CanvasFocus::Auto,
                    })?;
                }
            }
            return Ok(true);
        }
        if !local_screen {
            bail!("Desktop command openers run on the host computer's own screen.");
        }
        execute_command_opener(&opener.command, target.worktree, target.landings)?;
        Ok(true)
    }

    pub(crate) fn record_session_origin(&self, session: &SessionId, plugin_id: &str) {
        self.session_origins.lock().unwrap_or_else(|p| p.into_inner()).insert(session.clone(), plugin_id.to_owned());
    }

    pub(crate) fn session_origin(&self, session: &SessionId) -> Option<String> {
        self.session_origins.lock().unwrap_or_else(|p| p.into_inner()).get(session).cloned()
    }

    pub(crate) fn take_session_origin(&self, session: &SessionId) -> Option<String> {
        self.session_origins.lock().unwrap_or_else(|p| p.into_inner()).remove(session)
    }

    pub(crate) async fn query_source(
        &self,
        prefix: &str,
        query: &str,
        session: Option<&SessionId>,
    ) -> Result<Vec<PluginSourceItem>> {
        let prefix = prefix.trim().to_ascii_lowercase();
        let slot = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .find(|s| {
                s.enabled
                    && s.manifest.tier == PluginTier::Subprocess
                    && s.manifest.sources.iter().any(|src| src.prefix == prefix)
            })
            .cloned();
        let Some(slot) = slot else {
            return Ok(Vec::new());
        };
        let started = Instant::now();
        let proc = slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await?;
        let res = proc
            .request(
                "plugin.source_query",
                json!({
                    "prefix": prefix,
                    "query": query,
                    "session": session.map(|s| s.0.as_str()),
                }),
                HOOK_TIMEOUT,
            )
            .await;
        match res {
            Ok(val) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(started.elapsed().as_millis() as u64);
                let mut out = Vec::new();
                if let Some(arr) = val["items"].as_array().or_else(|| val.as_array()) {
                    for raw in arr.iter().take(20) {
                        let Some(id) = raw["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let Some(title) = raw["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        out.push(PluginSourceItem {
                            plugin: slot.manifest.id.clone(),
                            prefix: prefix.clone(),
                            id: id.to_owned(),
                            title: title.to_owned(),
                            subtitle: raw["subtitle"].as_str().unwrap_or_default().trim().to_owned(),
                            url: raw["url"].as_str().unwrap_or_default().trim().to_owned(),
                        });
                    }
                }
                Ok(out)
            }
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                Err(why)
            }
        }
    }

    pub(crate) async fn card_action(
        &self,
        session: &SessionId,
        id: &str,
        card_id: &str,
        action_id: &str,
        payload: Value,
    ) -> Result<Value> {
        let slot = self.get_slot(id)?;
        let started = Instant::now();
        let proc = slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await?;
        let res = proc
            .request(
                "plugin.card_action",
                json!({
                    "session": session.0,
                    "card_id": card_id,
                    "action_id": action_id,
                    "payload": payload,
                }),
                CALL_TIMEOUT,
            )
            .await;
        match res {
            Ok(val) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(started.elapsed().as_millis() as u64);
                Ok(val)
            }
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                Err(why)
            }
        }
    }

    /// Expands a leading `/spell` command, resolves any `@<prefix>:<id>` context chips (and
    /// attaches their Results Tray links), and runs `session.turn.before` interceptors.
    pub(crate) async fn prepare_turn_prompt(
        &self,
        session: &SessionId,
        turn: u64,
        text: String,
        folders: &[PathBuf],
    ) -> String {
        let expanded = self.expand_leading_spell(session, text).await;
        let mut patch = self.resolve_source_mentions(session, &expanded).await;
        let intercept_patch = self.intercept_turn_before(session, turn, &expanded, folders).await;
        patch.blocks.extend(intercept_patch.blocks);
        patch.apply_to_prompt(expanded)
    }

    async fn expand_leading_spell(&self, session: &SessionId, text: String) -> String {
        let Some((cmd_name, args)) = parse_leading_spell(&text) else {
            return text;
        };
        let slot = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .find(|s| s.enabled && s.manifest.commands.iter().any(|c| c.name == cmd_name))
            .cloned();
        let Some(slot) = slot else {
            return text;
        };
        if let Ok(Some(template)) = slot.manifest.resolve_command_template(&slot.dir, cmd_name) {
            return expand_spell_template(&template, args);
        }
        if slot.manifest.tier != PluginTier::Subprocess {
            return text;
        }
        let started = Instant::now();
        let Ok(proc) = slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await else {
            return text;
        };
        match proc
            .request("plugin.command", json!({ "command": cmd_name, "args": args, "session": session.0 }), HOOK_TIMEOUT)
            .await
        {
            Ok(res) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(started.elapsed().as_millis() as u64);
                res["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()).map_or(text, str::to_owned)
            }
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                text
            }
        }
    }

    async fn resolve_source_mentions(&self, session: &SessionId, text: &str) -> TurnInterceptPatch {
        let mut out = TurnInterceptPatch::default();
        let prefix_map: BTreeMap<String, Arc<PluginSlot>> = {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            let mut map = BTreeMap::new();
            for slot in guard.values().filter(|s| s.enabled && s.manifest.tier == PluginTier::Subprocess) {
                for src in &slot.manifest.sources {
                    map.insert(src.prefix.clone(), slot.clone());
                }
            }
            map
        };
        if prefix_map.is_empty() {
            return out;
        }
        let known_prefixes: BTreeSet<String> = prefix_map.keys().cloned().collect();
        for (prefix, item_id) in extract_source_refs(text, &known_prefixes) {
            let Some(slot) = prefix_map.get(&prefix) else { continue };
            let started = Instant::now();
            let Ok(proc) = slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await else {
                continue;
            };
            let res = proc
                .request(
                    "plugin.source_resolve",
                    json!({ "prefix": prefix, "id": item_id, "session": session.0 }),
                    HOOK_TIMEOUT,
                )
                .await;
            match res {
                Ok(val) => {
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_ok(started.elapsed().as_millis() as u64);
                    out.merge_response(&slot.manifest.id, &val);
                    let link_obj = val.get("link").filter(|v| v.is_object()).unwrap_or(&val);
                    let title = link_obj["title"].as_str().unwrap_or(&item_id).trim().to_owned();
                    let url = sanitize_tray_url(link_obj["url"].as_str().unwrap_or_default()).unwrap_or_default();
                    let canvas = link_obj["canvas"].as_str().unwrap_or_default().trim().to_owned();
                    let kind_label = link_obj["kind_label"].as_str().unwrap_or(&prefix).trim().to_owned();
                    if !title.is_empty() && (!url.is_empty() || !canvas.is_empty()) {
                        let _ = self.bridge.session_link_item(
                            session,
                            &PluginLink {
                                plugin: slot.manifest.id.clone(),
                                id: item_id.clone(),
                                kind_label,
                                title,
                                url,
                                canvas,
                            },
                        );
                    }
                }
                Err(why) => {
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                }
            }
        }
        out
    }

    pub(crate) async fn call_plugin(
        &self,
        id: &str,
        session: Option<&SessionId>,
        canvas: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let slot = self.get_slot(id)?;
        let method = method.trim();
        if method.is_empty() {
            bail!("Plugin RPC `method` cannot be empty.");
        }
        if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open() {
            bail!("Plugin `{id}` circuit breaker is open after repeated errors. Run `altond plugin reload {id}`.");
        }
        let started = Instant::now();
        let proc = match slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await {
            Ok(p) => p,
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                return Err(why);
            }
        };
        let rpc_params = json!({
            "method": method,
            "params": params,
            "session": session.map(|s| s.0.as_str()),
            "canvas": canvas,
        });
        match proc.request("plugin.call", rpc_params, CALL_TIMEOUT).await {
            Ok(res) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(started.elapsed().as_millis() as u64);
                Ok(res)
            }
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                Err(why)
            }
        }
    }

    pub(crate) async fn call_tool(&self, session: &SessionId, id: &str, tool: &str, arguments: Value) -> Result<Value> {
        let slot = self.get_slot(id)?;
        if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open() {
            bail!("Plugin `{id}` circuit breaker is open after repeated errors.");
        }
        if slot.manifest.tier == PluginTier::Mcp {
            let started = Instant::now();
            let mcp = match slot.ensure_mcp_process(&self.alton_home, &self.bridge, &self.triggers).await {
                Ok(m) => m,
                Err(why) => {
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                    return Err(why);
                }
            };
            let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
            if !is_registered {
                bail!("MCP plugin `{id}` does not expose a tool named `{tool}`.");
            }
            return match mcp.call_tool(tool, arguments, CALL_TIMEOUT).await {
                Ok(res) => {
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_ok(started.elapsed().as_millis() as u64);
                    Ok(res)
                }
                Err(why) => {
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                    Err(why)
                }
            };
        }
        let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
        if !is_registered {
            bail!("Plugin `{id}` does not expose a tool named `{tool}`.");
        }
        let started = Instant::now();
        let proc = match slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await {
            Ok(p) => p,
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                return Err(why);
            }
        };
        let rpc_params = json!({
            "tool": tool,
            "arguments": arguments,
            "session": session.0,
        });
        match proc.request("plugin.tool_call", rpc_params, CALL_TIMEOUT).await {
            Ok(res) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(started.elapsed().as_millis() as u64);
                Ok(res)
            }
            Err(why) => {
                slot.scope
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record_err(started.elapsed().as_millis() as u64, format!("{why:#}"));
                Err(why)
            }
        }
    }

    pub(crate) fn on_canvas_event(
        self: &Arc<Self>,
        id: &str,
        scope: CanvasScope,
        canvas_id: String,
        action: String,
        payload: Value,
    ) {
        let Ok(slot) = self.get_slot(id) else { return };
        if !slot.enabled || slot.manifest.tier != PluginTier::Subprocess {
            return;
        }
        let home = self.alton_home.clone();
        let bridge = self.bridge.clone();
        let triggers = self.triggers.clone();
        tokio::spawn(async move {
            let Ok(proc) = slot.ensure_process(&home, &bridge, &triggers).await else { return };
            let session = scope.session_id().map(|s| s.0.clone());
            let _ = proc
                .request(
                    "plugin.canvas_event",
                    json!({
                        "session": session,
                        "canvas": canvas_id,
                        "action": action,
                        "payload": payload,
                    }),
                    HOOK_TIMEOUT,
                )
                .await;
        });
    }

    /// Persists a post-hook event to `state.sqlite`'s `plugin_outbox` and wakes the outbox drainer.
    pub(crate) fn emit_hook(&self, event: &str, session: Option<&SessionId>, payload: Value) {
        if self.bridge.enqueue_outbox_event(event, session, &payload).is_ok() {
            self.outbox.nudge();
        }
    }

    pub(super) async fn drain_outbox_once(&self) {
        for slot in self.hook_subscribed_slots() {
            let home = &self.alton_home;
            let bridge = &self.bridge;
            let triggers = &self.triggers;
            outbox::drain_plugin(&slot.manifest.id, &slot.scope, bridge.as_ref(), |rpc_payload| {
                let slot = slot.clone();
                async move {
                    let proc = slot.ensure_process(home, bridge, triggers).await?;
                    proc.request("plugin.hook", rpc_payload, HOOK_TIMEOUT).await.map(|_| ())
                }
            })
            .await;
        }
    }

    /// Executes any due durable schedules from `plugin_schedules` (`every_secs` or `cron`).
    pub(crate) async fn tick_due_schedules_once(&self) {
        let now = now_unix_ms();
        let Ok(due) = self.bridge.schedules_due(now) else { return };
        if due.is_empty() {
            return;
        }
        let mut changed_any = false;
        for row in due {
            let Ok(spec) = serde_json::from_str::<ScheduleSpec>(&row.spec_json) else {
                let _ = self.bridge.schedule_delete(&row.plugin, &row.schedule_id);
                continue;
            };
            let next_ms = spec.compute_next_ms(now).unwrap_or_else(|| now.saturating_add(60_000));
            let Ok(slot) = self.get_slot(&row.plugin) else {
                let _ = self.bridge.schedule_delete(&row.plugin, &row.schedule_id);
                continue;
            };
            if !slot.enabled || slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open() {
                let _ =
                    self.bridge.schedule_update_run(&row.plugin, &row.schedule_id, row.last_run_ms, next_ms, "paused");
                continue;
            }
            let started = Instant::now();
            let outcome: Result<String> = match slot.manifest.tier {
                PluginTier::Declarative => match &spec.prompt {
                    Some(rel) => match read_plugin_asset(&slot.dir, rel) {
                        Ok(prompt_text) => {
                            let budget = slot
                                .scope
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .try_consume_wake_budget(&slot.manifest.id);
                            match budget {
                                Ok(()) => self
                                    .bridge
                                    .session_create(&slot.manifest.id, prompt_text.trim(), &spec.folders, None)
                                    .map(|sid| format!("started {}", sid.0)),
                                Err(why) => Err(why),
                            }
                        }
                        Err(why) => Err(why),
                    },
                    None => Err(anyhow!("missing prompt asset")),
                },
                PluginTier::Subprocess => {
                    match slot.ensure_process(&self.alton_home, &self.bridge, &self.triggers).await {
                        Ok(proc) => proc
                            .request(
                                "plugin.trigger",
                                json!({
                                    "id": spec.id,
                                    "scheduled_ms": row.next_run_ms,
                                    "fired_ms": now,
                                    "payload": spec.payload,
                                }),
                                CALL_TIMEOUT,
                            )
                            .await
                            .map(|val| val["status"].as_str().unwrap_or("ok").to_owned()),
                        Err(why) => Err(why),
                    }
                }
                PluginTier::Mcp => Ok("skipped".to_owned()),
            };
            let status = match outcome {
                Ok(msg) => {
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_ok(started.elapsed().as_millis() as u64);
                    msg
                }
                Err(why) => {
                    let err_text = format!("{why:#}");
                    slot.scope
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .record_err(started.elapsed().as_millis() as u64, err_text.clone());
                    format!("error: {err_text}")
                }
            };
            let _ = self.bridge.schedule_update_run(&row.plugin, &row.schedule_id, now, next_ms, &status);
            changed_any = true;
        }
        if changed_any {
            self.bridge.on_settings_changed();
        }
    }

    pub(crate) async fn intercept_worktree_setup(
        &self,
        session: &SessionId,
        origin: &Path,
        worktree: &Path,
        branch: &str,
    ) -> Result<WorktreeSetupPatch> {
        let mut out = WorktreeSetupPatch::default();
        let payload = json!({
            "session": session.0,
            "origin": origin.to_string_lossy(),
            "worktree": worktree.to_string_lossy(),
            "branch": branch,
        });
        for slot in self.interceptor_slots("worktree.setup") {
            match slot
                .run_intercept(
                    &self.alton_home,
                    &self.bridge,
                    &self.triggers,
                    "worktree.setup",
                    &payload,
                    WORKTREE_SETUP_TIMEOUT,
                )
                .await
            {
                Ok(Some(res)) => {
                    out.merge_response(&slot.manifest.id, &res);
                    if let Some(abort) = &out.abort {
                        bail!("{abort}");
                    }
                }
                Ok(None) if slot.manifest.strict => {
                    bail!("Strict plugin `{}` circuit breaker is open during `worktree.setup`.", slot.manifest.id);
                }
                Ok(None) => {}
                Err(why) if slot.manifest.strict => return Err(why),
                Err(_) => {}
            }
        }
        Ok(out)
    }

    pub(crate) async fn intercept_worktree_teardown(
        &self,
        session: &SessionId,
        origin: &Path,
        worktree: &Path,
        branch: &str,
        landed: bool,
    ) -> Option<String> {
        let payload = json!({
            "session": session.0,
            "origin": origin.to_string_lossy(),
            "worktree": worktree.to_string_lossy(),
            "branch": branch,
            "landed": landed,
        });
        for slot in self.interceptor_slots("worktree.teardown") {
            match slot
                .run_intercept(
                    &self.alton_home,
                    &self.bridge,
                    &self.triggers,
                    "worktree.teardown",
                    &payload,
                    WORKTREE_TEARDOWN_TIMEOUT,
                )
                .await
            {
                Ok(Some(res)) => {
                    if let Some(reason) = res["block_reason"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        return Some(format!("Plugin `{}` blocked teardown: {reason}", slot.manifest.id));
                    }
                }
                Err(why) if slot.manifest.strict => {
                    return Some(format!("Strict plugin `{}` teardown failed: {why:#}", slot.manifest.id));
                }
                _ => {}
            }
        }
        None
    }

    pub(crate) async fn intercept_agent_spawn(
        &self,
        session: &SessionId,
        agent: &str,
        folders: &[PathBuf],
        read_only: bool,
    ) -> SpawnInterceptPatch {
        let mut out = SpawnInterceptPatch::default();
        let slots = self.interceptor_slots("agent.spawn.before");
        if slots.is_empty() {
            return out;
        }
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let payload = json!({
            "session": session.0,
            "agent": agent,
            "folders": folders_str,
            "read_only": read_only,
        });
        for slot in slots {
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.alton_home,
                    &self.bridge,
                    &self.triggers,
                    "agent.spawn.before",
                    &payload,
                    SPAWN_INTERCEPT_TIMEOUT,
                )
                .await
            {
                out.merge_response(&res);
            }
        }
        out
    }

    pub(crate) async fn intercept_turn_before(
        &self,
        session: &SessionId,
        turn: u64,
        text: &str,
        folders: &[PathBuf],
    ) -> TurnInterceptPatch {
        let mut out = TurnInterceptPatch::default();
        let slots = self.interceptor_slots("session.turn.before");
        if slots.is_empty() {
            return out;
        }
        let origin = self.session_origin(session);
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let payload = json!({
            "session": session.0,
            "turn": turn,
            "text": text,
            "folders": folders_str,
            "origin_plugin": origin,
        });
        for slot in slots {
            if origin.as_deref() == Some(slot.manifest.id.as_str()) {
                continue;
            }
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.alton_home,
                    &self.bridge,
                    &self.triggers,
                    "session.turn.before",
                    &payload,
                    TURN_INTERCEPT_TIMEOUT,
                )
                .await
            {
                out.merge_response(&slot.manifest.id, &res);
            }
        }
        out
    }

    pub(crate) async fn intercept_permission_classify(
        &self,
        params: &Value,
        allowed_roots: &[PathBuf],
    ) -> Option<PluginVerdict> {
        let slots = self.interceptor_slots("permission.classify");
        if slots.is_empty() {
            return None;
        }
        let roots: Vec<String> = allowed_roots.iter().map(|r| r.to_string_lossy().into_owned()).collect();
        let payload = json!({
            "toolCall": params["toolCall"],
            "allowedRoots": roots,
        });
        let mut saw_ask = false;
        let mut allow_reason: Option<String> = None;
        for slot in slots {
            match slot
                .run_intercept(
                    &self.alton_home,
                    &self.bridge,
                    &self.triggers,
                    "permission.classify",
                    &payload,
                    CLASSIFY_INTERCEPT_TIMEOUT,
                )
                .await
            {
                Ok(Some(res)) => match parse_verdict(&slot.manifest.id, &res) {
                    PluginVerdict::Deny(reason) => return Some(PluginVerdict::Deny(reason)),
                    PluginVerdict::Ask => saw_ask = true,
                    PluginVerdict::Allow(reason) => {
                        if allow_reason.is_none() {
                            allow_reason = Some(reason);
                        }
                    }
                },
                Ok(None) | Err(_) => saw_ask = true,
            }
        }
        if saw_ask {
            Some(PluginVerdict::Ask)
        } else {
            Some(allow_reason.map(PluginVerdict::Allow).unwrap_or(PluginVerdict::Ask))
        }
    }

    #[cfg(test)]
    pub(crate) async fn shutdown(&self) {
        self.outbox.stop();
        self.triggers.stop();
        let slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        for slot in slots {
            slot.stop_process().await;
        }
    }
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        self.outbox.stop();
        self.triggers.stop();
        if let Ok(slots) = self.slots.read() {
            for slot in slots.values() {
                if let Ok(mut guard) = slot.backend.try_lock() {
                    match std::mem::take(&mut *guard) {
                        SlotBackend::None => {}
                        SlotBackend::Subprocess(proc) => proc.terminate(),
                        SlotBackend::Mcp(mcp) => mcp.terminate(),
                    }
                }
            }
        }
    }
}
