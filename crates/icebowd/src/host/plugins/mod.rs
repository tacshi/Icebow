//! Host-owned Plugin System (`icebow-plugin/1` + `"tier": "mcp"` bridge).
//!
//! Loads `icebow-plugin.json` packages from `<ICEBOW_HOME>/plugins/<id>`, manages reversible
//! `EffectScope`s, supervises OS-sandboxed Tier 1 and MCP subprocesses behind capability-gated
//! JSON-RPC 2.0, runs bounded synchronous `plugin.intercept` pre-hooks with a 5-strike circuit
//! breaker, executes durable schedules, and drains `Seq` post-hooks from `state.sqlite`.

mod builtin;
mod connections;
mod extensions;
mod intercept;
mod manifest;
mod mcp_bridge;
mod outbox;
mod sandbox;
mod scope;
mod skills;
mod sources;
mod subprocess;
mod sync;
#[cfg(test)]
mod tests;
mod triggers;
mod updates;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
#[cfg(test)]
use icebow_proto::PluginProposal;
use icebow_proto::{
    BuiltInPlugin, CanvasDisplay, CanvasFocus, CanvasMcpApp, CanvasScope, MAX_CANVAS_HTML, MAX_CANVAS_MCP_PAYLOAD,
    PluginScheduleSummary, PluginSecretStatus, PluginSourceInfo, PluginSourceItem, PluginSummary, PluginSyncState,
    PluginTier, PluginToolSpec, PluginUpdateStatus, SessionId, valid_canvas_slug, valid_plugin_id,
    valid_source_item_id,
};
use serde_json::{Value, json};

use super::shared::Shared;
use crate::machine::vault::SecretVault;

pub(crate) use self::{
    connections::{HostConnections, discover_oauth, identify_key},
    extensions::{PluginOpenTarget, build_plugin_delete_request, build_plugin_save_request},
    intercept::{PluginVerdict, SpawnInterceptPatch, TurnInterceptPatch, WorktreeSetupPatch},
    subprocess::{BridgeFuture, CanvasMutation, CanvasUpsert, HostBridge, MAX_APPROVAL_TEXT, PluginApprovalPrompt},
};
use self::{
    extensions::ProviderQuotaStore,
    intercept::{
        CLASSIFY_INTERCEPT_TIMEOUT, COMPACT_INTERCEPT_TIMEOUT, CompactInterceptPatch, SPAWN_INTERCEPT_TIMEOUT,
        TURN_INTERCEPT_TIMEOUT, WORKTREE_SETUP_TIMEOUT, WORKTREE_TEARDOWN_TIMEOUT, parse_verdict,
    },
    manifest::{
        CachedUpdateCheck, MANIFEST_FILE, McpTransport, PluginManifest, PluginSource, PluginsState, ResolvedSeedCanvas,
        read_plugin_asset,
    },
    mcp_bridge::{McpBridgeProcess, StreamableHttpMcpClient},
    outbox::Outbox,
    scope::{BreakerToken, EffectScope, PluginStorage},
    skills::{format_skill_index, read_plugin_skill_file},
    sources::{expand_spell_template, extract_source_refs, parse_leading_spell},
    subprocess::{
        CALL_TIMEOUT, DeclaredToolPolicy, HOOK_TIMEOUT, HostContext, PgidRegistry, PluginProcess, RpcCallError,
        is_plugin_peer, sanitize_plugin_link,
    },
    triggers::{Schedules, StoredSchedule, now_unix_ms},
    updates::{copy_plugin_source_to_staging, hash_plugin_dir},
};

const AUTOCOMPLETE_TIMEOUT: Duration = Duration::from_millis(1_200);
const PREPARE_TURN_DEADLINE: Duration = Duration::from_millis(2_500);

static INSTALL_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
enum SlotBackend {
    #[default]
    None,
    Subprocess {
        proc: Arc<PluginProcess>,
        secret_gen: u64,
        roots: Vec<PathBuf>,
    },
    Mcp {
        proc: Arc<McpBridgeProcess>,
        secret_gen: u64,
        roots: Vec<PathBuf>,
    },
    McpHttp {
        client: Arc<StreamableHttpMcpClient>,
    },
}

impl SlotBackend {
    fn status(&self) -> (bool, bool) {
        match self {
            SlotBackend::None => (false, false),
            SlotBackend::Subprocess { proc: p, .. } => (p.is_alive(), p.is_sandboxed()),
            SlotBackend::Mcp { proc: m, .. } => (m.is_alive(), m.is_sandboxed()),
            SlotBackend::McpHttp { client } => (client.is_alive(), true),
        }
    }
}

/// RAII guard ensuring half-open probe flags are released if a call future is cancelled mid-flight.
struct CallGuard<'a> {
    scope: &'a Mutex<EffectScope>,
    token: Option<BreakerToken>,
}

impl<'a> CallGuard<'a> {
    fn acquire(scope: &'a Mutex<EffectScope>) -> Option<Self> {
        let tok = scope.lock().unwrap_or_else(|p| p.into_inner()).try_acquire_call()?;
        Some(Self { scope, token: Some(tok) })
    }

    fn finish_ok(mut self, latency_ms: u64) {
        if let Some(tok) = self.token.take() {
            self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_ok(tok, latency_ms);
        }
    }

    fn finish_err(mut self, latency_ms: u64, err: &RpcCallError) {
        if let Some(tok) = self.token.take() {
            let mut g = self.scope.lock().unwrap_or_else(|p| p.into_inner());
            match err {
                RpcCallError::App(msg) => g.record_app_err(tok, latency_ms, msg.clone()),
                RpcCallError::Transport(msg) => g.record_transport_err(tok, latency_ms, msg.clone()),
            }
        }
    }
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        if let Some(tok) = self.token.take() {
            self.scope.lock().unwrap_or_else(|p| p.into_inner()).abort_call(tok);
        }
    }
}

struct PluginSlot {
    dir: PathBuf,
    manifest: PluginManifest,
    enabled: bool,
    decommissioned: AtomicBool,
    secret_gen: AtomicU64,
    scope: Arc<Mutex<EffectScope>>,
    storage: Arc<PluginStorage>,
    secrets: Arc<SecretVault>,
    connections: Arc<HostConnections>,
    pgids: PgidRegistry,
    backend: Arc<tokio::sync::Mutex<SlotBackend>>,
}

impl PluginSlot {
    fn needs_workspace_roots_rebind(&self, prev_roots: &[PathBuf], cur_roots: &[PathBuf]) -> bool {
        matches!(self.manifest.permissions.filesystem.as_str(), "worktree_read" | "worktree_write")
            && prev_roots != cur_roots
    }
    fn should_prewarm(&self) -> bool {
        if !self.enabled {
            return false;
        }
        match self.manifest.tier {
            PluginTier::Mcp => true,
            PluginTier::Subprocess => {
                self.manifest.runtime.persistent
                    || !self.manifest.sources.is_empty()
                    || !self.manifest.commands.is_empty()
                    || !self.manifest.interceptors.is_empty()
            }
            PluginTier::Declarative | PluginTier::Unknown => false,
        }
    }

    fn summary(
        &self,
        schedules: Vec<PluginScheduleSummary>,
        source: PluginSourceInfo,
        installed_hash: String,
        secret_versions: &BTreeMap<String, u64>,
        local_enabled_override: Option<bool>,
        update: Option<PluginUpdateStatus>,
    ) -> PluginSummary {
        let (running, sandboxed) = self.backend.try_lock().map_or((false, false), |g| g.status());
        let mut scope = self.scope.lock().unwrap_or_else(|p| p.into_inner());
        let secrets = self
            .manifest
            .secrets
            .iter()
            .map(|sec| {
                let configured = self.secrets.is_configured(&self.manifest.id, &sec.key);
                let secret_version = if configured {
                    secret_versions.get(&sec.key).copied().unwrap_or(0)
                } else {
                    0
                };
                PluginSecretStatus {
                    key: sec.key.clone(),
                    label: sec.label.clone(),
                    description: sec.description.clone(),
                    configured,
                    secret_version,
                }
            })
            .collect();
        PluginSummary {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            description: self.manifest.description.clone(),
            tier: self.manifest.tier,
            built_in: builtin::is_built_in(&self.manifest.id),
            source,
            installed_hash,
            update,
            enabled: self.enabled,
            running,
            sandboxed,
            inject: self.manifest.inject.clone(),
            tools: scope.tool_names(),
            canvases: scope.canvas_ids(),
            hooks: scope.hook_names(),
            interceptors: scope.interceptor_names(),
            commands: if self.enabled { self.manifest.declared_command_specs() } else { Vec::new() },
            skills: if self.enabled { self.manifest.skill_names() } else { Vec::new() },
            sources: if self.enabled { self.manifest.declared_source_specs() } else { Vec::new() },
            config_schema: self.manifest.config.clone(),
            config_values: self.storage.resolved_config(&self.manifest.config),
            secrets,
            schedules: if self.enabled { schedules } else { Vec::new() },
            openers: if self.enabled { self.manifest.declared_opener_specs() } else { Vec::new() },
            dock: if self.enabled { self.manifest.declared_dock_items(|id| scope.dock_badge(id)) } else { Vec::new() },
            auth: self.manifest.declared_auth_specs(),
            providers: if self.enabled {
                self.manifest.providers.iter().map(|p| p.id.clone()).collect()
            } else {
                Vec::new()
            },
            trouble: if !scope.trouble().is_empty() {
                scope.trouble().to_owned()
            } else if self.enabled && matches!(self.manifest.tier, PluginTier::Subprocess | PluginTier::Mcp) {
                sandbox::availability_trouble().unwrap_or_default().to_owned()
            } else {
                String::new()
            },
            platforms: sync::normalize_platforms(&self.manifest.platforms),
            local_enabled_override,
            scorecard: scope.scorecard(),
        }
    }

