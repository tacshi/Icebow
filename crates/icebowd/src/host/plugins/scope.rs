use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    CanvasScope, HapticTarget, PluginAgentModel, PluginConfigField, PluginConfigKind, PluginDockBadge, PluginScorecard,
    PluginToolApproval, PluginToolSpec, PluginToolSummary, encode_plugin_tool_name, valid_plugin_tool_name,
};
use serde_json::{Value, json};

use crate::files::{strip_verbatim_prefix, strip_verbatim_prefix_str};

const MAX_STORAGE_BYTES: usize = 256 * 1024;
const KV_FILE: &str = "kv.json";
const CONFIG_FILE: &str = "config.json";
const PROJECT_CONFIG_FILE: &str = "project-config.json";
const MAX_PROJECT_CONFIG_ENTRIES: usize = 128;
const LATENCY_WINDOW: usize = 32;
const MAX_WAKES_PER_MINUTE: usize = 6;
const WAKE_WINDOW: Duration = Duration::from_secs(60);
const MAX_HAPTICS_PER_WINDOW: usize = 60;
const HAPTIC_WINDOW: Duration = Duration::from_secs(10);
const MAX_OWNED_JOBS_RETAINED: usize = 32;
pub(super) const MAX_CONCURRENT_PLUGIN_JOBS: usize = 2;
pub(super) const BREAKER_THRESHOLD: u64 = 5;
pub(super) const BREAKER_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
pub(super) struct BreakerToken {
    pub(super) generation: u64,
    pub(super) half_open_probe: bool,
}

/// Reversible registration scope, rolling latency percentiles, wake rate budget, and 5-strike
/// transport circuit breaker owned by a single plugin.
#[derive(Debug, Default)]
pub(super) struct EffectScope {
    declared_tools: Vec<PluginToolSpec>,
    tools: BTreeMap<String, PluginToolSpec>,
    tool_auto_allow_overrides: BTreeMap<String, bool>,
    manifest_auto_allow: BTreeMap<String, bool>,
    canvases: HashSet<(CanvasScope, String)>,
    dock_badges: BTreeMap<String, PluginDockBadge>,
    hooks: BTreeSet<String>,
    observe_own_turns: bool,
    self_origin_hooks_in_flight: usize,
    interceptors: BTreeSet<String>,
    owned_jobs: VecDeque<String>,
    running_jobs: HashSet<String>,
    reserved_job_slots: usize,
    scorecard: PluginScorecard,
    latencies: VecDeque<u64>,
    wake_timestamps: VecDeque<Instant>,
    haptic_timestamps: VecDeque<Instant>,
    haptics_device_active: bool,
    haptics_controller_active: bool,
    breaker_opened_at: Option<Instant>,
    breaker_gen: u64,
    probe_in_flight: bool,
    trouble: String,
}

#[derive(Debug, Default)]
pub(super) struct UnwoundEffects {
    pub(super) canvases: Vec<(CanvasScope, String)>,
    pub(super) running_jobs: Vec<String>,
    pub(super) haptics_target: Option<HapticTarget>,
}

impl EffectScope {
    fn apply_auto_allow_override(&self, spec: &mut PluginToolSpec) {
        if spec.approval == PluginToolApproval::Always {
            spec.auto_allow = false;
            return;
        }
        if let Some(&override_val) = self.tool_auto_allow_overrides.get(&spec.name) {
            spec.auto_allow = override_val;
        }
    }

