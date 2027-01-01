//! Host-owned Plugin System (`icebow-plugin/1` + `"tier": "mcp"` bridge).
//!
//! Loads `icebow-plugin.json` packages from `<ICEBOW_HOME>/plugins/<id>`, manages reversible
//! `EffectScope`s, supervises OS-sandboxed Tier 1 and MCP subprocesses behind capability-gated
//! JSON-RPC 2.0, runs bounded synchronous `plugin.intercept` pre-hooks with a 5-strike circuit
//! breaker, executes durable schedules, and drains `Seq` post-hooks from `state.sqlite`.

mod connectors;
mod extensions;
mod folder;
mod intercept;
mod lifecycle;
mod manifest;
mod outbox;
mod runtime;
mod sandbox;
mod scope;
mod sources;
#[cfg(test)]
mod tests;
mod triggers;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    future::Future,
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
    AudioState, BuiltInPlugin, CanvasDisplay, CanvasScope, KeeperState, PluginNetworkAccess, PluginScheduleSummary,
    PluginSecretStatus, PluginSourceInfo, PluginSourceKind, PluginSummary, PluginSyncState, PluginTier,
    PluginToolApproval, PluginToolSpec, PluginToolSummary, PluginWebhookStatus, PluginWebhookSummary, SessionId,
    valid_plugin_id,
};
use serde_json::{Value, json};

use super::shared::{
    Shared,
    schedule_book::{Newcomers, ScheduleBook},
};
use crate::{
    files::forge::{ForgeCallError, ForgeConnectors},
    machine::{disk::folders, program::Program, vault::SecretVault},
};

pub(crate) use self::runtime::forge::enabled_plugin_forge_for_host;
#[cfg(unix)]
pub use self::sandbox::network::forwarder::run_forwarder as run_plugin_proxy_forward;

pub(crate) use self::{
    connectors::{HostConnectors, discover_oauth, identify_key, parse_cloudflare_api_key},
    extensions::{McpSpec, PluginOpenTarget, build_plugin_delete_request, build_plugin_save_request},
    intercept::{PluginVerdict, SpawnInterceptPatch, TurnInterceptPatch, WorktreeSetupPatch, fence_untrusted},
    runtime::actions::cut_utf8_bytes,
    runtime::subprocess::{
        BridgeFuture, CanvasMutation, CanvasUpsert, HostBridge, MAX_APPROVAL_TEXT, PluginApprovalPrompt,
        PluginSessionCreate, PluginSessionSend, PluginSessionSetModel,
    },
    runtime::{dictations::SpeechGiven, speech::SpeechAsk},
};
use self::{
    extensions::ProviderQuotaStore,
    folder::{
        read_plugin_asset,
        skills::{ResolvedSkill, format_skill_index, read_plugin_skill_file},
        staging::{self, Staged},
    },
    lifecycle::{
        builtin, sync,
        updates::{self, copy_plugin_source_to_staging, hash_plugin_dir},
    },
    manifest::{
        CachedUpdateCheck, McpTransport, PluginManifest, PluginSource, PluginsState, ResolvedSeedCanvas, SCHEDULES,
        installed_plugins,
    },
    outbox::Outbox,
    runtime::{
        audio::{PluginSounds, Sounds},
        calls::CallGuard,
        dictations::{Dictations, PluginSpeech},
        dispatch::spawn_persistent_supervisor,
        mcp::{McpBridgeProcess, StreamableHttpMcpClient, tools::McpTools},
        node::NodeRuntime,
        notices::{Notices, PluginNotices},
        schedules::KeptSchedules,
        steps::{PluginSteps, Steps},
        subprocess::{
            self, CALL_TIMEOUT, DeclaredToolPolicy, HostContext, PgidRegistry, PluginProcess, RpcCallError,
            is_plugin_peer,
        },
        webhooks::Webhooks,
    },
    sandbox::{Unasked, network::SharedNetworkPolicy},
    scope::{EffectScope, PluginStorage},
    triggers::{Schedules, StoredSchedule, now_unix_ms},
};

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