    fn build_host_context(&self, bridge: &Arc<dyn HostBridge>, triggers: &Arc<Schedules>) -> Arc<HostContext> {
        let declared_tool_policies = self
            .manifest
            .tools
            .iter()
            .map(|t| {
                (
                    t.name.clone(),
                    DeclaredToolPolicy {
                        auto_allow: t.auto_allow,
                        read_only: t.read_only,
                        approval: t.approval,
                        untrusted_output: t.untrusted_output,
                    },
                )
            })
            .collect::<HashMap<_, _>>();
        let declared_auth =
            self.manifest.declared_auth_specs().into_iter().map(|spec| (spec.id.clone(), spec)).collect();
        let declared_providers = self.manifest.providers.iter().map(|p| p.id.clone()).collect::<HashSet<_>>();
        let declared_dock_ids = self.manifest.dock.iter().map(|d| d.id.clone()).collect::<HashSet<_>>();
        Arc::new(HostContext {
            plugin_id: self.manifest.id.clone(),
            inject: self.manifest.inject.iter().cloned().collect::<HashSet<_>>(),
            allowed_secrets: self.manifest.permissions.secrets.iter().cloned().collect::<HashSet<_>>(),
            allowed_auth: self.manifest.permissions.auth.iter().cloned().collect::<HashSet<_>>(),
            declared_auth,
            declared_tool_policies,
            declared_providers,
            declared_dock_ids,
            config_schema: self.manifest.config.clone(),
            scope: self.scope.clone(),
            storage: self.storage.clone(),
            secrets: self.secrets.clone(),
            connections: self.connections.clone(),
            bridge: bridge.clone(),
            schedules: triggers.clone(),
            pgids: self.pgids.clone(),
        })
    }

    async fn ensure_process(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
    ) -> std::result::Result<Arc<PluginProcess>, RpcCallError> {
        if !self.enabled || self.decommissioned.load(Ordering::SeqCst) {
            return Err(RpcCallError::App(format!("Plugin `{}` is disabled.", self.manifest.id)));
        }
        if self.manifest.tier != PluginTier::Subprocess {
            return Err(RpcCallError::App(format!(
                "Plugin `{}` does not run an `icebow-plugin/1` subprocess.",
                self.manifest.id
            )));
        }
        let mut guard = self.backend.lock().await;
        if self.decommissioned.load(Ordering::SeqCst) {
            return Err(RpcCallError::App(format!("Plugin `{}` was reloaded or disabled.", self.manifest.id)));
        }
        let cur_secret_gen = self.secret_gen.load(Ordering::SeqCst);
        let cur_roots = bridge.workspace_roots();
        if let SlotBackend::Subprocess { proc: existing, secret_gen, roots } = &*guard {
            if *secret_gen == cur_secret_gen && !self.needs_workspace_roots_rebind(roots, &cur_roots) {
                if existing.is_alive() {
                    return Ok(existing.clone());
                }
                self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_restart();
            } else {
                let _ = existing.request("plugin.shutdown", json!({}), Duration::from_millis(250)).await;
                existing.terminate();
            }
        }
        let ctx = self.build_host_context(bridge, triggers);
        let child_env = self.manifest.runtime.resolve_child_env(&self.manifest.id, &self.secrets);
        let spawned = PluginProcess::spawn(
            icebow_home,
            &self.dir,
            &self.manifest.runtime.command,
            &child_env,
            &self.manifest.permissions,
            ctx,
        )
        .await?;
        *guard = SlotBackend::Subprocess { proc: spawned.clone(), secret_gen: cur_secret_gen, roots: cur_roots };
        Ok(spawned)
    }

    async fn ensure_mcp_process(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
    ) -> std::result::Result<Arc<McpBridgeProcess>, RpcCallError> {
        if !self.enabled || self.decommissioned.load(Ordering::SeqCst) {
            return Err(RpcCallError::App(format!("Plugin `{}` is disabled.", self.manifest.id)));
        }
        if self.manifest.tier != PluginTier::Mcp {
            return Err(RpcCallError::App(format!("Plugin `{}` is not an MCP-tier plugin.", self.manifest.id)));
        }
        let mut guard = self.backend.lock().await;
        if self.decommissioned.load(Ordering::SeqCst) {
            return Err(RpcCallError::App(format!("Plugin `{}` was reloaded or disabled.", self.manifest.id)));
        }
        let cur_secret_gen = self.secret_gen.load(Ordering::SeqCst);
        let cur_roots = bridge.workspace_roots();
        if let SlotBackend::Mcp { proc: existing, secret_gen, roots } = &*guard {
            if *secret_gen == cur_secret_gen && !self.needs_workspace_roots_rebind(roots, &cur_roots) {
                if existing.is_alive() {
                    return Ok(existing.clone());
                }
                self.scope.lock().unwrap_or_else(|p| p.into_inner()).record_restart();
            } else {
                existing.terminate();
            }
        }
        let ctx = self.build_host_context(bridge, triggers);
        let child_env = self.manifest.runtime.resolve_child_env(&self.manifest.id, &self.secrets);
        let spawned = McpBridgeProcess::spawn(
            icebow_home,
            &self.dir,
            &self.manifest.runtime.command,
            &child_env,
            &self.manifest.permissions,
            ctx,
        )
        .await?;
        *guard = SlotBackend::Mcp { proc: spawned.clone(), secret_gen: cur_secret_gen, roots: cur_roots };
        Ok(spawned)
    }

    async fn ensure_mcp_http(
        &self,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
    ) -> std::result::Result<Arc<StreamableHttpMcpClient>, RpcCallError> {
        if !self.enabled || self.decommissioned.load(Ordering::SeqCst) {
            return Err(RpcCallError::App(format!("Plugin `{}` is disabled.", self.manifest.id)));
        }
        if self.manifest.tier != PluginTier::Mcp || self.manifest.runtime.transport != McpTransport::StreamableHttp {
            return Err(RpcCallError::App(format!(
                "Plugin `{}` is not a Streamable HTTP MCP plugin.",
                self.manifest.id
            )));
        }
        let mut guard = self.backend.lock().await;
        if self.decommissioned.load(Ordering::SeqCst) {
            return Err(RpcCallError::App(format!("Plugin `{}` was reloaded or disabled.", self.manifest.id)));
        }
        if let SlotBackend::McpHttp { client } = &*guard
            && client.is_alive()
        {
            return Ok(client.clone());
        }
        let ctx = self.build_host_context(bridge, triggers);
        let url = self.manifest.runtime.url.clone().unwrap_or_default();
        let auth = self.manifest.runtime.auth.as_deref().and_then(|id| ctx.declared_auth.get(id).cloned());
        let client = StreamableHttpMcpClient::connect(url, auth, ctx).await?;
        *guard = SlotBackend::McpHttp { client: client.clone() };
        Ok(client)
    }

