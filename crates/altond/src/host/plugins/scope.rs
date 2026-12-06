use std::{
    collections::{BTreeMap, BTreeSet, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

use alton_proto::{
    CanvasScope, PluginConfigField, PluginConfigKind, PluginScorecard, PluginToolSpec, encode_plugin_tool_name,
    valid_plugin_tool_name,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

const MAX_STORAGE_BYTES: usize = 256 * 1024;
const KV_FILE: &str = "kv.json";
const CONFIG_FILE: &str = "config.json";
const LATENCY_WINDOW: usize = 32;
const MAX_WAKES_PER_MINUTE: usize = 6;
const WAKE_WINDOW: Duration = Duration::from_secs(60);
pub(super) const BREAKER_THRESHOLD: u64 = 5;
pub(super) const BREAKER_COOLDOWN: Duration = Duration::from_secs(60);

/// Reversible registration scope, rolling latency percentiles, wake rate budget, and 5-strike
/// circuit breaker owned by a single plugin.
#[derive(Debug, Default)]
pub(super) struct EffectScope {
    tools: BTreeMap<String, PluginToolSpec>,
    canvases: HashSet<(CanvasScope, String)>,
    hooks: BTreeSet<String>,
    interceptors: BTreeSet<String>,
    scorecard: PluginScorecard,
    latencies: VecDeque<u64>,
    wake_timestamps: VecDeque<Instant>,
    breaker_opened_at: Option<Instant>,
    trouble: String,
}

#[derive(Debug, Default)]
pub(super) struct UnwoundEffects {
    pub(super) canvases: Vec<(CanvasScope, String)>,
}

impl EffectScope {
    pub(super) fn seed(&mut self, tools: Vec<PluginToolSpec>, hooks: &[String], interceptors: &[String]) {
        self.tools.clear();
        for spec in tools {
            self.tools.insert(spec.name.clone(), spec);
        }
        self.hooks = hooks.iter().map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()).collect();
        self.interceptors = interceptors.iter().map(|i| i.trim().to_owned()).filter(|i| !i.is_empty()).collect();
        self.reset_breaker();
        self.trouble.clear();
    }

    pub(super) fn register_dynamic_tool(
        &mut self,
        plugin_id: &str,
        name: &str,
        description: String,
        input_schema: Value,
        read_only: bool,
        auto_allow: bool,
    ) -> Result<PluginToolSpec> {
        let name = name.trim();
        if !valid_plugin_tool_name(name) {
            bail!("Invalid plugin tool name `{name}`.");
        }
        let Some(mcp_name) = encode_plugin_tool_name(plugin_id, name) else {
            bail!("Plugin tool `{name}` exceeds the 64-character MCP name limit.");
        };
        let spec = PluginToolSpec {
            plugin: plugin_id.to_owned(),
            name: name.to_owned(),
            mcp_name,
            description,
            input_schema,
            read_only,
            auto_allow,
        };
        self.tools.insert(name.to_owned(), spec.clone());
        Ok(spec)
    }

    pub(super) fn track_canvas(&mut self, scope: CanvasScope, id: String) {
        self.canvases.insert((scope, id));
    }

    pub(super) fn untrack_canvas(&mut self, scope: &CanvasScope, id: &str) {
        self.canvases.remove(&(scope.clone(), id.to_owned()));
    }

    pub(super) fn listens_to(&self, hook: &str) -> bool {
        self.hooks.contains(hook)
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

    pub(super) fn hook_names(&self) -> Vec<String> {
        self.hooks.iter().cloned().collect()
    }

    pub(super) fn interceptor_names(&self) -> Vec<String> {
        self.interceptors.iter().cloned().collect()
    }

    /// Checks whether the circuit breaker is currently tripped open. Transitions automatically
    /// to half-open once `cooldown` has elapsed so a single probe call can test recovery.
    pub(super) fn check_breaker_with_cooldown(&mut self, cooldown: Duration) -> bool {
        if let Some(opened_at) = self.breaker_opened_at {
            if opened_at.elapsed() < cooldown {
                self.scorecard.breaker_open = true;
                return true;
            }
            // Cooldown expired: allow a half-open probe.
            self.breaker_opened_at = None;
            self.scorecard.breaker_open = false;
        }
        false
    }

    pub(super) fn is_breaker_open(&mut self) -> bool {
        self.check_breaker_with_cooldown(BREAKER_COOLDOWN)
    }

    pub(super) fn reset_breaker(&mut self) {
        self.breaker_opened_at = None;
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

    pub(super) fn record_ok(&mut self, latency_ms: u64) {
        self.scorecard.calls_ok += 1;
        self.scorecard.consecutive_errors = 0;
        self.breaker_opened_at = None;
        self.scorecard.breaker_open = false;
        self.push_latency(latency_ms);
        self.trouble.clear();
    }

    pub(super) fn record_err(&mut self, latency_ms: u64, err: impl Into<String>) {
        self.scorecard.calls_err += 1;
        self.scorecard.consecutive_errors += 1;
        self.push_latency(latency_ms);
        self.trouble = err.into();
        if self.scorecard.consecutive_errors >= BREAKER_THRESHOLD {
            self.breaker_opened_at = Some(Instant::now());
            self.scorecard.breaker_open = true;
        }
    }

    pub(super) fn record_restart(&mut self) {
        self.scorecard.restarts += 1;
    }

    pub(super) fn set_trouble(&mut self, msg: impl Into<String>) {
        self.trouble = msg.into();
    }

    pub(super) fn scorecard(&mut self) -> PluginScorecard {
        let _ = self.is_breaker_open();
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

    /// Atomically clears all tools, hooks, interceptors, and tracked canvases for clean disable/reload.
    pub(super) fn unwind(&mut self) -> UnwoundEffects {
        self.tools.clear();
        self.hooks.clear();
        self.interceptors.clear();
        self.wake_timestamps.clear();
        self.reset_breaker();
        let canvases = std::mem::take(&mut self.canvases).into_iter().collect();
        UnwoundEffects { canvases }
    }
}

/// Isolated per-plugin JSON key-value store (`<ALTON_HOME>/plugins/data/<id>/kv.json`).
/// Keeps plugin persistence completely separate from `altond`'s `state.sqlite`.
pub(super) struct PluginStorage {
    dir: PathBuf,
    entries: Mutex<BTreeMap<String, Value>>,
    config: Mutex<BTreeMap<String, Value>>,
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
        Ok(Self { dir, entries: Mutex::new(entries), config: Mutex::new(config) })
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

    pub(super) fn resolved_config(&self, schema: &[PluginConfigField]) -> BTreeMap<String, Value> {
        let overrides = self.config.lock().unwrap_or_else(|p| p.into_inner());
        let mut out = BTreeMap::new();
        for field in schema {
            let val = overrides.get(&field.key).cloned().unwrap_or_else(|| default_for_field(field));
            out.insert(field.key.clone(), val);
        }
        out
    }

    pub(super) fn set_config_value(&self, schema: &[PluginConfigField], key: &str, value: Value) -> Result<()> {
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
            next.insert(key.to_owned(), normalized);
        }
        let body = serde_json::to_string_pretty(&next)?;
        let dst = self.dir.join(CONFIG_FILE);
        let tmp = self.dir.join(format!("config.json.tmp.{}", std::process::id()));
        std::fs::write(&tmp, format!("{body}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
        std::fs::rename(&tmp, &dst).with_context(|| format!("could not replace {}", dst.display()))?;
        *guard = next;
        Ok(())
    }
}

fn default_for_field(field: &PluginConfigField) -> Value {
    if !field.default_value.is_null() {
        return field.default_value.clone();
    }
    match field.kind {
        PluginConfigKind::Boolean => Value::Bool(false),
        PluginConfigKind::String => Value::String(String::new()),
        PluginConfigKind::Select => Value::String(field.options.first().map(|o| o.value.clone()).unwrap_or_default()),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_scope_tracks_percentiles_trips_circuit_breaker_and_recovers_after_cooldown() {
        let mut scope = EffectScope::default();
        scope.seed(Vec::new(), &["session.turn.after".into()], &["session.turn.before".into()]);
        assert!(scope.listens_to("session.turn.after"));
        assert!(scope.intercepts("session.turn.before"));

        for ms in [10, 20, 30, 100] {
            scope.record_ok(ms);
        }
        let card = scope.scorecard();
        assert_eq!(card.calls_ok, 4);
        assert_eq!(card.p50_latency_ms, 20);
        assert_eq!(card.p95_latency_ms, 30);
        assert!(!card.breaker_open);

        for i in 1..=BREAKER_THRESHOLD {
            scope.record_err(50, format!("fail {i}"));
        }
        assert!(scope.is_breaker_open());
        assert_eq!(scope.scorecard().consecutive_errors, BREAKER_THRESHOLD);

        // Zero-duration cooldown check transitions to half-open, and one success closes it.
        assert!(!scope.check_breaker_with_cooldown(Duration::ZERO));
        scope.record_ok(5);
        assert!(!scope.is_breaker_open());
        assert_eq!(scope.scorecard().consecutive_errors, 0);
    }
}