struct PluginSlot {
    dir: PathBuf,
    manifest: PluginManifest,
    enabled: bool,
    owns_host: Arc<AtomicBool>,
    decommissioned: AtomicBool,
    decommissioned_notify: tokio::sync::Notify,
    supervisor_started: AtomicBool,
    secret_gen: AtomicU64,
    scope: Arc<Mutex<EffectScope>>,
    /// What its MCP server offers, if it runs one.
    mcp_tools: Arc<McpTools>,
    storage: Arc<PluginStorage>,
    secrets: Arc<SecretVault>,
    connectors: Arc<HostConnectors>,
    book: ScheduleBook,
    sounds: Arc<PluginSounds>,
    speech: Arc<PluginSpeech>,
    steps: Arc<PluginSteps>,
    notices: Arc<PluginNotices>,
    pgids: PgidRegistry,
    node: Arc<NodeRuntime>,
    network_policy: Option<Arc<SharedNetworkPolicy>>,
    self_program: Arc<std::sync::OnceLock<Program>>,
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
                    || !self.manifest.recognizers.is_empty()
                    || !self.manifest.interceptors.is_empty()
            }
            PluginTier::Declarative | PluginTier::Unknown => false,
        }
    }

    fn summary(
        &self,
        schedules: Vec<PluginScheduleSummary>,
        webhooks: Vec<PluginWebhookSummary>,
        webhook_status: Option<PluginWebhookStatus>,
        webhook_inbox_version: u64,
        source: PluginSourceInfo,
        record: Option<&manifest::PluginRecord>,
    ) -> PluginSummary {
        let (running, sandboxed) = self.backend.try_lock().map_or((false, false), |g| g.status());
        let mut scope = self.scope.lock().unwrap_or_else(|p| p.into_inner());
        let tool_policies = if self.enabled {
            scope.tool_policy_summaries()
        } else {
            self.manifest
                .declared_tool_specs()
                .into_iter()
                .map(|spec| {
                    let manifest_auto = spec.auto_allow && spec.approval != PluginToolApproval::Always;
                    let effective_auto = if spec.approval == PluginToolApproval::Always {
                        false
                    } else {
                        record.and_then(|r| r.tool_auto_allow.get(&spec.name).copied()).unwrap_or(manifest_auto)
                    };
                    PluginToolSummary {
                        name: spec.name,
                        description: spec.description,
                        read_only: spec.read_only,
                        auto_allow: effective_auto,
                        manifest_auto_allow: manifest_auto,
                        approval: spec.approval,
                    }
                })
                .collect()
        };
        let secrets = self
            .manifest
            .secrets
            .iter()
            .map(|sec| {
                let configured = self.secrets.is_configured(&self.manifest.id, &sec.key);
                let secret_version = if configured {
                    record.and_then(|r| r.secrets.get(&sec.key).map(|s| s.local_secret_version)).unwrap_or(0)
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
        let installed_hash = record.map(|r| r.installed_hash.clone()).unwrap_or_default();
        let local_enabled_override = record.and_then(|r| r.local_enabled_override);
        let update = record.and_then(|r| r.update.as_ref().map(CachedUpdateCheck::to_status));
        let unasked =
            Unasked::of(&self.manifest.runtime.command, self.manifest.permissions.sandbox_policy(), &self.dir);
        let config_values = self.storage.resolved_config(&self.manifest.config);
        let network = match self.manifest.tier {
            PluginTier::Declarative => None,
            PluginTier::Mcp if self.manifest.runtime.transport == McpTransport::StreamableHttp => {
                self.manifest.runtime.url.as_deref().and_then(sandbox::network::parse_config_target).map(|target| {
                    PluginNetworkAccess::Servers {
                        servers: vec![target.display_host_port()],
                        config_servers: Vec::new(),
                    }
                })
            }
            _ => Some(self.manifest.permissions.network.to_proto_access(&self.manifest.config, &config_values)),
        };
        PluginSummary {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            description: self.manifest.description.clone(),
            icon: self.manifest.shown_icon(),
            tier: self.manifest.tier,
            built_in: source.kind == PluginSourceKind::BuiltIn,
            source,
            installed_hash,
            update,
            enabled: self.enabled,
            notices_enabled: record.is_none_or(|r| r.notices_enabled),
            running,
            sandboxed,
            reads_user_files: unasked.reads_user_files,
            records: unasked.records,
            waits_for_node: self.waits_for_node(),
            single_host: self.manifest.runtime.single_host,
            inject: self.manifest.inject.clone(),
            tools: scope.tool_names(),
            tool_policies,
            canvases: scope.canvas_ids(),
            hooks: scope.hook_names(),
            interceptors: scope.interceptor_names(),
            commands: if self.enabled { self.manifest.declared_command_specs() } else { Vec::new() },
            actions: if self.enabled { self.manifest.declared_action_specs() } else { Vec::new() },
            skills: if self.enabled { self.manifest.skill_names() } else { Vec::new() },
            sources: if self.enabled { self.manifest.declared_source_specs() } else { Vec::new() },
            config_schema: self.manifest.config.clone(),
            config_values,
            secrets,
            schedules: if self.enabled { schedules } else { Vec::new() },
            webhooks,
            webhook_status,
            webhook_inbox_version,
            openers: if self.enabled { self.manifest.declared_opener_specs() } else { Vec::new() },
            dock: if self.enabled { self.manifest.declared_dock_items(|id| scope.dock_badge(id)) } else { Vec::new() },
            auth: self.manifest.declared_auth_specs(),
            forges: if self.enabled { self.manifest.declared_forge_summaries() } else { Vec::new() },
            providers: if self.enabled {
                self.manifest.providers.iter().map(|p| p.id.clone()).collect()
            } else {
                Vec::new()
            },
            recognizers: if self.enabled { self.speech.recognizers(self.is_online()) } else { Vec::new() },
            trouble: {
                let mut lines = Vec::new();
                if !scope.trouble().is_empty() {
                    lines.push(scope.trouble().to_owned());
                } else if self.enabled
                    && matches!(self.manifest.tier, PluginTier::Subprocess | PluginTier::Mcp)
                    && let Some(sandbox_trouble) = sandbox::availability_trouble()
                {
                    lines.push(sandbox_trouble.to_owned());
                }
                lines.join("\n")
            },
            platforms: sync::normalize_platforms(&self.manifest.platforms),
            local_enabled_override,
            network,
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
        let (speech, spoke_before) = self.speech.by_new_process();
        if spoke_before {
            bridge.on_settings_changed();
        }
        Arc::new(HostContext {
            plugin_id: self.manifest.id.clone(),
            owns_host: self.owns_host.clone(),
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
            connectors: self.connectors.clone(),
            bridge: bridge.clone(),
            triggers: triggers.clone(),
            kept: KeptSchedules::new(&self.manifest.id, &self.manifest.name, self.book.clone()),
            sounds: self.sounds.clone(),
            speech: Arc::new(speech),
            steps: self.steps.clone(),
            notices: self.notices.clone(),
            pgids: self.pgids.clone(),
            network_policy: self.network_policy.clone(),
            forwarder_exe: self.self_program.get().and_then(Program::now),
        })
    }

    pub(super) fn refresh_network_policy(&self) {
        if let Some(policy) = &self.network_policy {
            policy.refresh(&self.storage.resolved_config(&self.manifest.config));
        }
    }

    /// Whether its program can use the internet: it may, or nothing keeps it from that. One that may
    /// only reach a server on this computer can't.
    fn is_online(&self) -> bool {
        let may = match &self.network_policy {
            Some(policy) => policy.reaches_further(),
            None => self.manifest.permissions.network.can_use_network(),
        };
        may || sandbox::sandbox_disabled_by_env()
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
        let mut guard = self.backend.clone().lock_owned().await;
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
        let command = self
            .node
            .command_for(&self.manifest.runtime.command, self.manifest.permissions.network.is_named())
            .map_err(RpcCallError::App)?;
        let ctx = self.build_host_context(bridge, triggers);
        let child_env = self.manifest.runtime.resolve_child_env(&self.manifest.id, &self.secrets);
        let (home, dir, permissions) = (icebow_home.to_path_buf(), self.dir.clone(), self.manifest.permissions.clone());
        see_through(async move {
            let spawned = PluginProcess::spawn(&home, &dir, &command, &child_env, &permissions, ctx).await?;
            *guard = SlotBackend::Subprocess { proc: spawned.clone(), secret_gen: cur_secret_gen, roots: cur_roots };
            Ok(spawned)
        })
        .await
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
        let mut guard = self.backend.clone().lock_owned().await;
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
        let command = self
            .node
            .command_for(&self.manifest.runtime.command, self.manifest.permissions.network.is_named())
            .map_err(RpcCallError::App)?;
        let ctx = self.build_host_context(bridge, triggers);
        let child_env = self.manifest.runtime.resolve_child_env(&self.manifest.id, &self.secrets);
        let (home, dir, permissions) = (icebow_home.to_path_buf(), self.dir.clone(), self.manifest.permissions.clone());
        let tools = self.mcp_tools.clone();
        see_through(async move {
            let spawned = McpBridgeProcess::spawn(&home, &dir, &command, &child_env, &permissions, ctx, tools).await?;
            *guard = SlotBackend::Mcp { proc: spawned.clone(), secret_gen: cur_secret_gen, roots: cur_roots };
            Ok(spawned)
        })
        .await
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
        let client = StreamableHttpMcpClient::connect(url, auth, ctx, self.mcp_tools.clone()).await?;
        *guard = SlotBackend::McpHttp { client: client.clone() };
        Ok(client)
    }

    /// Executes a single deadline-bounded subprocess call, preserving app vs timeout vs transport
    /// error categories for callers such as [`ForgeBridge`].
    async fn call_subprocess_bounded_typed(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, ForgeCallError> {
        let call = async {
            let proc = self.ensure_process(icebow_home, bridge, triggers).await?;
            proc.request(method, params, timeout).await
        };
        self.bounded(method, timeout, call).await
    }

    /// Waits up to `timeout` for `call`, which asks the plugin's process for `method`, if the
    /// circuit breaker currently admits a call (or a single-flight half-open probe), and counts
    /// for that how it went. Returns `None` while the breaker is open.
    async fn try_bounded<T>(
        &self,
        method: &str,
        timeout: Duration,
        call: impl Future<Output = std::result::Result<T, RpcCallError>>,
    ) -> Option<std::result::Result<T, ForgeCallError>> {
        let guard = CallGuard::acquire(&self.scope)?;
        let started = Instant::now();
        let Ok(answer) = tokio::time::timeout(timeout, call).await else {
            let timed_out = Err(RpcCallError::timed_out(&self.manifest.id, method, timeout));
            // One that is still starting has not been asked yet, which is nothing to hold against it.
            let is_starting = self.backend.try_lock().is_err();
            if !is_starting {
                guard.finish(started.elapsed(), &timed_out);
            }
            return Some(timed_out.map_err(ForgeCallError::from));
        };
        guard.finish(started.elapsed(), &answer);
        Some(answer.map_err(ForgeCallError::from))
    }

    /// Waits up to `timeout` for `call`, which asks the plugin's process for `method`, unless the
    /// circuit breaker is open, and counts for that how it went.
    async fn bounded<T>(
        &self,
        method: &str,
        timeout: Duration,
        call: impl Future<Output = std::result::Result<T, RpcCallError>>,
    ) -> std::result::Result<T, ForgeCallError> {
        self.try_bounded(method, timeout, call).await.unwrap_or_else(|| Err(self.given_up_on()))
    }

    /// Why nothing is asked of it while its circuit breaker is open.
    fn given_up_on(&self) -> ForgeCallError {
        ForgeCallError::Transport(format!(
            "Plugin `{}` circuit breaker is open after repeated transport errors. Run `icebowd plugin reload {}`.",
            self.manifest.id, self.manifest.id
        ))
    }

    /// Executes a deadline-bounded subprocess call ONLY if the plugin's circuit breaker currently
    /// admits a call (or a single-flight half-open probe). Returns `None` when the breaker is open
    /// so callers like webhooks can defer without burning retry attempts.
    async fn call_subprocess_if_breaker_allows(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Option<Result<Value>> {
        let call = async {
            let proc = self.ensure_process(icebow_home, bridge, triggers).await?;
            proc.request(method, params, timeout).await
        };
        self.try_bounded(method, timeout, call).await.map(|res| res.map_err(|e| anyhow!("{e}")))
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
        self.call_subprocess_bounded_typed(icebow_home, bridge, triggers, method, params, timeout)
            .await
            .map_err(|e| anyhow!("{e}"))
    }

    /// Whether it starts once the Node.js it runs on is downloaded.
    fn waits_for_node(&self) -> bool {
        self.enabled
            && self.node.is_awaited_by_for(&self.manifest.runtime.command, self.manifest.permissions.network.is_named())
    }

    async fn ensure_warm(
        &self,
        icebow_home: &Path,
        bridge: &Arc<dyn HostBridge>,
        triggers: &Arc<Schedules>,
    ) -> Result<()> {
        if self.enabled {
            self.node
                .command_for(&self.manifest.runtime.command, self.manifest.permissions.network.is_named())
                .map_err(|why| anyhow!(why))?;
        }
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
        self.decommissioned_notify.notify_waiters();
        self.steps.close();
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

/// Has the start of a plugin go on when the call it is for no longer waits: a call with a short limit
/// would otherwise end every start of a plugin that takes longer.
async fn see_through<T: Send + 'static>(
    start: impl Future<Output = std::result::Result<T, RpcCallError>> + Send + 'static,
) -> std::result::Result<T, RpcCallError> {
    let cut_short = |why| Err(RpcCallError::Transport(format!("The plugin's start was cut short: {why}")));
    tokio::spawn(start).await.unwrap_or_else(cut_short)
}

struct StagedUpdate {
    dir: Staged,
    staged_hash: String,
    source: PluginSource,
}

type SessionOrigin = (String, Option<Value>);

/// The plugin behind the latest turn of a session that is known to have begun, if one was.
#[derive(Clone)]
struct LatestOrigin {
    /// That turn, when it began since the host started.
    turn: Option<u64>,
    by: Option<SessionOrigin>,
    /// The turn before it and its plugin: its end can be told of once the next began.
    before: Option<(u64, SessionOrigin)>,
}

pub(crate) struct PluginManager {
    icebow_home: PathBuf,
    plugins_root: PathBuf,
    data_root: PathBuf,
    shared: Arc<Shared>,
    secrets: Arc<SecretVault>,
    connectors: Arc<HostConnectors>,
    forges: std::sync::OnceLock<Arc<ForgeConnectors>>,
    self_program: Arc<std::sync::OnceLock<Program>>,
    quotas: Arc<ProviderQuotaStore>,
    pgids: PgidRegistry,
    node: Arc<NodeRuntime>,
    bridge: Arc<dyn HostBridge>,
    outbox: Arc<Outbox>,
    triggers: Arc<Schedules>,
    webhooks: Arc<Webhooks>,
    book: ScheduleBook,
    sounds: Arc<Sounds>,
    dictations: Arc<Dictations>,
    steps: Arc<Steps>,
    notices: Arc<Notices>,
    state: Mutex<PluginsState>,
    slots: RwLock<BTreeMap<String, Arc<PluginSlot>>>,
    lifecycle_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    session_origins: Mutex<HashMap<SessionId, LatestOrigin>>,
    staged_updates: Mutex<HashMap<String, StagedUpdate>>,
    update_stop: Arc<AtomicBool>,
    update_stop_notify: Arc<tokio::sync::Notify>,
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
        connectors: Arc<HostConnectors>,
    ) -> Result<Arc<Self>> {
        Self::open_on(NodeRuntime::open(home), home, bridge, shared, connectors)
    }

    fn open_on(
        node: Arc<NodeRuntime>,
        home: &Path,
        bridge: Arc<dyn HostBridge>,
        shared: Arc<Shared>,
        connectors: Arc<HostConnectors>,
    ) -> Result<Arc<Self>> {
        let plugins_root = home.join("plugins");
        let data_root = plugins_root.join("data");
        let installed = PluginsState::saved(&plugins_root).ok();
        // Where nobody can say what was installed, it all comes back, and is off.
        staging::recover(&plugins_root, |id| installed.as_ref().is_none_or(|all| all.record(id).is_some()));
        let secrets = Arc::new(SecretVault::open(&plugins_root)?);
        let state = PluginsState::load(&plugins_root);
        let mgr = Arc::new(Self {
            icebow_home: home.to_path_buf(),
            plugins_root,
            data_root,
            shared: shared.clone(),
            secrets: secrets.clone(),
            connectors,
            forges: std::sync::OnceLock::new(),
            self_program: Arc::new(std::sync::OnceLock::new()),
            quotas: Arc::new(ProviderQuotaStore::default()),
            pgids: PgidRegistry::default(),
            node,
            bridge,
            outbox: Arc::new(Outbox::new(shared.clone())),
            triggers: Arc::new(Schedules::new(shared.clone())),
            webhooks: Webhooks::new(shared.clone(), secrets),
            book: ScheduleBook::new(shared.clone()),
            sounds: Arc::new(Sounds::new(shared.clone())),
            dictations: Arc::new(Dictations::new(shared.clone())),
            steps: Arc::new(Steps::new(shared.clone())),
            notices: Arc::new(Notices::new(shared)),
            state: Mutex::new(state),
            slots: RwLock::new(BTreeMap::new()),
            lifecycle_locks: Mutex::new(HashMap::new()),
            session_origins: Mutex::new(HashMap::new()),
            staged_updates: Mutex::new(HashMap::new()),
            update_stop: Arc::new(AtomicBool::new(false)),
            update_stop_notify: Arc::new(tokio::sync::Notify::new()),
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
        Ok(mgr)
    }

    pub(in crate::host) fn connectors(&self) -> Arc<HostConnectors> {
        self.connectors.clone()
    }

    pub(in crate::host) fn attach_tsnet(&self, tsnet: Arc<icebow_link::TsnetSupervisor>) {
        self.pgids.attach_tsnet(tsnet);
    }

    pub(in crate::host) fn attach_program(&self, program: Option<Program>) {
        if let Some(p) = program {
            let _ = self.self_program.set(p);
        }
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
                let Some(mgr) = maybe_mgr else { return outbox::OutboxStep::Stop };
                if mgr.drain_outbox_once().await { outbox::OutboxStep::Retry } else { outbox::OutboxStep::Idle }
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
        self.start_webhooks();
        let warm_slots: Vec<Arc<PluginSlot>> =
            self.slots.read().unwrap_or_else(|p| p.into_inner()).values().filter(|s| s.enabled).cloned().collect();
        for slot in warm_slots {
            let mgr = self.clone();
            tokio::spawn(async move {
                if let Err(why) = mgr.warm(&slot).await {
                    slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
                }
            });
        }
        self.outbox.nudge();
        self.triggers.nudge();
        self.spawn_update_checker();
        self.spawn_sync_reconciler();
    }

    /// Starts what `slot` keeps running. While Node.js is being downloaded, one that has none to
    /// run on, or that does not start on the one there is, starts once that is done, which the
    /// caller does not wait for.
    async fn warm(&self, slot: &Arc<PluginSlot>) -> Result<()> {
        if slot.enabled {
            let _begins_the_download =
                slot.node.command_for(&slot.manifest.runtime.command, slot.manifest.permissions.network.is_named());
        }
        let is_coming = slot.enabled && slot.node.is_coming_for(&slot.manifest.runtime.command);
        let started = if slot.waits_for_node() {
            None
        } else {
            Some(slot.ensure_warm(&self.icebow_home, &self.bridge, &self.triggers).await)
        };
        if !slot.waits_for_node() {
            self.supervise_persistent_slot(slot);
        }
        if !is_coming || matches!(started, Some(Ok(()))) {
            return started.unwrap_or(Ok(()));
        }
        let slot = slot.clone();
        let home = self.icebow_home.clone();
        let bridge = self.bridge.clone();
        let triggers = self.triggers.clone();
        let outbox = self.outbox.clone();
        let webhooks = self.webhooks.clone();
        let stop = self.update_stop.clone();
        let stop_notify = self.update_stop_notify.clone();
        tokio::spawn(async move {
            slot.node.settled().await;
            if slot.decommissioned.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst) {
                return;
            }
            let trouble = match slot.ensure_warm(&home, &bridge, &triggers).await {
                Ok(()) => String::new(),
                Err(why) => format!("{why:#}"),
            };
            slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(trouble);
            let plugin_id = slot.manifest.id.clone();
            spawn_persistent_supervisor(slot, home, bridge.clone(), triggers, stop, stop_notify);
            outbox.nudge();
            webhooks.resume_plugin_delivery(&plugin_id);
            bridge.on_settings_changed();
        });
        started.unwrap_or(Ok(()))
    }

    /// Whether the plugin has any user-configured secret stored (excluding Icebow's internal keys).
    pub(super) fn has_plugin_secrets(&self, plugin_id: &str) -> bool {
        self.secrets.has_any_matching(plugin_id, |k| !k.starts_with(manifest::INTERNAL_SECRET_PREFIX))
    }

    fn discover_installed(&self) {
        for path in installed_plugins(&self.plugins_root) {
            let enabled = PluginManifest::load(&path)
                .ok()
                .is_some_and(|m| self.state.lock().unwrap_or_else(|p| p.into_inner()).is_enabled(&m.id));
            match self.prepare_slot(&path, enabled) {
                Ok((slot, seeds)) => {
                    if slot.enabled
                        && let Err(why) = self.check_forge_host_conflicts(&slot.manifest.id, &slot.manifest)
                    {
                        crate::host_log!("disabling conflicting forge plugin {}: {why:#}", slot.manifest.id);
                        if let Ok((disabled, _)) = self.prepare_slot(&path, false) {
                            disabled.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
                            let _ = self.commit_slot_swap(disabled, Vec::new(), false);
                        }
                        continue;
                    }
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
        // The process it has had so far may still save something while it closes.
        let storage = match self.get_slot(&manifest.id) {
            Ok(before) => before.storage.clone(),
            Err(_) => Arc::new(PluginStorage::open(&self.data_root, &manifest.id)?),
        };
        let seeds = if enabled { manifest.seed_canvases(dir)? } else { Vec::new() };
        let mut scope_inner = EffectScope::default();
        let notices_enabled = {
            let st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if enabled {
                let tool_overrides = st.record(&manifest.id).map(|r| r.tool_auto_allow.clone()).unwrap_or_default();
                scope_inner.seed(
                    manifest.declared_tool_specs(),
                    &manifest.hooks,
                    &manifest.interceptors,
                    manifest.observe_own_turns,
                    &tool_overrides,
                );
            }
            st.notices_enabled(&manifest.id)
        };
        let owns_host = !manifest.runtime.single_host || self.owns_schedules(&manifest.id);
        let folder = storage.dir().to_path_buf();
        let sounds = Arc::new(PluginSounds::new(&manifest.id, &manifest.name, folder, self.sounds.clone()));
        let speech = Arc::new(PluginSpeech::new(&manifest.id, &manifest.recognizers, self.dictations.clone()));
        let steps = Arc::new(PluginSteps::new(&manifest.id, self.steps.clone()));
        self.notices.set_allowed(&manifest.id, notices_enabled);
        let notices = Arc::new(PluginNotices::new(&manifest.id, &manifest.name, self.notices.clone()));
        let network_policy = manifest.permissions.network.is_named().then(|| {
            let cfg_vals = storage.resolved_config(&manifest.config);
            SharedNetworkPolicy::new(manifest.permissions.network.rules().to_vec(), &cfg_vals)
        });
        let slot = Arc::new(PluginSlot {
            dir: dir.to_path_buf(),
            manifest,
            enabled,
            owns_host: Arc::new(AtomicBool::new(owns_host)),
            decommissioned: AtomicBool::new(false),
            decommissioned_notify: tokio::sync::Notify::new(),
            supervisor_started: AtomicBool::new(false),
            secret_gen: AtomicU64::new(0),
            scope: Arc::new(Mutex::new(scope_inner)),
            mcp_tools: Arc::default(),
            storage,
            secrets: self.secrets.clone(),
            connectors: self.connectors.clone(),
            book: self.book.clone(),
            sounds,
            speech,
            steps,
            notices,
            pgids: self.pgids.clone(),
            node: self.node.clone(),
            network_policy,
            self_program: self.self_program.clone(),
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
        self.keep_shipped_schedules(&fresh, if fresh.enabled { Newcomers::Off } else { Newcomers::Wait });

        let prev = self.slots.write().unwrap_or_else(|p| p.into_inner()).insert(plugin_id.clone(), fresh.clone());
        if let Some(old) = &prev {
            old.decommissioned.store(true, Ordering::SeqCst);
            old.decommissioned_notify.notify_waiters();
            let (old_canvases, old_jobs, old_haptics) = {
                let mut g = old.scope.lock().unwrap_or_else(|p| p.into_inner());
                let canvases = g.tracked_canvases();
                let jobs = if fresh.enabled {
                    fresh.scope.lock().unwrap_or_else(|p| p.into_inner()).take_over_jobs(&g);
                    Vec::new()
                } else {
                    g.drain_running_jobs()
                };
                let haptics = g.take_haptics_active();
                (canvases, jobs, haptics)
            };
            for (scope, cid) in old_canvases {
                if !new_canvases.contains(&(scope.clone(), cid.clone())) {
                    let _ = self.bridge.canvas_close(&scope, &plugin_id, &cid);
                }
            }
            if let Some(target) = old_haptics {
                let _ = self.bridge.haptics_stop(&plugin_id, target);
            }
            old.sounds.close();
            old.steps.close();
            self.stop_plugin_jobs(old_jobs);
        }
        if !fresh.enabled {
            let _ = self.bridge.remove_plugin_links(&plugin_id);
            self.quotas.clear_plugin(&plugin_id);
        }
        self.reconcile_slot_webhooks(&fresh, prev.as_deref());
        crate::agent::sync_plugin_tool_policies(&self.tools());
        prev
    }

    /// Has the schedules that come with the plugin of `slot` kept with the person's own.
    fn keep_shipped_schedules(&self, slot: &PluginSlot, newcomers: Newcomers) {
        let id = &slot.manifest.id;
        let kept = if slot.manifest.can(SCHEDULES) {
            self.book.declare(id, slot.manifest.shipped_schedules.clone(), newcomers)
        } else {
            self.book.forget(id)
        };
        if let Err(why) = kept {
            crate::host_log!("could not keep the schedules of plugin `{id}`: {why:#}");
        }
    }

    fn forget_schedules(&self, id: &str) {
        if let Err(why) = self.book.forget(id) {
            crate::host_log!("could not remove the schedules of plugin `{id}`: {why:#}");
        }
    }

    /// Whether the schedules plugin `id` keeps run on this computer.
    pub(in crate::host) fn schedule_standing(&self, id: &str) -> KeeperState {
        match self.get_slot(id) {
            Err(_) => KeeperState::Gone,
            Ok(_) if self.runs_schedules_elsewhere(id) => KeeperState::Elsewhere,
            Ok(slot) if !slot.enabled => KeeperState::Off,
            Ok(_) => KeeperState::On,
        }
    }

    /// Takes in how far the app `connection` has come with the sound `play` of a plugin.
    pub(in crate::host) fn sound_heard(&self, connection: u64, play: &str, state: AudioState, error: &str) -> bool {
        self.sounds.heard(connection, play, state, error)
    }

    /// Gives up what was to play on the app `connection`, which is gone, and what it dictates.
    pub(in crate::host) fn app_gone(&self, connection: u64) {
        self.sounds.left(connection);
        self.dictations.call_off(connection, None);
    }

    /// Gives up what was to play on the app `connection`, which missed some of what it was told, and
    /// what it dictates.
    pub(in crate::host) fn app_missed(&self, connection: u64) {
        self.sounds.missed(connection);
        self.dictations.missed(connection);
    }

    fn unwind_removed_slot(&self, slot: &PluginSlot) {
        slot.decommissioned.store(true, Ordering::SeqCst);
        slot.decommissioned_notify.notify_waiters();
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
        if let Some(target) = unwound.haptics_target {
            let _ = self.bridge.haptics_stop(&slot.manifest.id, target);
        }
        slot.sounds.close();
        slot.steps.close();
        self.quotas.clear_plugin(&slot.manifest.id);
        self.stop_plugin_jobs(unwound.running_jobs);
        crate::agent::sync_plugin_tool_policies(&self.tools());
    }

    fn stop_plugin_jobs(&self, job_ids: Vec<String>) {
        if job_ids.is_empty() {
            return;
        }
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let bridge = self.bridge.clone();
            rt.spawn(async move {
                for id in job_ids {
                    let _ = bridge.job_stop(&icebow_proto::JobId(id)).await;
                }
            });
        }
    }

    fn schedule_summaries_for(&self, plugin_id: &str) -> Vec<PluginScheduleSummary> {
        let kept = self.triggers.of(plugin_id).unwrap_or_default();
        kept.iter().filter_map(StoredSchedule::summary).collect()
    }

    fn slot_summary(&self, slot: &PluginSlot) -> PluginSummary {
        let schedules = if slot.enabled { self.schedule_summaries_for(&slot.manifest.id) } else { Vec::new() };
        let source = self.resolved_source(slot).to_info();
        let record = self.state.lock().unwrap_or_else(|p| p.into_inner()).record(&slot.manifest.id).cloned();
        let (webhooks, webhook_status, webhook_inbox_version) = self.webhook_summary_parts(slot, record.as_ref());
        slot.summary(schedules, webhooks, webhook_status, webhook_inbox_version, source, record.as_ref())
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
                    && !s.waits_for_node()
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
        let mut entries: Vec<(&str, &ResolvedSkill)> = guard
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
        registered.or_else(|| {
            let mut spec = slot.manifest.declared_tool_specs().into_iter().find(|spec| spec.name == tool_name)?;
            if spec.approval != PluginToolApproval::Always
                && let Some(&ov) = self
                    .state
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .record(plugin_id)
                    .and_then(|r| r.tool_auto_allow.get(tool_name))
            {
                spec.auto_allow = ov;
            }
            Some(spec)
        })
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

        // Copy and validate inside staging BEFORE touching any existing installation.
        let staging = Staged::new(&self.plugins_root)?;
        copy_plugin_source_to_staging(source, &staging)?;
        self.prepare_slot(&staging, target_enabled)?;
        if target_enabled {
            self.check_forge_host_conflicts(&plugin_id, &prelim)?;
        }
        let installed_hash = hash_plugin_dir(&staging)?;

        // Stop any running process on the existing slot before touching `dst`, holding its backend
        // lock across the swap so Windows releases directory handles and no concurrent call respawns
        // a child into `dst` mid-rename.
        let existing_slot = self.slots.read().unwrap_or_else(|p| p.into_inner()).get(&plugin_id).cloned();
        let existing_backend = match &existing_slot {
            Some(old) => Some(old.stop_and_hold_backend().await),
            None => None,
        };

        let dst = self.plugins_root.join(&plugin_id);
        let backup = staging::aside(&self.plugins_root, &plugin_id)?;
        let had_existing = dst.exists();
        if had_existing {
            folders::move_folder(&dst, &backup)
                .await
                .with_context(|| format!("could not back up existing {}", dst.display()))?;
        }
        if let Err(why) = folders::move_folder(&staging, &dst).await {
            if had_existing {
                let _ = folders::move_folder(&backup, &dst).await;
            }
            return Err(why).with_context(|| format!("could not move plugin into {}", dst.display()));
        }

        let prepared = match self.prepare_slot(&dst, target_enabled) {
            Ok(ok) => ok,
            Err(why) => {
                let _ = folders::remove_folder(&dst).await;
                if had_existing {
                    let _ = folders::move_folder(&backup, &dst).await;
                }
                return Err(why);
            }
        };
        let _ = folders::remove_folder(&backup).await;

        let is_portable = install_source.is_portable();
        let own_host_id = self.own_host_id();
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if install_source == PluginSource::BuiltIn {
                st.undismiss_builtin(&plugin_id);
            }
            st.upsert_install(&plugin_id, target_enabled, install_source.clone(), installed_hash.clone());
            if !record_sync && install_source == PluginSource::Custom {
                // It comes from a paired computer, and so do the keys of its webhooks.
                st.record_mut(&plugin_id).synced_origin = true;
            }
            if record_sync && is_portable {
                Self::record_local_install_in(
                    &mut st,
                    &prepared.0.manifest,
                    &install_source,
                    &installed_hash,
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
        // What comes with a plugin the person adds here is on, as they saw it when they added it.
        // Whatever comes later waits for them: with an update, or from a computer paired with this.
        if record_sync && target_enabled && existing_slot.is_none() {
            self.keep_shipped_schedules(&slot, Newcomers::On);
        }
        let prev = self.commit_slot_swap(slot.clone(), seeds, false);
        drop(existing_backend);
        if let Some(old) = prev {
            old.stop_process().await;
        }
        if target_enabled && let Err(why) = self.warm(&slot).await {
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
        let staging = Staged::new(&self.plugins_root)?;
        builtin::stage(trimmed, &staging)?;
        self.install_from_dir_inner(&staging, PluginSource::BuiltIn, target_enabled, Some(trimmed), record_sync).await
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
        self.cleanup_removed_webhooks(id).await;
        self.secrets.forget_plugin(id);
        self.outbox.forget(id);
        self.triggers.forget(id);
        self.forget_schedules(id);
        for dir in [slot.dir.clone(), self.data_root.join(id)] {
            if let Err(why) = folders::remove_folder(&dir).await {
                crate::host_log!("could not remove all of plugin `{id}` in {}: {why}", dir.display());
            }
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
        if fresh.enabled {
            self.check_forge_host_conflicts(&fresh.manifest.id, &fresh.manifest)?;
        }
        let prev = self.commit_slot_swap(fresh.clone(), seeds, false);
        if let Some(old) = prev {
            old.stop_process().await;
        }
        if fresh.enabled {
            self.warm(&fresh).await?;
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
        if enabled {
            self.check_forge_host_conflicts(&fresh.manifest.id, &fresh.manifest)?;
        }
        {
            let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
            st.set_enabled(&cur.manifest.id, enabled);
            if local_only {
                let desired_enabled = st.desired(&cur.manifest.id).filter(|p| !p.deleted).map(|p| p.enabled);
                st.record_mut(&cur.manifest.id).local_enabled_override =
                    if desired_enabled == Some(enabled) { None } else { Some(enabled) };
            } else if record_sync {
                st.record_mut(&cur.manifest.id).local_enabled_override = None;
                if sync::is_sync_owned(&source, st.record(&cur.manifest.id)) {
                    Self::record_local_enabled_in(
                        &mut st,
                        &cur.manifest,
                        &source,
                        &cur.dir,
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
            if let Err(why) = self.warm(&fresh).await {
                fresh.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(format!("{why:#}"));
            }
            self.outbox.nudge();
            self.triggers.nudge();
        }
        Ok(self.slot_summary(&fresh))
    }

    /// Persists the `origin_plugin` and optional per-turn `origin_meta` (or `None` for
    /// human/non-plugin turns) when `turn` of a session begins, or one the agent woke to itself.
    pub(crate) fn set_session_turn_origin(
        &self,
        session: &SessionId,
        turn: Option<u64>,
        origin_plugin: Option<&str>,
        origin_meta: Option<&Value>,
    ) {
        let normalized = origin_plugin.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let meta = normalized.as_ref().and_then(|_| origin_meta.filter(|v| !v.is_null()).cloned());
        let _ = self.bridge.set_session_origin(session, normalized.as_deref(), meta.as_ref());
        {
            let mut origins = self.session_origins.lock().unwrap_or_else(|p| p.into_inner());
            let before = origins.remove(session).and_then(|latest| match (latest.turn, latest.by) {
                (Some(ended), Some(by)) if latest.turn != turn => Some((ended, by)),
                _ => latest.before,
            });
            let by = normalized.map(|plugin| (plugin, meta));
            origins.insert(session.clone(), LatestOrigin { turn, by, before });
        }
        self.steps.changed(session);
    }

    #[cfg(test)]
    pub(in crate::host::plugins) fn steps_changed(&self, session: &SessionId) {
        self.steps.changed(session);
    }

    /// The `(origin_plugin, origin_meta)` of `turn`, once it began. A turn counts as running a
    /// moment before its origin is set: until then this gives none, not that of the turn before.
    pub(crate) fn turn_origin(&self, session: &SessionId, turn: u64) -> Option<(String, Option<Value>)> {
        let origins = self.session_origins.lock().unwrap_or_else(|p| p.into_inner());
        let latest = origins.get(session)?;
        if latest.turn == Some(turn) {
            return latest.by.clone();
        }
        latest.before.as_ref().filter(|(ended, _)| *ended == turn).map(|(_, by)| by.clone())
    }

    /// Returns the `(origin_plugin, origin_meta)` of the most recent turn in `session`
    /// (loading from SQLite on miss).
    pub(crate) fn last_session_origin_with_meta(&self, session: &SessionId) -> Option<(String, Option<Value>)> {
        {
            let guard = self.session_origins.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cached) = guard.get(session) {
                return cached.by.clone();
            }
        }
        let loaded = self.bridge.session_origin(session).ok().flatten();
        self.session_origins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(session.clone(), LatestOrigin { turn: None, by: loaded.clone(), before: None });
        loaded
    }

    /// Returns the `origin_plugin` of the most recent turn in `session` (loading from SQLite on miss).
    pub(crate) fn last_session_origin(&self, session: &SessionId) -> Option<String> {
        self.last_session_origin_with_meta(session).map(|(plugin, _)| plugin)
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
                if self.state.lock().unwrap_or_else(|p| p.into_inner()).record(&row.plugin).is_some() {
                    self.triggers.ran(&row, row.last_run_ms, next_ms, "the plugin could not be loaded");
                } else {
                    let _ = self.triggers.cancel(&row.plugin, &row.id);
                }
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
                                    .session_create(
                                        &slot.manifest.id,
                                        &PluginSessionCreate {
                                            prompt: prompt_text.trim(),
                                            folders: &spec.folders,
                                            agent: None,
                                            model: None,
                                            effort: None,
                                            strict_model: true,
                                            origin_meta: None,
                                        },
                                    )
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

    /// Gracefully stops background loops and terminates every plugin subprocess group concurrently.
    pub(crate) async fn shutdown(&self) {
        self.update_stop.store(true, Ordering::SeqCst);
        self.update_stop_notify.notify_waiters();
        self.sync_notify.notify_waiters();
        self.outbox.stop();
        self.triggers.stop();
        self.webhooks.stop();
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
        self.update_stop_notify.notify_waiters();
        self.sync_notify.notify_waiters();
        self.outbox.stop();
        self.triggers.stop();
        self.webhooks.stop();
        if let Ok(slots) = self.slots.read() {
            for slot in slots.values() {
                slot.decommissioned.store(true, Ordering::SeqCst);
                slot.decommissioned_notify.notify_waiters();
                slot.steps.close();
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