    /// Executes a single deadline-bounded subprocess call (including spawn + handshake), enforcing
    /// the 5-strike transport circuit breaker and single-flight half-open recovery.
    async fn call_subprocess_bounded(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value> {
        let Some(guard) = CallGuard::acquire(&self.scope) else {
            bail!(
                "Plugin `{}` circuit breaker is open after repeated transport errors. Run `icebowd plugin reload {}`.",
                self.manifest.id,
                self.manifest.id
            );
        };
        let started = Instant::now();
        let fut = async {
            let proc = self.ensure_process(icebow_home, bridge, triggers).await?;
            proc.request(method, params, timeout).await
        };
        match tokio::time::timeout(timeout, fut).await {
            Ok(Ok(val)) => {
                guard.finish_ok(started.elapsed().as_millis() as u64);
                Ok(val)
            }
            Ok(Err(rpc_err)) => {
                let msg = rpc_err.to_string();
                guard.finish_err(started.elapsed().as_millis() as u64, &rpc_err);
                Err(anyhow!("{msg}"))
            }
            Err(_) => {
                let err = RpcCallError::Transport(format!(
                    "Plugin `{}` timed out after {}ms on `{method}`.",
                    self.manifest.id,
                    timeout.as_millis()
                ));
                let msg = err.to_string();
                guard.finish_err(started.elapsed().as_millis() as u64, &err);
                Err(anyhow!("{msg}"))
            }
        }
    }

    async fn ensure_warm(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
    ) -> Result<()> {
        if !self.should_prewarm() {
            return Ok(());
        }
        match self.manifest.tier {
            PluginTier::Subprocess => {
                let _ = self.ensure_process(icebow_home, bridge, triggers).await.map_err(|e| anyhow!("{e}"))?;
                Ok(())
            }
            PluginTier::Mcp => {
                if self.manifest.runtime.transport == McpTransport::StreamableHttp {
                    let _ = self.ensure_mcp_http(bridge, triggers).await.map_err(|e| anyhow!("{e}"))?;
                } else {
                    let _ = self.ensure_mcp_process(icebow_home, bridge, triggers).await.map_err(|e| anyhow!("{e}"))?;
                }
                Ok(())
            }
            PluginTier::Declarative | PluginTier::Unknown => Ok(()),
        }
    }

    /// Stops any live process on this slot, waits for it to exit and release OS handles, and
    /// returns the held backend lock so callers can safely swap files on disk without a race.
    async fn stop_and_hold_backend(&self) -> tokio::sync::MutexGuard<'_, SlotBackend> {
        let mut guard = self.backend.lock().await;
        match std::mem::take(&mut *guard) {
            SlotBackend::None => {}
            SlotBackend::Subprocess { proc, .. } => {
                let _ = proc.request("plugin.shutdown", json!({}), Duration::from_millis(500)).await;
                proc.terminate_and_wait(Duration::from_secs(2)).await;
            }
            SlotBackend::Mcp { proc: mcp, .. } => {
                mcp.terminate_and_wait(Duration::from_secs(2)).await;
            }
            SlotBackend::McpHttp { client } => {
                client.terminate();
            }
        }
        guard
    }

    async fn stop_process(&self) {
        self.decommissioned.store(true, Ordering::SeqCst);
        drop(self.stop_and_hold_backend().await);
    }

    async fn run_intercept(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
        interceptor: &str,
        payload: &Value,
        timeout: Duration,
    ) -> Result<Option<Value>> {
        if self.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
            return Ok(None);
        }
        match self
            .call_subprocess_bounded(
                icebow_home,
                bridge,
                triggers,
                "plugin.intercept",
                json!({ "interceptor": interceptor, "payload": payload }),
                timeout,
            )
            .await
        {
            Ok(val) => Ok(Some(val)),
            Err(why) => Err(why),
        }
    }
}

struct StagedUpdate {
    dir: PathBuf,
    staged_hash: String,
    source: PluginSource,
}

impl Drop for StagedUpdate {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

pub(crate) struct PluginManager {
    icebow_home: PathBuf,
    plugins_root: PathBuf,
    data_root: PathBuf,
    shared: Arc<Shared>,
    secrets: Arc<SecretVault>,
    connections: Arc<HostConnections>,
    quotas: Arc<ProviderQuotaStore>,
    pgids: PgidRegistry,
    bridge: Arc<dyn HostBridge>,
    outbox: Arc<Outbox>,
    triggers: Arc<Schedules>,
    state: Mutex<PluginsState>,
    slots: RwLock<BTreeMap<String, Arc<PluginSlot>>>,
    lifecycle_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    session_origins: Mutex<HashMap<SessionId, Option<String>>>,
    staged_updates: Mutex<HashMap<String, StagedUpdate>>,
    update_stop: Arc<AtomicBool>,
    sync_notify: Arc<tokio::sync::Notify>,
    sync_reconcile_lock: tokio::sync::Mutex<()>,
    sync_states: Mutex<BTreeMap<String, PluginSyncState>>,
    /// Lowercased `expected_hash` that last triggered `PluginSyncState::HashMismatch` per plugin,
    /// kept so reconcile does not flip back to `WaitingForSource` and loop until the hash changes.
    hash_mismatch_hashes: Mutex<HashMap<String, String>>,
    #[cfg(test)]
    host_id_override: Mutex<Option<String>>,
}

impl PluginManager {
    pub(in crate::host) fn open(
        home: &Path,
        bridge: Arc<dyn HostBridge>,
        shared: Arc<Shared>,
        connections: Arc<HostConnections>,
    ) -> Result<Arc<Self>> {
        let plugins_root = home.join("plugins");
        let data_root = plugins_root.join("data");
        let secrets = Arc::new(SecretVault::open(&plugins_root)?);
        let state = PluginsState::load(&plugins_root);
        let mgr = Arc::new(Self {
            icebow_home: home.to_path_buf(),
            plugins_root,
            data_root,
            shared: shared.clone(),
            secrets,
            connections,
            quotas: Arc::new(ProviderQuotaStore::default()),
            pgids: Arc::new(Mutex::new(HashSet::new())),
            bridge,
            outbox: Arc::new(Outbox::new(shared.clone())),
            triggers: Arc::new(Schedules::new(shared)),
            state: Mutex::new(state),
            slots: RwLock::new(BTreeMap::new()),
            lifecycle_locks: Mutex::new(HashMap::new()),
            session_origins: Mutex::new(HashMap::new()),
            staged_updates: Mutex::new(HashMap::new()),
            update_stop: Arc::new(AtomicBool::new(false)),
            sync_notify: Arc::new(tokio::sync::Notify::new()),
            sync_reconcile_lock: tokio::sync::Mutex::new(()),
            sync_states: Mutex::new(BTreeMap::new()),
            hash_mismatch_hashes: Mutex::new(HashMap::new()),
            #[cfg(test)]
            host_id_override: Mutex::new(None),
        });
        mgr.seed_built_ins();
        mgr.sync_built_ins();
        mgr.discover_installed();
        mgr.migrate_legacy_sync_state();
        Ok(mgr)
    }

    pub(crate) fn is_plugin_peer_pid(&self, peer_pid: u32) -> bool {
        is_plugin_peer(&self.pgids, peer_pid)
    }

    fn lifecycle_lock(&self, plugin_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.lifecycle_locks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry(plugin_id.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Starts persistent/interactive/MCP plugins, the durable `Seq` outbox worker, and schedules.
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
            .filter(|s| s.should_prewarm())
            .cloned()
            .collect();
        for slot in warm_slots {
            let home = self.icebow_home.clone();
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
        self.spawn_update_checker();
        self.spawn_sync_reconciler();
    }

    fn discover_installed(&self) {
        let Ok(entries) = std::fs::read_dir(&self.plugins_root) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join(MANIFEST_FILE).is_file() {
                continue;
            }
            let enabled = PluginManifest::load(&path)
                .ok()
                .is_some_and(|m| self.state.lock().unwrap_or_else(|p| p.into_inner()).is_enabled(&m.id));
            match self.prepare_slot(&path, enabled) {
                Ok((slot, seeds)) => {
                    let _ = self.commit_slot_swap(slot, seeds, false);
                }
                Err(why) => {
                    crate::host_log!("skipping plugin {}: {why:#}", path.display());
                }
            }
        }
    }

    /// Loads and validates a plugin slot and its seed canvas assets without mutating live host state.
    fn prepare_slot(&self, dir: &Path, enabled: bool) -> Result<(Arc<PluginSlot>, Vec<ResolvedSeedCanvas>)> {
        let manifest = PluginManifest::load(dir)?;
        let storage = Arc::new(PluginStorage::open(&self.data_root, &manifest.id)?);
        let seeds = if enabled { manifest.seed_canvases(dir)? } else { Vec::new() };
        let mut scope_inner = EffectScope::default();
        if enabled {
            scope_inner.seed(manifest.declared_tool_specs(), &manifest.hooks, &manifest.interceptors);
        }
        let slot = Arc::new(PluginSlot {
            dir: dir.to_path_buf(),
            manifest,
            enabled,
            decommissioned: AtomicBool::new(false),
            secret_gen: AtomicU64::new(0),
            scope: Arc::new(Mutex::new(scope_inner)),
            storage,
            secrets: self.secrets.clone(),
            connections: self.connections.clone(),
            pgids: self.pgids.clone(),
            backend: Arc::new(tokio::sync::Mutex::new(SlotBackend::None)),
        });
        Ok((slot, seeds))
    }

    /// Atomically swaps `fresh` into `self.slots`, marks any previous slot decommissioned before
    /// unwinding its orphaned canvases, and seeds `fresh`'s canvases/schedules/cursors.
    fn commit_slot_swap(
        &self,
        fresh: Arc<PluginSlot>,
        seeds: Vec<ResolvedSeedCanvas>,
        reseed_cursor: bool,
    ) -> Option<Arc<PluginSlot>> {
        let plugin_id = fresh.manifest.id.clone();
        if fresh.enabled && !fresh.manifest.hooks.is_empty() {
            self.outbox.follow(&plugin_id, reseed_cursor);
        }

        let mut new_canvases = HashSet::new();
        if fresh.enabled {
            let mut guard = fresh.scope.lock().unwrap_or_else(|p| p.into_inner());
            for seed in &seeds {
                let seeded_id = match self.bridge.canvas_read(&CanvasScope::Host, &plugin_id, &seed.id, true) {
                    Ok(existing) => {
                        let same_title = existing["title"].as_str() == Some(seed.title.as_str());
                        let same_html = existing["html"].as_str() == Some(seed.html.as_str());
                        if same_title && same_html {
                            Some(seed.id.clone())
                        } else {
                            self.bridge
                                .canvas_update(CanvasMutation {
                                    scope: &CanvasScope::Host,
                                    producer: &plugin_id,
                                    id: &seed.id,
                                    title: Some(&seed.title),
                                    html: Some(&seed.html),
                                    patches: &[],
                                    state: None,
                                })
                                .ok()
                                .map(|updated| updated.id)
                        }
                    }
                    Err(_) => self
                        .bridge
                        .canvas_open(CanvasUpsert {
                            scope: &CanvasScope::Host,
                            producer: &plugin_id,
                            id: &seed.id,
                            title: &seed.title,
                            html: &seed.html,
                            state: &seed.state,
                            focus: seed.focus,
                            display: CanvasDisplay::Stage,
                            height: None,
                            mcp_app: None,
                        })
                        .ok()
                        .map(|created| created.id),
                };
                if let Some(id) = seeded_id {
                    new_canvases.insert((CanvasScope::Host, id.clone()));
                    guard.track_canvas(CanvasScope::Host, id);
                }
            }
            let _ = self.triggers.declare(&plugin_id, &fresh.manifest.schedules, now_unix_ms());
        }

        let prev = self.slots.write().unwrap_or_else(|p| p.into_inner()).insert(plugin_id.clone(), fresh.clone());
        if let Some(old) = &prev {
            old.decommissioned.store(true, Ordering::SeqCst);
            let old_canvases = old.scope.lock().unwrap_or_else(|p| p.into_inner()).tracked_canvases();
            for (scope, cid) in old_canvases {
                if !new_canvases.contains(&(scope.clone(), cid.clone())) {
                    let _ = self.bridge.canvas_close(&scope, &plugin_id, &cid);
                }
            }
        }
        if !fresh.enabled {
            let _ = self.bridge.remove_plugin_links(&plugin_id);
            self.quotas.clear_plugin(&plugin_id);
        }
        crate::agent::sync_plugin_tool_policies(&self.tools());
        prev
    }

    fn unwind_removed_slot(&self, slot: &PluginSlot) {
        slot.decommissioned.store(true, Ordering::SeqCst);
        let unwound = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).unwind();
        let mut closed = HashSet::new();
        for (scope, canvas_id) in unwound.canvases {
            if closed.insert((scope.clone(), canvas_id.clone())) {
                let _ = self.bridge.canvas_close(&scope, &slot.manifest.id, &canvas_id);
            }
        }
        for canvas in &slot.manifest.canvases {
            if closed.insert((CanvasScope::Host, canvas.id.clone())) {
                let _ = self.bridge.canvas_close(&CanvasScope::Host, &slot.manifest.id, &canvas.id);
            }
        }
        let _ = self.bridge.remove_plugin_links(&slot.manifest.id);
        self.quotas.clear_plugin(&slot.manifest.id);
        crate::agent::sync_plugin_tool_policies(&self.tools());
    }