    pub(super) fn seed(
        &mut self,
        tools: Vec<PluginToolSpec>,
        hooks: &[String],
        interceptors: &[String],
        observe_own_turns: bool,
        auto_allow_overrides: &BTreeMap<String, bool>,
    ) {
        self.tool_auto_allow_overrides = auto_allow_overrides.clone();
        self.manifest_auto_allow.clear();
        self.declared_tools = tools
            .into_iter()
            .map(|mut spec| {
                self.manifest_auto_allow.insert(spec.name.clone(), spec.auto_allow);
                self.apply_auto_allow_override(&mut spec);
                spec
            })
            .collect();
        self.tools.clear();
        for spec in &self.declared_tools {
            self.tools.insert(spec.name.clone(), spec.clone());
        }
        self.hooks = hooks.iter().map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()).collect();
        self.observe_own_turns = observe_own_turns;
        self.interceptors = interceptors.iter().map(|i| i.trim().to_owned()).filter(|i| !i.is_empty()).collect();
        self.dock_badges.clear();
        self.reset_breaker();
        self.trouble.clear();
    }

    pub(super) fn set_tool_auto_allow_override(&mut self, tool_name: &str, auto_allow: bool) -> Result<()> {
        let name = tool_name.trim();
        let existing = self
            .tools
            .get(name)
            .or_else(|| self.declared_tools.iter().find(|t| t.name == name))
            .cloned()
            .with_context(|| format!("Unknown tool `{name}`."))?;
        if existing.approval == PluginToolApproval::Always {
            bail!("Tool `{name}` always requires explicit approval and cannot be auto-allowed.");
        }
        self.tool_auto_allow_overrides.insert(name.to_owned(), auto_allow);
        if let Some(spec) = self.tools.get_mut(name) {
            spec.auto_allow = auto_allow;
        }
        if let Some(spec) = self.declared_tools.iter_mut().find(|t| t.name == name) {
            spec.auto_allow = auto_allow;
        }
        Ok(())
    }

    pub(super) fn tool_policy_summaries(&self) -> Vec<PluginToolSummary> {
        self.tools
            .values()
            .map(|spec| {
                let manifest_auto_allow = self.manifest_auto_allow.get(&spec.name).copied().unwrap_or(false);
                PluginToolSummary {
                    name: spec.name.clone(),
                    description: spec.description.clone(),
                    read_only: spec.read_only,
                    auto_allow: spec.auto_allow && spec.approval != PluginToolApproval::Always,
                    manifest_auto_allow: manifest_auto_allow && spec.approval != PluginToolApproval::Always,
                    approval: spec.approval,
                }
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn register_dynamic_tool(
        &mut self,
        plugin_id: &str,
        name: &str,
        description: String,
        input_schema: Value,
        read_only: bool,
        auto_allow: bool,
        approval: PluginToolApproval,
        untrusted_output: bool,
    ) -> Result<PluginToolSpec> {
        let name = name.trim();
        if !valid_plugin_tool_name(name) {
            bail!("Invalid plugin tool name `{name}`.");
        }
        let Some(mcp_name) = encode_plugin_tool_name(plugin_id, name) else {
            bail!("Plugin tool `{name}` exceeds the 64-character MCP name limit.");
        };
        let manifest_auto = auto_allow && approval != PluginToolApproval::Always;
        self.manifest_auto_allow.insert(name.to_owned(), manifest_auto);
        let mut spec = PluginToolSpec {
            plugin: plugin_id.to_owned(),
            name: name.to_owned(),
            mcp_name,
            description,
            input_schema,
            read_only,
            auto_allow: manifest_auto,
            approval,
            untrusted_output,
        };
        self.apply_auto_allow_override(&mut spec);
        self.tools.insert(name.to_owned(), spec.clone());
        Ok(spec)
    }

    /// Replaces dynamically discovered tools (e.g. from MCP `tools/list`), removing stale tools
    /// while keeping any tools explicitly declared in `icebow-plugin.json`.
    pub(super) fn replace_dynamic_tools(&mut self, dynamic: Vec<PluginToolSpec>) {
        self.tools.clear();
        for spec in &self.declared_tools {
            self.tools.insert(spec.name.clone(), spec.clone());
        }
        for mut spec in dynamic {
            self.manifest_auto_allow.entry(spec.name.clone()).or_insert(spec.auto_allow);
            self.apply_auto_allow_override(&mut spec);
            self.tools.insert(spec.name.clone(), spec);
        }
    }

    pub(super) fn track_canvas(&mut self, scope: CanvasScope, id: String) {
        self.canvases.insert((scope, id));
    }

    pub(super) fn untrack_canvas(&mut self, scope: &CanvasScope, id: &str) {
        self.canvases.remove(&(scope.clone(), id.to_owned()));
    }

    pub(super) fn set_dock_badge(&mut self, id: &str, badge: Option<PluginDockBadge>) {
        match badge {
            Some(b) if !b.is_empty() => {
                self.dock_badges.insert(id.to_owned(), b);
            }
            _ => {
                self.dock_badges.remove(id);
            }
        }
    }

    pub(super) fn clear_dock_badges(&mut self) -> bool {
        let had = !self.dock_badges.is_empty();
        self.dock_badges.clear();
        had
    }

    pub(super) fn dock_badge(&self, id: &str) -> Option<PluginDockBadge> {
        self.dock_badges.get(id).cloned()
    }

    pub(super) fn listens_to(&self, hook: &str) -> bool {
        self.hooks.contains(hook)
    }

    pub(super) fn observe_own_turns(&self) -> bool {
        self.observe_own_turns
    }

    pub(super) fn enter_self_origin_hook(&mut self) {
        self.self_origin_hooks_in_flight = self.self_origin_hooks_in_flight.saturating_add(1);
    }

    pub(super) fn leave_self_origin_hook(&mut self) {
        self.self_origin_hooks_in_flight = self.self_origin_hooks_in_flight.saturating_sub(1);
    }

    pub(super) fn in_self_origin_hook(&self) -> bool {
        self.self_origin_hooks_in_flight > 0
    }

    pub(super) fn has_any_hooks(&self) -> bool {
        !self.hooks.is_empty()
    }

    pub(super) fn intercepts(&self, interceptor: &str) -> bool {
        self.interceptors.contains(interceptor)
    }

    pub(super) fn tools(&self) -> Vec<PluginToolSpec> {
        self.tools.values().cloned().collect()
    }

    pub(super) fn tool(&self, name: &str) -> Option<&PluginToolSpec> {
        self.tools.get(name)
    }

    pub(super) fn tool_names(&self) -> Vec<String> {
        self.tools.values().map(|t| t.mcp_name.clone()).collect()
    }

    pub(super) fn canvas_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .canvases
            .iter()
            .map(|(scope, id)| match scope {
                CanvasScope::Host => id.clone(),
                CanvasScope::Session { session } => format!("{}:{id}", session.0),
            })
            .collect();
        ids.sort();
        ids
    }

    pub(super) fn tracked_canvases(&self) -> HashSet<(CanvasScope, String)> {
        self.canvases.clone()
    }

    pub(super) fn hook_names(&self) -> Vec<String> {
        self.hooks.iter().cloned().collect()
    }

    pub(super) fn interceptor_names(&self) -> Vec<String> {
        self.interceptors.iter().cloned().collect()
    }

    /// Attempts to acquire permission to call the plugin, enforcing single-flight half-open probing
    /// after `cooldown` expires.
    pub(super) fn try_acquire_call_with_cooldown(&mut self, cooldown: Duration) -> Option<BreakerToken> {
        if let Some(opened_at) = self.breaker_opened_at {
            if opened_at.elapsed() < cooldown || self.probe_in_flight {
                self.scorecard.breaker_open = true;
                return None;
            }
            self.probe_in_flight = true;
            return Some(BreakerToken { generation: self.breaker_gen, half_open_probe: true });
        }
        Some(BreakerToken { generation: self.breaker_gen, half_open_probe: false })
    }

    pub(super) fn try_acquire_call(&mut self) -> Option<BreakerToken> {
        self.try_acquire_call_with_cooldown(BREAKER_COOLDOWN)
    }

    pub(super) fn abort_call(&mut self, token: BreakerToken) {
        if token.half_open_probe && token.generation == self.breaker_gen {
            self.probe_in_flight = false;
        }
    }

    pub(super) fn is_breaker_open_now(&self) -> bool {
        self.breaker_opened_at.is_some_and(|at| at.elapsed() < BREAKER_COOLDOWN || self.probe_in_flight)
    }

    /// Remaining time until the circuit breaker allows a call or half-open probe, or `None` when
    /// calls are currently allowed.
    pub(super) fn breaker_remaining(&self) -> Option<Duration> {
        let opened_at = self.breaker_opened_at?;
        let elapsed = opened_at.elapsed();
        if elapsed < BREAKER_COOLDOWN {
            Some(BREAKER_COOLDOWN.saturating_sub(elapsed).max(Duration::from_secs(1)))
        } else if self.probe_in_flight {
            Some(Duration::from_secs(1))
        } else {
            None
        }
    }

    pub(super) fn reset_breaker(&mut self) {
        self.breaker_gen = self.breaker_gen.wrapping_add(1);
        self.breaker_opened_at = None;
        self.probe_in_flight = false;
        self.scorecard.consecutive_errors = 0;
        self.scorecard.breaker_open = false;
    }

    fn push_latency(&mut self, latency_ms: u64) {
        if self.latencies.len() >= LATENCY_WINDOW {
            self.latencies.pop_front();
        }
        self.latencies.push_back(latency_ms);
        let mut sorted: Vec<u64> = self.latencies.iter().copied().collect();
        sorted.sort_unstable();
        let n = sorted.len();
        self.scorecard.last_latency_ms = latency_ms;
        self.scorecard.p50_latency_ms = sorted[(n - 1) / 2];
        self.scorecard.p95_latency_ms = sorted[((n - 1) * 95) / 100];
    }

    pub(super) fn record_ok(&mut self, token: BreakerToken, latency_ms: u64) {
        self.scorecard.calls_ok += 1;
        self.push_latency(latency_ms);
        if token.generation == self.breaker_gen {
            self.probe_in_flight = false;
            self.breaker_opened_at = None;
            self.scorecard.consecutive_errors = 0;
            self.scorecard.breaker_open = false;
            self.trouble.clear();
        }
    }

    /// Records an ordinary application-level JSON-RPC error or MCP `isError: true` response:
    /// increments `calls_err` and sets `trouble`, without tripping the transport circuit breaker.
    pub(super) fn record_app_err(&mut self, token: BreakerToken, latency_ms: u64, err: impl Into<String>) {
        self.scorecard.calls_err += 1;
        self.push_latency(latency_ms);
        self.trouble = err.into();
        if token.half_open_probe && token.generation == self.breaker_gen {
            self.probe_in_flight = false;
            self.breaker_opened_at = None;
            self.scorecard.consecutive_errors = 0;
            self.scorecard.breaker_open = false;
        }
    }

    /// Records a transport/timeout/crash error, tripping the circuit breaker after 5 consecutive
    /// strikes (or immediately if a half-open probe fails).
    pub(super) fn record_transport_err(&mut self, token: BreakerToken, latency_ms: u64, err: impl Into<String>) {
        self.scorecard.calls_err += 1;
        self.scorecard.consecutive_errors += 1;
        self.push_latency(latency_ms);
        self.trouble = err.into();
        let probe_failed = token.half_open_probe && token.generation == self.breaker_gen;
        if probe_failed || self.scorecard.consecutive_errors >= BREAKER_THRESHOLD {
            self.breaker_gen = self.breaker_gen.wrapping_add(1);
            self.probe_in_flight = false;
            self.breaker_opened_at = Some(Instant::now());
            self.scorecard.breaker_open = true;
        }
    }

    pub(super) fn record_hook_ok(&mut self, latency_ms: u64) {
        self.scorecard.calls_ok += 1;
        self.push_latency(latency_ms);
    }

    /// Records an async post-hook error without tripping the synchronous tool/interceptor breaker.
    pub(super) fn record_hook_err(&mut self, latency_ms: u64, err: impl Into<String>) {
        self.scorecard.calls_err += 1;
        self.push_latency(latency_ms);
        self.trouble = err.into();
    }

    pub(super) fn record_restart(&mut self) {
        self.scorecard.restarts += 1;
    }

    pub(super) fn set_trouble(&mut self, msg: impl Into<String>) {
        self.trouble = msg.into();
    }

    pub(super) fn scorecard(&mut self) -> PluginScorecard {
        self.scorecard.breaker_open = self.is_breaker_open_now();
        self.scorecard.clone()
    }

    pub(super) fn trouble(&self) -> &str {
        &self.trouble
    }

    /// Enforces a per-plugin sliding-window session wake budget (`MAX_WAKES_PER_MINUTE` per 60s)
    /// so runaway triggers or pollers cannot spawn unbounded sessions.
    pub(super) fn try_consume_wake_budget(&mut self, plugin_id: &str) -> Result<()> {
        let now = Instant::now();
        while let Some(oldest) = self.wake_timestamps.front() {
            if now.duration_since(*oldest) >= WAKE_WINDOW {
                self.wake_timestamps.pop_front();
            } else {
                break;
            }
        }
        if self.wake_timestamps.len() >= MAX_WAKES_PER_MINUTE {
            bail!(
                "Plugin `{plugin_id}` exceeded the session wake rate limit (max {MAX_WAKES_PER_MINUTE} wakes per minute)."
            );
        }
        self.wake_timestamps.push_back(now);
        Ok(())
    }

    /// Enforces a per-plugin sliding-window haptic rate budget so a misbehaving plugin cannot
    /// continuously spam device or controller haptics.
    pub(super) fn try_consume_haptic_budget(&mut self, plugin_id: &str) -> Result<()> {
        let now = Instant::now();
        while let Some(oldest) = self.haptic_timestamps.front() {
            if now.duration_since(*oldest) >= HAPTIC_WINDOW {
                self.haptic_timestamps.pop_front();
            } else {
                break;
            }
        }
        if self.haptic_timestamps.len() >= MAX_HAPTICS_PER_WINDOW {
            bail!(
                "Plugin `{plugin_id}` exceeded the haptic rate limit (max {MAX_HAPTICS_PER_WINDOW} haptic commands per {}s).",
                HAPTIC_WINDOW.as_secs()
            );
        }
        self.haptic_timestamps.push_back(now);
        Ok(())
    }

    pub(super) fn mark_haptics_active(&mut self, target: HapticTarget) {
        if target.includes_device() {
            self.haptics_device_active = true;
        }
        if target.includes_controller() {
            self.haptics_controller_active = true;
        }
    }

    pub(super) fn clear_haptics_active(&mut self, target: HapticTarget) {
        if target.includes_device() {
            self.haptics_device_active = false;
        }
        if target.includes_controller() {
            self.haptics_controller_active = false;
        }
    }

    pub(super) fn take_haptics_active(&mut self) -> Option<HapticTarget> {
        let dev = std::mem::take(&mut self.haptics_device_active);
        let ctrl = std::mem::take(&mut self.haptics_controller_active);
        match (dev, ctrl) {
            (true, true) => Some(HapticTarget::All),
            (true, false) => Some(HapticTarget::Device),
            (false, true) => Some(HapticTarget::Controller),
            (false, false) => None,
        }
    }

    /// Records a newly started host job owned by this plugin.
    pub(super) fn track_job(&mut self, job_id: String) {
        self.running_jobs.insert(job_id.clone());
        if !self.owned_jobs.iter().any(|existing| existing == &job_id) {
            self.owned_jobs.push_back(job_id);
            while self.owned_jobs.len() > MAX_OWNED_JOBS_RETAINED {
                if let Some(evicted) = self.owned_jobs.pop_front()
                    && self.running_jobs.contains(&evicted)
                {
                    self.owned_jobs.push_back(evicted);
                    break;
                }
            }
        }
    }

    pub(super) fn owns_job(&self, job_id: &str) -> bool {
        self.owned_jobs.iter().any(|existing| existing == job_id) || self.running_jobs.contains(job_id)
    }

    pub(super) fn running_job_ids(&self) -> Vec<String> {
        self.running_jobs.iter().cloned().collect()
    }

    pub(super) fn try_reserve_job_slot(&mut self) -> bool {
        if self.running_jobs.len().saturating_add(self.reserved_job_slots) >= MAX_CONCURRENT_PLUGIN_JOBS {
            false
        } else {
            self.reserved_job_slots += 1;
            true
        }
    }

    pub(super) fn commit_reserved_job(&mut self, job_id: String) {
        self.reserved_job_slots = self.reserved_job_slots.saturating_sub(1);
        self.track_job(job_id);
    }

    pub(super) fn release_reserved_job_slot(&mut self) {
        self.reserved_job_slots = self.reserved_job_slots.saturating_sub(1);
    }

    pub(super) fn finish_job(&mut self, job_id: &str) {
        self.running_jobs.remove(job_id);
    }

    pub(super) fn drain_running_jobs(&mut self) -> Vec<String> {
        self.reserved_job_slots = 0;
        self.running_jobs.drain().collect()
    }

    /// Atomically clears all tools, hooks, interceptors, and tracked canvases for clean disable/reload.
    pub(super) fn unwind(&mut self) -> UnwoundEffects {
        self.declared_tools.clear();
        self.tools.clear();
        self.hooks.clear();
        self.interceptors.clear();
        self.dock_badges.clear();
        self.wake_timestamps.clear();
        self.haptic_timestamps.clear();
        let haptics_target = self.take_haptics_active();
        self.owned_jobs.clear();
        self.reserved_job_slots = 0;
        let running_jobs = self.running_jobs.drain().collect();
        self.reset_breaker();
        let canvases = std::mem::take(&mut self.canvases).into_iter().collect();
        UnwoundEffects { canvases, running_jobs, haptics_target }
    }
}

/// Isolated per-plugin JSON key-value store (`<ICEBOW_HOME>/plugins/data/<id>/kv.json`).
/// Keeps plugin persistence completely separate from `icebowd`'s `state.sqlite`.
pub(super) struct PluginStorage {
    dir: PathBuf,
    entries: Mutex<BTreeMap<String, Value>>,
    config: Mutex<BTreeMap<String, Value>>,
    project_config: Mutex<BTreeMap<String, BTreeMap<String, Value>>>,
}

impl PluginStorage {
    pub(super) fn open(data_root: &Path, plugin_id: &str) -> Result<Self> {
        let dir = data_root.join(plugin_id);
        std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
        let kv_path = dir.join(KV_FILE);
        let entries =
            std::fs::read_to_string(&kv_path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        let cfg_path = dir.join(CONFIG_FILE);
        let config =
            std::fs::read_to_string(&cfg_path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        let proj_cfg_path = dir.join(PROJECT_CONFIG_FILE);
        let raw_project_config: BTreeMap<String, BTreeMap<String, Value>> = std::fs::read_to_string(&proj_cfg_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let project_config = normalize_project_config_map(raw_project_config);
        Ok(Self {
            dir,
            entries: Mutex::new(entries),
            config: Mutex::new(config),
            project_config: Mutex::new(project_config),
        })
    }

    pub(super) fn dir(&self) -> &Path {
        &self.dir
    }

    pub(super) fn get(&self, key: &str) -> Value {
        let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        guard.get(key).cloned().unwrap_or(Value::Null)
    }

    pub(super) fn list(&self) -> Value {
        let guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        json!(guard.clone())
    }

    pub(super) fn set(&self, key: &str, value: Value) -> Result<()> {
        let key = key.trim();
        if key.is_empty() || key.len() > 128 {
            bail!("Storage key must be 1..=128 characters.");
        }
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = guard.clone();
        if value.is_null() {
            next.remove(key);
        } else {
            next.insert(key.to_owned(), value);
        }
        let serialized = serde_json::to_string_pretty(&next)?;
        if serialized.len() > MAX_STORAGE_BYTES {
            bail!("Plugin storage limit exceeded ({} KB max).", MAX_STORAGE_BYTES / 1024);
        }
        self.write_atomic(&serialized)?;
        *guard = next;
        Ok(())
    }

    pub(super) fn delete(&self, key: &str) -> Result<bool> {
        let mut guard = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let existed = guard.remove(key).is_some();
        if existed {
            let serialized = serde_json::to_string_pretty(&*guard)?;
            self.write_atomic(&serialized)?;
        }
        Ok(existed)
    }

    fn write_atomic(&self, body: &str) -> Result<()> {
        let dst = self.dir.join(KV_FILE);
        let tmp = self.dir.join(format!("kv.json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, format!("{body}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))
    }

    pub(super) fn raw_config_overrides(&self) -> BTreeMap<String, Value> {
        self.config.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(super) fn resolved_config(&self, schema: &[PluginConfigField]) -> BTreeMap<String, Value> {
        let overrides = self.config.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = BTreeMap::new();
        for field in schema {
            let val = overrides.get(&field.key).cloned().unwrap_or_else(|| default_for_field(field));
            out.insert(field.key.clone(), val);
        }
        out
    }

    pub(super) fn set_config_value(&self, schema: &[PluginConfigField], key: &str, value: Value) -> Result<Value> {
        let key = key.trim();
        let Some(field) = schema.iter().find(|f| f.key == key) else {
            bail!("Unknown config key `{key}`.");
        };
        let normalized = validate_config_value(field, value)?;
        let mut guard = self.config.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = guard.clone();
        if normalized.is_null() {
            next.remove(key);
        } else {
            next.insert(key.to_owned(), normalized.clone());
        }
        let body = serde_json::to_string_pretty(&next)?;
        let dst = self.dir.join(CONFIG_FILE);
        let tmp = self.dir.join(format!("config.json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, format!("{body}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))?;
        *guard = next;
        Ok(normalized)
    }

    pub(super) fn project_configs(&self) -> BTreeMap<String, BTreeMap<String, Value>> {
        self.project_config.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub(super) fn set_project_config_values(
        &self,
        schema: &[PluginConfigField],
        project_key: &str,
        values: BTreeMap<String, Value>,
    ) -> Result<BTreeMap<String, BTreeMap<String, Value>>> {
        let project_key = strip_verbatim_prefix_str(project_key.trim());
        if project_key.is_empty() {
            bail!("Project path must be non-empty.");
        }
        let mut updates: Vec<(String, Option<Value>)> = Vec::with_capacity(values.len());
        for (raw_key, raw_val) in values {
            let key = raw_key.trim();
            let Some(field) = schema.iter().find(|f| f.key == key) else {
                bail!("Unknown config key `{key}`.");
            };
            let normalized = validate_config_value(field, raw_val)?;
            let cleared = normalized.is_null()
                || (field.kind == PluginConfigKind::String && normalized.as_str().is_some_and(|s| s.trim().is_empty()))
                || (field.kind == PluginConfigKind::AgentModel
                    && normalized.as_object().is_some_and(|map| map.is_empty()));
            if cleared {
                updates.push((key.to_owned(), None));
            } else {
                let stored_val = match normalized {
                    Value::String(s) if field.kind == PluginConfigKind::String => Value::String(s.trim().to_owned()),
                    other => other,
                };
                updates.push((key.to_owned(), Some(stored_val)));
            }
        }

        let mut guard = self.project_config.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = guard.clone();
        let mut entry = next.get(&project_key).cloned().unwrap_or_default();
        for (key, maybe_val) in updates {
            match maybe_val {
                Some(val) => {
                    entry.insert(key, val);
                }
                None => {
                    entry.remove(&key);
                }
            }
        }
        if entry.is_empty() {
            next.remove(&project_key);
        } else {
            if !next.contains_key(&project_key) && next.len() >= MAX_PROJECT_CONFIG_ENTRIES {
                bail!("Too many configured projects (max {MAX_PROJECT_CONFIG_ENTRIES}).");
            }
            next.insert(project_key, entry);
        }
        let body = serde_json::to_string_pretty(&next)?;
        let dst = self.dir.join(PROJECT_CONFIG_FILE);
        let tmp = self.dir.join(format!("project-config.json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, format!("{body}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))?;
        *guard = next.clone();
        Ok(next)
    }

    pub(super) fn resolve_project_command(
        &self,
        schema: &[PluginConfigField],
        folder: &Path,
        command_key: &str,
    ) -> Option<String> {
        let project_map = self.project_config.lock().unwrap_or_else(|p| p.into_inner());
        let lookup = |dir: &Path| -> Option<String> {
            let key = strip_verbatim_prefix_str(&dir.to_string_lossy());
            project_map
                .get(&key)
                .and_then(|entry| entry.get(command_key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        if let Some(cmd) = lookup(folder) {
            return Some(cmd);
        }
        if let Some(main_repo) = worktree_main_repo_root(folder)
            && let Some(cmd) = lookup(&main_repo)
        {
            return Some(cmd);
        }
        drop(project_map);
        self.resolved_config(schema)
            .get(command_key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }
}

fn normalize_project_config_map(
    raw: BTreeMap<String, BTreeMap<String, Value>>,
) -> BTreeMap<String, BTreeMap<String, Value>> {
    let mut legacy = Vec::new();
    let mut clean = Vec::new();
    for (key, entry) in raw {
        if entry.is_empty() {
            continue;
        }
        let normalized = strip_verbatim_prefix_str(key.trim());
        if normalized.is_empty() {
            continue;
        }
        if normalized == key {
            clean.push((normalized, entry));
        } else {
            legacy.push((normalized, entry));
        }
    }
    let mut out: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for (key, entry) in legacy {
        out.entry(key).or_default().extend(entry);
    }
    for (key, entry) in clean {
        out.entry(key).or_default().extend(entry);
    }
    out
}

pub(super) fn resolve_permitted_workspace_folder(roots: &[PathBuf], raw_folder: &str, label: &str) -> Result<PathBuf> {
    let trimmed = raw_folder.trim();
    if trimmed.is_empty() {
        bail!("{label} requires a non-empty folder.");
    }
    let canon = std::fs::canonicalize(trimmed)
        .with_context(|| format!("Workspace folder `{trimmed}` does not exist or cannot be resolved."))?;
    if !canon.is_dir() {
        bail!("Folder `{}` is not a directory.", canon.display());
    }
    let allowed = roots.iter().enumerate().any(|(idx, root)| {
        let Ok(canon_root) = std::fs::canonicalize(root) else {
            return false;
        };
        if idx == 0 && canon == canon_root {
            // Index 0 is the shared `<ICEBOW_HOME>/worktrees` container; require a worktree inside it.
            return false;
        }
        canon == canon_root || canon.starts_with(&canon_root)
    });
    if !allowed {
        bail!("Access denied: `{}` is outside permitted workspace roots.", canon.display());
    }
    Ok(strip_verbatim_prefix(&canon))
}

pub(super) fn worktree_main_repo_root(folder: &Path) -> Option<PathBuf> {
    let dot_git = folder.join(".git");
    let meta = std::fs::metadata(&dot_git).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    let raw = std::fs::read_to_string(&dot_git).ok()?;
    let gitdir_line = raw.lines().find_map(|line| line.trim().strip_prefix("gitdir:"))?.trim();
    if gitdir_line.is_empty() {
        return None;
    }
    let gitdir_path = Path::new(gitdir_line);
    let resolved_gitdir = if gitdir_path.is_absolute() {
        std::fs::canonicalize(gitdir_path).ok()?
    } else {
        std::fs::canonicalize(folder.join(gitdir_path)).ok()?
    };
    let worktrees_dir = resolved_gitdir.parent()?;
    if worktrees_dir.file_name().and_then(|n| n.to_str()) != Some("worktrees") {
        return None;
    }
    let common_git_dir = worktrees_dir.parent()?;
    if common_git_dir.file_name().and_then(|n| n.to_str()) != Some(".git") {
        return None;
    }
    let main_repo = common_git_dir.parent()?;
    std::fs::canonicalize(main_repo).ok().map(|p| strip_verbatim_prefix(&p))
}

fn default_for_field(field: &PluginConfigField) -> Value {
    if field.kind == PluginConfigKind::AgentModel {
        return PluginAgentModel::from_value(&field.default_value).unwrap_or_default().to_value();
    }
    if !field.default_value.is_null() {
        return field.default_value.clone();
    }
    match field.kind {
        PluginConfigKind::Boolean => Value::Bool(false),
        PluginConfigKind::String | PluginConfigKind::Unknown => Value::String(String::new()),
        PluginConfigKind::Select => Value::String(field.options.first().map(|o| o.value.clone()).unwrap_or_default()),
        PluginConfigKind::AgentModel => json!({}),
    }
}

fn validate_config_value(field: &PluginConfigField, value: Value) -> Result<Value> {
    if value.is_null() {
        return Ok(Value::Null);
    }
    match field.kind {
        PluginConfigKind::Boolean => match value {
            Value::Bool(b) => Ok(Value::Bool(b)),
            _ => bail!("Config `{}` expects a boolean.", field.key),
        },
        PluginConfigKind::String => match value {
            Value::String(s) => {
                if s.len() > 4096 {
                    bail!("Config `{}` exceeds 4096 characters.", field.key);
                }
                Ok(Value::String(s))
            }
            _ => bail!("Config `{}` expects a string.", field.key),
        },
        PluginConfigKind::Select => {
            let Some(chosen) = value.as_str() else {
                bail!("Config `{}` expects a string option value.", field.key);
            };
            if !field.options.iter().any(|o| o.value == chosen) {
                bail!("Config `{}` value `{chosen}` is not a valid option.", field.key);
            }
            Ok(Value::String(chosen.to_owned()))
        }
        PluginConfigKind::AgentModel => {
            let Some(map) = value.as_object() else {
                bail!("Config `{}` expects an object with optional `agent`, `model`, and `effort` strings.", field.key);
            };
            for (k, v) in map {
                if !matches!(k.as_str(), "agent" | "model" | "effort") {
                    bail!("Config `{}` has unsupported field `{k}`.", field.key);
                }
                match v {
                    Value::Null => {}
                    Value::String(s) if s.len() <= 256 => {}
                    Value::String(_) => bail!("Config `{}` field `{k}` exceeds 256 characters.", field.key),
                    _ => bail!("Config `{}` field `{k}` expects a string.", field.key),
                }
            }
            let parsed = PluginAgentModel::from_value(&value)
                .ok_or_else(|| anyhow::anyhow!("Config `{}` is not a valid agent/model selection.", field.key))?;
            Ok(parsed.to_value())
        }
        PluginConfigKind::Unknown => bail!("Config `{}` uses an unsupported field kind.", field.key),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaker_distinguishes_app_errors_enforces_single_flight_probe_and_guards_late_ok() {
        let mut scope = EffectScope::default();
        scope.seed(
            Vec::new(),
            &["session.turn.after".into()],
            &["session.turn.before".into()],
            false,
            &BTreeMap::new(),
        );

        // Application errors never trip the breaker:
        for i in 0..10 {
            let tok = scope.try_acquire_call().unwrap();
            scope.record_app_err(tok, 5, format!("user err {i}"));
        }
        assert!(!scope.is_breaker_open_now());
        assert_eq!(scope.scorecard().consecutive_errors, 0);

        // Capture a slow pre-trip call token:
        let slow_token = scope.try_acquire_call().unwrap();

        // 5 transport errors trip the breaker:
        for i in 1..=BREAKER_THRESHOLD {
            let tok = scope.try_acquire_call().unwrap();
            scope.record_transport_err(tok, 50, format!("crash {i}"));
        }
        assert!(scope.is_breaker_open_now());

        // Late completion of `slow_token` must NOT close the tripped breaker:
        scope.record_ok(slow_token, 100);
        assert!(scope.is_breaker_open_now());

        // Half-open after cooldown allows ONLY ONE probe through while concurrent callers are rejected:
        let probe = scope.try_acquire_call_with_cooldown(Duration::ZERO).expect("first half-open probe allowed");
        assert!(probe.half_open_probe);
        assert!(
            scope.try_acquire_call_with_cooldown(Duration::ZERO).is_none(),
            "second concurrent caller must be blocked while half-open probe is in flight"
        );

        // Completing the probe closes the breaker:
        scope.record_ok(probe, 8);
        assert!(!scope.is_breaker_open_now());
        assert_eq!(scope.scorecard().consecutive_errors, 0);
    }

    #[test]
    fn project_config_merges_partial_updates_and_normalizes_verbatim_windows_keys() {
        assert_eq!(strip_verbatim_prefix_str(r"\\?\C:\Users\Rocky\Icebow"), r"C:\Users\Rocky\Icebow");
        assert_eq!(strip_verbatim_prefix_str(r"\\?\UNC\server\share\Icebow"), r"\\server\share\Icebow");
        assert_eq!(strip_verbatim_prefix_str("/Users/rocky/Icebow"), "/Users/rocky/Icebow");

        let tmp = std::env::temp_dir().join(format!("icebow-scope-projcfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let plugin_data = tmp.join("mobile-ota");
        std::fs::create_dir_all(&plugin_data).unwrap();

        // Seed legacy Windows verbatim key on disk alongside a clean key.
        std::fs::write(
            plugin_data.join(PROJECT_CONFIG_FILE),
            serde_json::to_string_pretty(&json!({
                r"\\?\C:\Users\Rocky\Icebow": {
                    "ios_build_command": "scripts/legacy-ios.sh",
                    "android_build_command": "scripts/legacy-android.sh",
                },
                r"C:\Users\Rocky\Icebow": {
                    "ios_build_command": "scripts/clean-ios.sh",
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let schema = vec![
            PluginConfigField {
                key: "ios_build_command".into(),
                label: "iOS Debug".into(),
                description: String::new(),
                kind: PluginConfigKind::String,
                default_value: json!(""),
                options: Vec::new(),
                per_computer: false,
            },
            PluginConfigField {
                key: "android_build_command".into(),
                label: "Android Debug".into(),
                description: String::new(),
                kind: PluginConfigKind::String,
                default_value: json!(""),
                options: Vec::new(),
                per_computer: false,
            },
        ];

        let storage = PluginStorage::open(&tmp, "mobile-ota").unwrap();
        let loaded = storage.project_configs();
        assert_eq!(loaded.len(), 1);
        let entry = loaded.get(r"C:\Users\Rocky\Icebow").expect("verbatim key normalized on load");
        assert_eq!(entry["ios_build_command"], "scripts/clean-ios.sh");
        assert_eq!(entry["android_build_command"], "scripts/legacy-android.sh");
        assert_eq!(
            storage.resolve_project_command(&schema, Path::new(r"\\?\C:\Users\Rocky\Icebow"), "android_build_command"),
            Some("scripts/legacy-android.sh".into())
        );

        // Saving only Android keys preserves iOS keys.
        let after_android = storage
            .set_project_config_values(
                &schema,
                r"\\?\C:\Users\Rocky\Icebow",
                BTreeMap::from([("android_build_command".into(), json!("./gradlew assembleDebug"))]),
            )
            .unwrap();
        assert_eq!(after_android[r"C:\Users\Rocky\Icebow"]["ios_build_command"], "scripts/clean-ios.sh");
        assert_eq!(after_android[r"C:\Users\Rocky\Icebow"]["android_build_command"], "./gradlew assembleDebug");

        // Clearing only Android keys keeps iOS keys intact.
        let after_clear_android = storage
            .set_project_config_values(
                &schema,
                r"C:\Users\Rocky\Icebow",
                BTreeMap::from([("android_build_command".into(), Value::Null)]),
            )
            .unwrap();
        assert_eq!(after_clear_android[r"C:\Users\Rocky\Icebow"]["ios_build_command"], "scripts/clean-ios.sh");
        assert!(!after_clear_android[r"C:\Users\Rocky\Icebow"].contains_key("android_build_command"));

        // Clearing the last remaining key removes the project entry entirely.
        let after_clear_all = storage
            .set_project_config_values(
                &schema,
                r"C:\Users\Rocky\Icebow",
                BTreeMap::from([("ios_build_command".into(), Value::Null)]),
            )
            .unwrap();
        assert!(!after_clear_all.contains_key(r"C:\Users\Rocky\Icebow"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn agent_model_config_validates_normalizes_and_clears_on_auto() {
        let tmp = std::env::temp_dir().join(format!("icebow-agent-model-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let schema = vec![PluginConfigField {
            key: "reply_model".into(),
            label: "Agent & model".into(),
            description: String::new(),
            kind: PluginConfigKind::AgentModel,
            default_value: json!({}),
            options: Vec::new(),
            per_computer: false,
        }];

        let storage = PluginStorage::open(&tmp, "discord").unwrap();
        assert_eq!(storage.resolved_config(&schema)["reply_model"], json!({}));

        let saved = storage
            .set_config_value(
                &schema,
                "reply_model",
                json!({ "agent": " claude-agent-acp ", "model": " claude-sonnet-4-6 ", "effort": " high " }),
            )
            .unwrap();
        assert_eq!(saved, json!({ "agent": "claude-agent-acp", "model": "claude-sonnet-4-6", "effort": "high" }));
        assert_eq!(storage.resolved_config(&schema)["reply_model"], saved);

        // Setting agent to `auto` or empty clears model & effort cleanly.
        let cleared = storage
            .set_config_value(&schema, "reply_model", json!({ "agent": "auto", "model": "opus", "effort": "high" }))
            .unwrap();
        assert_eq!(cleared, json!({}));

        // Unknown fields and wrong value types are rejected.
        assert!(storage.set_config_value(&schema, "reply_model", json!({ "agent": "agy", "extra": "x" })).is_err());
        assert!(storage.set_config_value(&schema, "reply_model", json!({ "agent": 123 })).is_err());
        assert!(storage.set_config_value(&schema, "reply_model", json!("claude")).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