    fn schedule_summaries_for(&self, plugin_id: &str) -> Vec<PluginScheduleSummary> {
        let kept = self.triggers.of(plugin_id).unwrap_or_default();
        kept.iter().filter_map(StoredSchedule::summary).collect()
    }

    fn slot_summary(&self, slot: &PluginSlot) -> PluginSummary {
        let schedules = if slot.enabled { self.schedule_summaries_for(&slot.manifest.id) } else { Vec::new() };
        let source = self.resolved_source(slot).to_info();
        let (installed_hash, secret_versions, local_enabled_override, update) = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            match st.record(&slot.manifest.id) {
                Some(r) => (
                    r.installed_hash.clone(),
                    r.secrets.iter().map(|(k, s)| (k.clone(), s.local_secret_version)).collect(),
                    r.local_enabled_override,
                    r.update.as_ref().map(CachedUpdateCheck::to_status),
                ),
                None => (String::new(), BTreeMap::new(), None, None),
            }
        };
        slot.summary(schedules, source, installed_hash, &secret_versions, local_enabled_override, update)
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
                    && !s.decommissioned.load(Ordering::SeqCst)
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
                    && !s.decommissioned.load(Ordering::SeqCst)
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

    pub(crate) fn built_in_catalog(&self) -> Vec<BuiltInPlugin> {
        builtin::catalog()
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

    pub(crate) fn has_skills(&self) -> bool {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .any(|slot| slot.enabled && !slot.manifest.resolved_skills.is_empty())
    }

    pub(crate) fn skill_index_prompt(&self) -> Option<String> {
        let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
        let mut entries: Vec<(&str, &skills::ResolvedSkill)> = guard
            .values()
            .filter(|slot| slot.enabled)
            .flat_map(|slot| slot.manifest.resolved_skills.iter().map(move |skill| (slot.manifest.id.as_str(), skill)))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.name.cmp(&b.1.name)));
        format_skill_index(&entries)
    }

    pub(crate) fn read_skill(&self, plugin: &str, skill: &str, path: Option<&str>) -> Result<String> {
        let plugin_id = plugin.trim();
        let skill_name = skill.trim();
        let slot = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(plugin_id)
            .cloned()
            .with_context(|| format!("Unknown plugin `{plugin_id}`."))?;
        if !slot.enabled {
            bail!("Plugin `{plugin_id}` is disabled.");
        }
        let resolved = slot
            .manifest
            .resolved_skills
            .iter()
            .find(|s| s.name == skill_name)
            .with_context(|| format!("Plugin `{plugin_id}` has no skill `{skill_name}`."))?;
        read_plugin_skill_file(&slot.manifest.id, &slot.dir, resolved, path)
    }

    pub(crate) fn tool_policy_detail(&self, mcp_name: &str) -> Option<PluginToolSpec> {
        let (plugin_id, tool_name) = icebow_proto::decode_plugin_tool_name(mcp_name)?;
        let slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(plugin_id)?.clone();
        if !slot.enabled {
            return None;
        }
        let registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool_name).cloned();
        // A plugin registers its tools once it runs, which the call being judged may make it do.
        registered.or_else(|| slot.manifest.declared_tool_specs().into_iter().find(|spec| spec.name == tool_name))
    }

    #[cfg(test)]
    pub(crate) fn tool_policy(&self, mcp_name: &str) -> Option<(bool, bool)> {
        let spec = self.tool_policy_detail(mcp_name)?;
        Some((spec.auto_allow, spec.read_only))
    }

    pub(crate) async fn add_from_dir(&self, source: &Path) -> Result<PluginSummary> {
        let recorded_path = std::fs::canonicalize(source).unwrap_or_else(|_| source.to_path_buf());
        self.install_from_dir_with_source(source, PluginSource::LocalDir { path: recorded_path }, false).await
    }

    async fn install_from_dir_with_source(
        &self,
        source: &Path,
        install_source: PluginSource,
        preserve_enabled: bool,
    ) -> Result<PluginSummary> {
        let prelim = PluginManifest::load(source)?;
        let target_enabled = if preserve_enabled {
            self.state.lock().unwrap_or_else(|p| p.into_inner()).is_enabled(&prelim.id)
        } else {
            true
        };
        self.install_from_dir_inner(source, install_source, target_enabled, None, true).await
    }

    pub(in crate::host::plugins) async fn install_from_dir_inner(
        &self,
        source: &Path,
        install_source: PluginSource,
        target_enabled: bool,
        expected_id: Option<&str>,
        record_sync: bool,
    ) -> Result<PluginSummary> {
        let prelim = PluginManifest::load(source)?;
        let plugin_id = prelim.id.clone();
        if let Some(want_id) = expected_id
            && plugin_id != want_id
        {
            bail!("Plugin manifest id `{plugin_id}` does not match expected `{want_id}`.");
        }
        let lock = self.lifecycle_lock(&plugin_id);
        let _guard = lock.lock().await;

        std::fs::create_dir_all(&self.plugins_root)
            .with_context(|| format!("could not create {}", self.plugins_root.display()))?;
        let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = self.plugins_root.join(format!(".installing-{plugin_id}-{}-{seq}", std::process::id()));
        let backup = self.plugins_root.join(format!(".backup-{plugin_id}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_dir_all(&backup);

        // Copy and validate inside staging BEFORE touching any existing installation.
        if let Err(why) = copy_plugin_source_to_staging(source, &staging) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(why);
        }
        if let Err(why) = self.prepare_slot(&staging, target_enabled) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(why);
        }
        let installed_hash = match hash_plugin_dir(&staging) {
            Ok(h) => h,
            Err(why) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(why);
            }
        };

        // Stop any running process on the existing slot before touching `dst`, holding its backend
        // lock across the swap so Windows releases directory handles and no concurrent call respawns
        // a child into `dst` mid-rename.
        let existing_slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(&plugin_id).cloned();
        let existing_backend = match &existing_slot {
            Some(old) => Some(old.stop_and_hold_backend().await),
            None => None,
        };

        let dst = self.plugins_root.join(&plugin_id);
        let had_existing = dst.exists();
        if had_existing {
            std::fs::rename(&dst, &backup).with_context(|| format!("could not back up existing {}", dst.display()))?;
        }
        if let Err(why) = std::fs::rename(&staging, &dst) {
            let _ = std::fs::remove_dir_all(&staging);
            if had_existing {
                let _ = std::fs::rename(&backup, &dst);
            }
            return Err(why).with_context(|| format!("could not move plugin into {}", dst.display()));
        }

        let prepared = match self.prepare_slot(&dst, target_enabled) {
            Ok(ok) => ok,
            Err(why) => {
                let _ = std::fs::remove_dir_all(&dst);
                if had_existing {
                    let _ = std::fs::rename(&backup, &dst);
                }
                return Err(why);
            }
        };
        let _ = std::fs::remove_dir_all(&backup);

        let is_portable = install_source.is_portable();
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if install_source == PluginSource::BuiltIn {
                st.undismiss_builtin(&plugin_id);
            }
            st.upsert_install(&plugin_id, target_enabled, install_source.clone(), installed_hash.clone());
            if record_sync && is_portable {
                Self::record_local_install_in(
                    &mut st,
                    &plugin_id,
                    &prepared.0.manifest.name,
                    &install_source,
                    &installed_hash,
                    &prepared.0.manifest.platforms,
                    !prepared.0.manifest.schedules.is_empty(),
                    own_host_id.as_deref(),
                    target_enabled,
                    &dst,
                );
            }
            st.save(&self.plugins_root)?;
        }
        self.clear_sync_state(&plugin_id);
        self.staged_updates.lock().unwrap_or_else(|p| p.into_inner()).remove(&plugin_id);

        let (slot, seeds) = prepared;
        let prev = self.commit_slot_swap(slot.clone(), seeds, false);
        drop(existing_backend);
        if let Some(old) = prev {
            old.stop_process().await;
        }
        if target_enabled && let Err(why) = slot.ensure_warm(&self.icebow_home, &self.bridge, &self.triggers).await {
            slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
        }
        self.outbox.nudge();
        self.triggers.nudge();
        Ok(self.slot_summary(&slot))
    }

    pub(crate) async fn install_built_in(&self, id: &str) -> Result<PluginSummary> {
        self.install_built_in_inner(id, true, true).await
    }

    pub(super) async fn install_built_in_inner(
        &self,
        id: &str,
        target_enabled: bool,
        record_sync: bool,
    ) -> Result<PluginSummary> {
        let trimmed = id.trim();
        if !valid_plugin_id(trimmed) {
            bail!("Invalid plugin id `{trimmed}`.");
        }
        std::fs::create_dir_all(&self.plugins_root)?;
        let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = self.plugins_root.join(format!(".builtin-stage-{trimmed}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        if let Err(why) = builtin::stage(trimmed, &staging) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(why);
        }
        let res = self.install_from_dir_inner(&staging, PluginSource::BuiltIn, target_enabled, Some(trimmed), record_sync).await;
        let _ = std::fs::remove_dir_all(&staging);
        res
    }

    pub(crate) async fn remove(&self, id: &str) -> Result<bool> {
        self.remove_inner(id, true).await
    }

    pub(super) async fn remove_inner(&self, id: &str, record_sync: bool) -> Result<bool> {
        let id = id.trim();
        if !valid_plugin_id(id) {
            bail!("Invalid plugin id `{id}`.");
        }
        let lock = self.lifecycle_lock(id);
        let _guard = lock.lock().await;

        self.staged_updates.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
        let removed_slot = self.slots.write().unwrap_or_else(|p| p.into_inner()).remove(id);
        let Some(slot) = removed_slot else {
            return Ok(false);
        };
        let resolved = self.resolved_source(&slot);
        let was_sync_owned = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            sync::is_sync_owned(&resolved, st.record(id))
        };
        self.unwind_removed_slot(&slot);
        slot.stop_process().await;
        self.secrets.forget_plugin(id);
        self.outbox.forget(id);
        self.triggers.forget(id);
        if slot.dir.exists() {
            let _ = std::fs::remove_dir_all(&slot.dir);
        }
        let data_dir = self.data_root.join(id);
        if data_dir.exists() {
            let _ = std::fs::remove_dir_all(&data_dir);
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.forget(id, builtin::is_built_in(id));
        if record_sync && was_sync_owned {
            Self::record_local_remove_in(&mut st, id);
        }
        let _ = st.save(&self.plugins_root);
        drop(st);
        self.clear_sync_state(id);
        Ok(true)
    }

    pub(crate) async fn reload(&self, id: &str) -> Result<PluginSummary> {
        let id = id.trim();
        let lock = self.lifecycle_lock(id);
        let _guard = lock.lock().await;

        let cur = self.get_slot(id)?;
        let (fresh, seeds) = self.prepare_slot(&cur.dir, cur.enabled)?;
        let prev = self.commit_slot_swap(fresh.clone(), seeds, false);
        if let Some(old) = prev {
            old.stop_process().await;
        }
        if fresh.enabled {
            fresh.ensure_warm(&self.icebow_home, &self.bridge, &self.triggers).await?;
        }
        self.outbox.nudge();
        self.triggers.nudge();
        Ok(self.slot_summary(&fresh))
    }

    #[cfg(test)]
    pub(crate) async fn set_enabled(&self, id: &str, enabled: bool) -> Result<PluginSummary> {
        self.set_enabled_with_scope(id, enabled, false).await
    }

    pub(crate) async fn set_enabled_with_scope(
        &self,
        id: &str,
        enabled: bool,
        local_only: bool,
    ) -> Result<PluginSummary> {
        self.set_enabled_inner_scoped(id, enabled, !local_only, local_only).await
    }

    pub(super) async fn set_enabled_inner(&self, id: &str, enabled: bool, record_sync: bool) -> Result<PluginSummary> {
        self.set_enabled_inner_scoped(id, enabled, record_sync, false).await
    }

    async fn set_enabled_inner_scoped(
        &self,
        id: &str,
        enabled: bool,
        record_sync: bool,
        local_only: bool,
    ) -> Result<PluginSummary> {
        let id = id.trim();
        let lock = self.lifecycle_lock(id);
        let _guard = lock.lock().await;

        let cur = self.get_slot(id)?;
        let was_disabled = !cur.enabled;
        let source = self.resolved_source(&cur);
        let own_host_id = self.own_host_id();
        let (fresh, seeds) = self.prepare_slot(&cur.dir, enabled)?;
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.set_enabled(&cur.manifest.id, enabled);
            if local_only {
                let desired_enabled = st.synced_desired.get(&cur.manifest.id).filter(|p| !p.deleted).map(|p| p.enabled);
                st.record_mut(&cur.manifest.id).local_enabled_override =
                    if desired_enabled == Some(enabled) { None } else { Some(enabled) };
            } else if record_sync {
                st.record_mut(&cur.manifest.id).local_enabled_override = None;
                if sync::is_sync_owned(&source, st.record(&cur.manifest.id)) {
                    Self::record_local_enabled_in(
                        &mut st,
                        &cur.manifest.id,
                        &cur.manifest.name,
                        &source,
                        &cur.dir,
                        &cur.manifest.platforms,
                        !cur.manifest.schedules.is_empty(),
                        own_host_id.as_deref(),
                        enabled,
                    );
                }
            }
            st.save(&self.plugins_root)?;
        }
        let prev = self.commit_slot_swap(fresh.clone(), seeds, was_disabled && enabled);
        if let Some(old) = prev {
            old.stop_process().await;
        }
        if enabled {
            if let Err(why) = fresh.ensure_warm(&self.icebow_home, &self.bridge, &self.triggers).await {
                fresh.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
            }
            self.outbox.nudge();
            self.triggers.nudge();
        }
        Ok(self.slot_summary(&fresh))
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
        slot.storage.set_config_value(&slot.manifest.config, key, value.clone())?;
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            match synced_ts {
                Some(ts) => {
                    let rec = st.record_mut(&slot.manifest.id);
                    rec.config_updated_ms.insert(key.trim().to_owned(), ts);
                }
                None if sync::is_sync_owned(&source, st.record(&slot.manifest.id)) => {
                    Self::record_local_config_in(
                        &mut st,
                        &slot.manifest.id,
                        &slot.manifest.name,
                        &source,
                        &slot.dir,
                        &slot.manifest.platforms,
                        !slot.manifest.schedules.is_empty(),
                        own_host_id.as_deref(),
                        slot.enabled,
                        key.trim(),
                        value,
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
        let source = self.resolved_source(&slot);
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if sync::is_sync_owned(&source, st.record(&slot.manifest.id)) {
                Self::record_local_secret_in(
                    &mut st,
                    &slot.manifest.id,
                    &slot.manifest.name,
                    &source,
                    &slot.dir,
                    &slot.manifest.platforms,
                    !slot.manifest.schedules.is_empty(),
                    own_host_id.as_deref(),
                    slot.enabled,
                    key,
                    value.is_some(),
                );
                let _ = st.save(&self.plugins_root);
            }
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
        Ok(self.slot_summary(&slot))
    }

    /// Persists the `origin_plugin` (or `None` for human/non-plugin turns) when a session turn begins.
    pub(crate) fn set_session_turn_origin(&self, session: &SessionId, origin_plugin: Option<&str>) {
        let normalized = origin_plugin.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let _ = self.bridge.set_session_origin(session, normalized.as_deref());
        self.session_origins.lock().unwrap_or_else(|p| p.into_inner()).insert(session.clone(), normalized);
    }

    /// Returns the `origin_plugin` of the most recent turn in `session` (loading from SQLite on miss).
    pub(crate) fn last_session_origin(&self, session: &SessionId) -> Option<String> {
        {
            let guard = self.session_origins.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cached) = guard.get(session) {
                return cached.clone();
            }
        }
        let loaded = self.bridge.session_origin(session).ok().flatten();
        self.session_origins.lock().unwrap_or_else(|p| p.into_inner()).insert(session.clone(), loaded.clone());
        loaded
    }

    fn find_source_slot(&self, prefix_lc: &str) -> Option<Arc<PluginSlot>> {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .find(|s| {
                s.enabled
                    && s.manifest.tier == PluginTier::Subprocess
                    && s.manifest.sources.iter().any(|src| src.prefix == prefix_lc)
            })
            .cloned()
    }

    fn parse_source_items(plugin_id: &str, prefix: &str, val: &Value) -> Vec<PluginSourceItem> {
        let mut out = Vec::new();
        if let Some(arr) = val["items"].as_array().or_else(|| val.as_array()) {
            for raw in arr.iter().take(20) {
                let Some(id) = raw["id"].as_str().map(str::trim).filter(|s| valid_source_item_id(s)) else {
                    continue;
                };
                let Some(title) = raw["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                out.push(PluginSourceItem {
                    plugin: plugin_id.to_owned(),
                    prefix: prefix.to_owned(),
                    id: id.to_owned(),
                    title: title.chars().take(200).collect(),
                    subtitle: raw["subtitle"].as_str().unwrap_or_default().trim().chars().take(200).collect(),
                    url: raw["url"].as_str().unwrap_or_default().trim().chars().take(512).collect(),
                });
            }
        }
        out
    }

    /// Non-throwing, non-breaker-tripping autocomplete query used by `Call::QueryPluginSource` so
    /// fast composer typing never raises `Refused` toasts or trips the plugin's circuit breaker.
    pub(crate) async fn query_source_autocomplete(
        &self,
        prefix: &str,
        query: &str,
        session: Option<&SessionId>,
    ) -> Vec<PluginSourceItem> {
        let prefix = prefix.trim().to_ascii_lowercase();
        let Some(slot) = self.find_source_slot(&prefix) else {
            return Vec::new();
        };
        if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
            return Vec::new();
        }
        let fut = async {
            let proc = slot.ensure_process(&self.icebow_home, &self.bridge, &self.triggers).await?;
            proc.request(
                "plugin.source_query",
                json!({
                    "prefix": prefix,
                    "query": query,
                    "session": session.map(|s| s.0.as_str()),
                }),
                AUTOCOMPLETE_TIMEOUT,
            )
            .await
        };
        match tokio::time::timeout(AUTOCOMPLETE_TIMEOUT, fut).await {
            Ok(Ok(val)) => Self::parse_source_items(&slot.manifest.id, &prefix, &val),
            _ => Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) async fn query_source(
        &self,
        prefix: &str,
        query: &str,
        session: Option<&SessionId>,
    ) -> Result<Vec<PluginSourceItem>> {
        let prefix = prefix.trim().to_ascii_lowercase();
        let Some(slot) = self.find_source_slot(&prefix) else {
            return Ok(Vec::new());
        };
        let val = slot
            .call_subprocess_bounded(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.source_query",
                json!({
                    "prefix": prefix,
                    "query": query,
                    "session": session.map(|s| s.0.as_str()),
                }),
                HOOK_TIMEOUT,
            )
            .await?;
        Ok(Self::parse_source_items(&slot.manifest.id, &prefix, &val))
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
        slot.call_subprocess_bounded(
            &self.icebow_home,
            &self.bridge,
            &self.triggers,
            "plugin.card_action",
            json!({
                "session": session.0,
                "card_id": card_id,
                "action_id": action_id,
                "payload": payload,
            }),
            CALL_TIMEOUT,
        )
        .await
    }

    /// Expands a leading `/spell` command, resolves up to 5 `@<prefix>:<id>` context chips, and
    /// runs `session.turn.before` interceptors under a hard overall deadline so a hung plugin can
    /// never stall `Sessions::attend`.
    pub(crate) async fn prepare_turn_prompt(
        &self,
        session: &SessionId,
        turn: u64,
        text: String,
        folders: &[PathBuf],
        origin_plugin: Option<&str>,
    ) -> String {
        let fallback = text.clone();
        let fut = async {
            let expanded = self.expand_leading_spell(session, text).await;
            let mut patch = self.resolve_source_mentions(session, &expanded).await;
            let intercept_patch = self.intercept_turn_before(session, turn, &expanded, folders, origin_plugin).await;
            patch.blocks.extend(intercept_patch.blocks);
            patch.apply_to_prompt(expanded)
        };
        tokio::time::timeout(PREPARE_TURN_DEADLINE, fut).await.unwrap_or(fallback)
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
        if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
            return text;
        }
        match slot
            .call_subprocess_bounded(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.command",
                json!({ "command": cmd_name, "args": args, "session": session.0 }),
                TURN_INTERCEPT_TIMEOUT,
            )
            .await
        {
            Ok(res) => res["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()).map_or(text, str::to_owned),
            Err(_) => text,
        }
    }

    async fn resolve_source_mentions(&self, session: &SessionId, text: &str) -> TurnInterceptPatch {
        let mut out = TurnInterceptPatch::default();
        let prefix_map: BTreeMap<String, Arc<PluginSlot>> = {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            let mut map = BTreeMap::new();
            for slot in guard.values().filter(|s| s.enabled && s.manifest.tier == PluginTier::Subprocess) {
                for src in &slot.manifest.sources {
                    map.entry(src.prefix.clone()).or_insert_with(|| slot.clone());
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
            if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
                continue;
            }
            let Ok(val) = slot
                .call_subprocess_bounded(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "plugin.source_resolve",
                    json!({ "prefix": prefix, "id": item_id, "session": session.0 }),
                    TURN_INTERCEPT_TIMEOUT,
                )
                .await
            else {
                continue;
            };
            out.merge_response(&slot.manifest.id, &val);
            let link_obj = val.get("link").filter(|v| v.is_object()).unwrap_or(&val);
            let raw_title = link_obj["title"].as_str().unwrap_or(&item_id);
            let raw_kind = link_obj["kind_label"].as_str().unwrap_or(&prefix);
            let raw_url = link_obj["url"].as_str().unwrap_or_default();
            let raw_canvas = link_obj["canvas"].as_str().unwrap_or_default();
            if let Ok(link) =
                sanitize_plugin_link(&slot.manifest.id, &item_id, raw_title, raw_kind, raw_url, raw_canvas)
                && (!link.url.is_empty() || !link.canvas.is_empty())
            {
                let _ = self.bridge.session_link_item(session, &link);
            }
        }
        out
    }

    pub(crate) fn is_built_in_update(&self, id: &str) -> bool {
        let id = id.trim();
        if let Some(staged) = self.staged_updates.lock().unwrap_or_else(|p| p.into_inner()).get(id) {
            return staged.source == PluginSource::BuiltIn;
        }
        self.get_slot(id).is_ok_and(|slot| self.resolved_source(&slot) == PluginSource::BuiltIn)
    }

    fn resolved_folders_for(&self, session: Option<&SessionId>) -> Vec<String> {
        if let Some(sid) = session {
            let folders = self.bridge.session_folders(sid);
            if !folders.is_empty() {
                return folders.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
            }
        }
        let bare_worktrees = self.icebow_home.join("worktrees");
        let canon_bare = std::fs::canonicalize(&bare_worktrees).unwrap_or_else(|_| bare_worktrees.clone());
        self.bridge
            .workspace_roots()
            .into_iter()
            .filter(|p| {
                if *p == bare_worktrees {
                    return false;
                }
                std::fs::canonicalize(p).map_or(true, |c| c != canon_bare)
            })
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    fn resolved_projects_for(&self, session: Option<&SessionId>) -> Vec<Value> {
        match session {
            Some(sid) => self.bridge.session_projects(sid),
            None => Vec::new(),
        }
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
        if slot.manifest.tier == PluginTier::Mcp {
            return self.call_mcp_app_host_method(&slot, method, params).await;
        }
        let folders_str = self.resolved_folders_for(session);
        let projects = self.resolved_projects_for(session);
        let all_projects = self.bridge.all_projects();
        slot.call_subprocess_bounded(
            &self.icebow_home,
            &self.bridge,
            &self.triggers,
            "plugin.call",
            json!({
                "method": method,
                "params": params,
                "session": session.map(|s| s.0.as_str()),
                "canvas": canvas,
                "folders": folders_str,
                "projects": projects,
                "all_projects": all_projects,
            }),
            CALL_TIMEOUT,
        )
        .await
    }

    async fn call_mcp_app_host_method(&self, slot: &Arc<PluginSlot>, method: &str, params: Value) -> Result<Value> {
        let id = slot.manifest.id.as_str();
        let Some(guard) = CallGuard::acquire(&slot.scope) else {
            bail!("Plugin `{id}` circuit breaker is open after repeated transport errors.");
        };
        let started = Instant::now();
        let fut = async {
            let mcp = slot.ensure_mcp_process(&self.icebow_home, &self.bridge, &self.triggers).await?;
            match method {
                "tools/call" => {
                    let raw_name = params["name"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| RpcCallError::App("`tools/call` requires a non-empty `name`.".into()))?;
                    let wire_name = mcp.resolve_app_tool(raw_name).ok_or_else(|| {
                        RpcCallError::App(format!("MCP plugin `{id}` does not allow app tool `{raw_name}`."))
                    })?;
                    let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    mcp.call_tool_raw(&wire_name, arguments, CALL_TIMEOUT).await
                }
                "resources/read" => {
                    let uri = params["uri"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| RpcCallError::App("`resources/read` requires a non-empty `uri`.".into()))?;
                    mcp.read_resource_raw(uri, CALL_TIMEOUT).await
                }
                other => Err(RpcCallError::App(format!("Unsupported MCP App method `{other}`."))),
            }
        };
        match tokio::time::timeout(CALL_TIMEOUT, fut).await {
            Ok(Ok(res)) => {
                guard.finish_ok(started.elapsed().as_millis() as u64);
                Ok(res)
            }
            Ok(Err(rpc_err)) => {
                let msg = rpc_err.to_string();
                guard.finish_err(started.elapsed().as_millis() as u64, &rpc_err);
                Err(anyhow!("{msg}"))
            }
            Err(_) => {
                let err = RpcCallError::Transport(format!(
                    "MCP plugin `{id}` timed out after {}ms on `{method}`.",
                    CALL_TIMEOUT.as_millis()
                ));
                let msg = err.to_string();
                guard.finish_err(started.elapsed().as_millis() as u64, &err);
                Err(anyhow!("{msg}"))
            }
        }
    }

    pub(crate) async fn call_tool(&self, session: &SessionId, id: &str, tool: &str, arguments: Value) -> Result<Value> {
        let slot = self.get_slot(id)?;
        if slot.manifest.tier == PluginTier::Mcp {
            let Some(guard) = CallGuard::acquire(&slot.scope) else {
                bail!("Plugin `{id}` circuit breaker is open after repeated transport errors.");
            };
            let started = Instant::now();
            let call_args = arguments.clone();
            let fut = async {
                if slot.manifest.runtime.transport == McpTransport::StreamableHttp {
                    let mcp = slot.ensure_mcp_http(&self.bridge, &self.triggers).await?;
                    let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
                    if !is_registered {
                        return Err(RpcCallError::App(format!(
                            "MCP plugin `{id}` does not expose a tool named `{tool}`."
                        )));
                    }
                    let res = mcp.call_tool(tool, call_args, CALL_TIMEOUT).await?;
                    Ok((None, res))
                } else {
                    let mcp = slot.ensure_mcp_process(&self.icebow_home, &self.bridge, &self.triggers).await?;
                    let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
                    if !is_registered {
                        return Err(RpcCallError::App(format!(
                            "MCP plugin `{id}` does not expose a tool named `{tool}`."
                        )));
                    }
                    let res = mcp.call_tool(tool, call_args, CALL_TIMEOUT).await?;
                    Ok((Some(mcp), res))
                }
            };
            return match tokio::time::timeout(CALL_TIMEOUT, fut).await {
                Ok(Ok((mcp_opt, res))) => {
                    guard.finish_ok(started.elapsed().as_millis() as u64);
                    if let Some(mcp) = mcp_opt {
                        self.maybe_open_mcp_app_canvas(&slot, &mcp, session, tool, &arguments, &res).await;
                    }
                    Ok(res)
                }
                Ok(Err(rpc_err)) => {
                    let msg = rpc_err.to_string();
                    guard.finish_err(started.elapsed().as_millis() as u64, &rpc_err);
                    Err(anyhow!("{msg}"))
                }
                Err(_) => {
                    let err = RpcCallError::Transport(format!(
                        "MCP plugin `{id}` timed out after {}ms on `{tool}`.",
                        CALL_TIMEOUT.as_millis()
                    ));
                    let msg = err.to_string();
                    guard.finish_err(started.elapsed().as_millis() as u64, &err);
                    Err(anyhow!("{msg}"))
                }
            };
        }
        let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
        if !is_registered {
            bail!("Plugin `{id}` does not expose a tool named `{tool}`.");
        }
        let folders_str = self.resolved_folders_for(Some(session));
        let projects = self.resolved_projects_for(Some(session));
        slot.call_subprocess_bounded(
            &self.icebow_home,
            &self.bridge,
            &self.triggers,
            "plugin.tool_call",
            json!({
                "tool": tool,
                "arguments": arguments,
                "session": session.0,
                "folders": folders_str,
                "projects": projects,
            }),
            CALL_TIMEOUT,
        )
        .await
    }

    async fn maybe_open_mcp_app_canvas(
        &self,
        slot: &Arc<PluginSlot>,
        mcp: &Arc<McpBridgeProcess>,
        session: &SessionId,
        tool: &str,
        arguments: &Value,
        wrapped_res: &Value,
    ) {
        let raw_result = wrapped_res.get("raw").unwrap_or(wrapped_res);
        let declared_ui = mcp.tool_ui(tool);
        let resolved = if let Some(embedded) = mcp_bridge::extract_embedded_ui_resource(raw_result) {
            Some(embedded)
        } else {
            let uri = mcp_bridge::extract_meta_resource_uri(raw_result)
                .or_else(|| declared_ui.as_ref().map(|u| u.resource_uri.clone()));
            if let Some(uri) = uri {
                match mcp.read_resource_raw(&uri, CALL_TIMEOUT).await {
                    Ok(fetched) => mcp_bridge::parse_mcp_app_resource(&uri, &fetched).map(|parsed| (uri, parsed)),
                    Err(why) => {
                        crate::host_log!("mcp-app {}: failed reading UI resource `{uri}`: {why}", slot.manifest.id);
                        None
                    }
                }
            } else {
                None
            }
        };
        let Some((resource_uri, resource)) = resolved else {
            return;
        };
        if resource.html.len() > MAX_CANVAS_HTML {
            crate::host_log!(
                "mcp-app {}: skipping UI resource `{resource_uri}` ({} bytes exceeds {} KB limit)",
                slot.manifest.id,
                resource.html.len(),
                MAX_CANVAS_HTML / 1024
            );
            return;
        }
        let wire_name = declared_ui.as_ref().map(|u| u.wire_name.clone()).unwrap_or_else(|| mcp.wire_tool_name(tool));
        let fallback_title =
            declared_ui.as_ref().map(|u| u.title.as_str()).filter(|s| !s.is_empty()).unwrap_or(wire_name.as_str());
        let title = mcp_bridge::extract_mcp_app_title(raw_result, arguments, fallback_title);
        let app_name = mcp.server_name().unwrap_or_else(|| slot.manifest.name.clone());
        let view_url = mcp_bridge::extract_view_url(raw_result);
        let (tool_input, tool_result) = bound_mcp_app_payload(arguments.clone(), raw_result.clone());
        let mcp_app = CanvasMcpApp {
            app_name,
            resource_uri,
            tool_name: wire_name,
            tool_input,
            tool_result,
            csp: resource.csp,
            view_url,
            prefers_border: resource.prefers_border,
        };
        let canvas_id = next_mcp_app_canvas_id(tool);
        let scope = CanvasScope::session(session.clone());
        match self.bridge.canvas_open(CanvasUpsert {
            scope: &scope,
            producer: &slot.manifest.id,
            id: &canvas_id,
            title: &title,
            html: &resource.html,
            state: &json!({}),
            focus: CanvasFocus::Passive,
            display: CanvasDisplay::Inline,
            height: None,
            mcp_app: Some(&mcp_app),
        }) {
            Ok(opened) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).track_canvas(scope, opened.id);
            }
            Err(why) => {
                crate::host_log!("mcp-app {}: could not open inline canvas `{canvas_id}`: {why:#}", slot.manifest.id);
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
        let home = self.icebow_home.clone();
        let bridge = self.bridge.clone();
        let triggers = self.triggers.clone();
        tokio::spawn(async move {
            let session = scope.session_id().map(|s| s.0.clone());
            let _ = slot
                .call_subprocess_bounded(
                    &home,
                    &bridge,
                    &triggers,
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

    /// Persists a post-hook event to `state.sqlite`'s `plugin_outbox` (enriching session-scoped
    /// events with `origin_plugin` when unset) and wakes the outbox drainer.
    pub(crate) fn emit_hook(&self, event: &str, session: Option<&SessionId>, mut payload: Value) {
        if let Some(s) = session
            && payload.is_object()
            && payload.get("origin_plugin").is_none_or(Value::is_null)
            && let Some(origin) = self.last_session_origin(s)
        {
            payload["origin_plugin"] = Value::String(origin);
        }
        let active_hook_plugins: Vec<String> =
            self.hook_subscribed_slots().into_iter().map(|s| s.manifest.id.clone()).collect();
        let _ = self.outbox.add(event, session, &payload, &active_hook_plugins);
    }

    pub(super) async fn drain_outbox_once(&self) {
        for slot in self.hook_subscribed_slots() {
            let home = &self.icebow_home;
            let bridge = &self.bridge;
            let triggers = &self.triggers;
            self.outbox
                .drain(&slot.manifest.id, &slot.decommissioned, &slot.scope, |rpc_payload| {
                    let slot = slot.clone();
                    async move {
                        let fut = async {
                            let proc = slot.ensure_process(home, bridge, triggers).await?;
                            proc.request("plugin.hook", rpc_payload, HOOK_TIMEOUT).await.map(|_| ())
                        };
                        match tokio::time::timeout(HOOK_TIMEOUT, fut).await {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(why)) => Err(anyhow!("{why}")),
                            Err(_) => bail!("plugin `{}` hook timed out", slot.manifest.id),
                        }
                    }
                })
                .await;
        }
    }

    /// Executes any due durable schedules from `plugin_schedules` (`every_secs` or `cron`).
    pub(crate) async fn tick_due_schedules_once(&self) {
        let now = now_unix_ms();
        let Ok(due) = self.triggers.due(now) else { return };
        if due.is_empty() {
            return;
        }
        let mut changed_any = false;
        for row in due {
            let Some(spec) = &row.spec else {
                let _ = self.triggers.cancel(&row.plugin, &row.id);
                continue;
            };
            let next_ms = spec.compute_next_ms(now).unwrap_or_else(|| now.saturating_add(60_000));
            let Ok(slot) = self.get_slot(&row.plugin) else {
                let _ = self.triggers.cancel(&row.plugin, &row.id);
                continue;
            };
            if !slot.enabled || slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
                self.triggers.ran(&row, row.last_run_ms, next_ms, "paused");
                continue;
            }
            if !self.owns_schedules(&row.plugin) {
                self.triggers.ran(&row, row.last_run_ms, next_ms, "owned by another host");
                continue;
            }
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
                PluginTier::Subprocess => slot
                    .call_subprocess_bounded(
                        &self.icebow_home,
                        &self.bridge,
                        &self.triggers,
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
                PluginTier::Mcp | PluginTier::Unknown => Ok("skipped".to_owned()),
            };
            let status = match outcome {
                Ok(msg) => msg,
                Err(why) => format!("error: {why:#}"),
            };
            self.triggers.ran(&row, now, next_ms, &status);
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
                    &self.icebow_home,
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
                    &self.icebow_home,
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
                    &self.icebow_home,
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
        origin_plugin: Option<&str>,
    ) -> TurnInterceptPatch {
        let mut out = TurnInterceptPatch::default();
        let slots = self.interceptor_slots("session.turn.before");
        if slots.is_empty() {
            return out;
        }
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let projects = self.bridge.session_projects(session);
        let payload = json!({
            "session": session.0,
            "turn": turn,
            "text": text,
            "folders": folders_str,
            "projects": projects,
            "origin_plugin": origin_plugin,
        });
        for slot in slots {
            if origin_plugin == Some(slot.manifest.id.as_str()) {
                continue;
            }
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.icebow_home,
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

    pub(crate) async fn intercept_compact_before(
        &self,
        session: &SessionId,
        mode: icebow_proto::CompactMode,
        instructions: Option<&str>,
        used_tokens: Option<u64>,
        context_window: Option<u64>,
        folders: &[PathBuf],
    ) -> CompactInterceptPatch {
        let mut out = CompactInterceptPatch::default();
        let slots = self.interceptor_slots("session.compact.before");
        if slots.is_empty() {
            return out;
        }
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let projects = self.bridge.session_projects(session);
        let payload = json!({
            "session": session.0,
            "mode": mode,
            "instructions": instructions,
            "used_tokens": used_tokens,
            "context_window": context_window,
            "folders": folders_str,
            "projects": projects,
        });
        for slot in slots {
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "session.compact.before",
                    &payload,
                    COMPACT_INTERCEPT_TIMEOUT,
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
        let mut strict_failed = false;
        let mut allow_reason: Option<String> = None;
        for slot in slots {
            match slot
                .run_intercept(
                    &self.icebow_home,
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
                    // `Ask` means "no opinion / abstain", allowing another classifier plugin to decide.
                    PluginVerdict::Ask => {}
                    PluginVerdict::Allow(reason) => {
                        if allow_reason.is_none() {
                            allow_reason = Some(reason);
                        }
                    }
                },
                Ok(None) | Err(_) => {
                    if slot.manifest.strict {
                        strict_failed = true;
                    }
                }
            }
        }
        if strict_failed {
            Some(PluginVerdict::Ask)
        } else {
            Some(allow_reason.map(PluginVerdict::Allow).unwrap_or(PluginVerdict::Ask))
        }
    }

    /// Gracefully stops background loops and terminates every plugin subprocess group concurrently.
    pub(crate) async fn shutdown(&self) {
        self.update_stop.store(true, Ordering::SeqCst);
        self.sync_notify.notify_waiters();
        self.outbox.stop();
        self.triggers.stop();
        self.staged_updates.lock().unwrap_or_else(|p| p.into_inner()).clear();
        let slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        let mut stopping = tokio::task::JoinSet::new();
        for slot in slots {
            stopping.spawn(async move {
                slot.stop_process().await;
            });
        }
        let _ =
            tokio::time::timeout(Duration::from_secs(2), async move { while stopping.join_next().await.is_some() {} })
                .await;
    }
}

static MCP_APP_CANVAS_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_mcp_app_canvas_id(tool: &str) -> String {
    let seq = MCP_APP_CANVAS_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = now_unix_ms() % 1_000_000;
    let clean: String = tool
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                c
            } else if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(36)
        .collect();
    let suffix = format!("-{ts}-{seq}");
    let stem = clean.trim_matches(['-', '_']);
    let candidate = if stem.is_empty() { format!("app{suffix}") } else { format!("app-{stem}{suffix}") };
    if valid_canvas_slug(&candidate) { candidate } else { format!("app-{ts}-{seq}") }
}

fn bound_mcp_app_payload(mut input: Value, mut result: Value) -> (Value, Value) {
    let total_len = |a: &Value, b: &Value| -> usize {
        serde_json::to_string(a).map_or(0, |s| s.len()) + serde_json::to_string(b).map_or(0, |s| s.len())
    };
    if total_len(&input, &result) <= MAX_CANVAS_MCP_PAYLOAD {
        return (input, result);
    }
    // First strip inline HTML/blob resource items from `result.content` since the HTML is already
    // stored on `Canvas.html`.
    if let Some(arr) = result.get_mut("content").and_then(Value::as_array_mut) {
        for item in arr.iter_mut() {
            if item["type"].as_str() == Some("resource")
                && let Some(res) = item.get_mut("resource").and_then(Value::as_object_mut)
            {
                res.remove("text");
                res.remove("blob");
            }
        }
    }
    if total_len(&input, &result) <= MAX_CANVAS_MCP_PAYLOAD {
        return (input, result);
    }
    if serde_json::to_string(&input).map_or(0, |s| s.len()) > MAX_CANVAS_MCP_PAYLOAD / 2 {
        input = json!({ "_truncated": true });
    }
    if total_len(&input, &result) > MAX_CANVAS_MCP_PAYLOAD {
        let structured = result.get("structuredContent").cloned();
        let is_error = result.get("isError").cloned();
        let mut compact = json!({ "_truncated": true });
        if let Some(sc) = structured
            && serde_json::to_string(&sc).map_or(usize::MAX, |s| s.len()) <= MAX_CANVAS_MCP_PAYLOAD / 2
        {
            compact["structuredContent"] = sc;
        }
        if let Some(err) = is_error {
            compact["isError"] = err;
        }
        result = compact;
    }
    (input, result)
}

#[cfg(test)]
pub(crate) fn allow_unsandboxed_plugins_on_unsupported_os() {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            std::env::set_var(sandbox::SANDBOX_ENV, "off");
        });
    }
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        self.update_stop.store(true, Ordering::SeqCst);
        self.outbox.stop();
        self.triggers.stop();
        if let Ok(slots) = self.slots.read() {
            for slot in slots.values() {
                slot.decommissioned.store(true, Ordering::SeqCst);
                if let Ok(mut guard) = slot.backend.try_lock() {
                    match std::mem::take(&mut *guard) {
                        SlotBackend::None => {}
                        SlotBackend::Subprocess { proc, .. } => proc.terminate(),
                        SlotBackend::Mcp { proc: mcp, .. } => mcp.terminate(),
                        SlotBackend::McpHttp { client } => client.terminate(),
                    }
                }
            }
        }
    }
}
