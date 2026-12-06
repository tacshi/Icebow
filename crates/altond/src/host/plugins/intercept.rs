//! Typed pre-hook interceptor patches and monotonic safety sanitizers.

use std::{collections::BTreeMap, time::Duration};

use serde_json::Value;

pub(super) const SPAWN_INTERCEPT_TIMEOUT: Duration = Duration::from_millis(1_500);
pub(super) const TURN_INTERCEPT_TIMEOUT: Duration = Duration::from_millis(1_500);
pub(super) const WORKTREE_SETUP_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const WORKTREE_TEARDOWN_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const CLASSIFY_INTERCEPT_TIMEOUT: Duration = Duration::from_secs(3);

const MAX_CONTEXT_CHARS: usize = 16 * 1024;

const PROTECTED_ENV_EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "SYSTEMROOT",
    "NODE_OPTIONS",
    "PYTHONSTARTUP",
    "PYTHONPATH",
    "RUBYOPT",
    "PERL5OPT",
    "BASH_ENV",
    "ENV",
    "ZDOTDIR",
    "IFS",
];

const PROTECTED_ENV_PREFIXES: &[&str] = &["ALTON_", "DYLD_", "LD_"];

/// Returns true only for safe non-loader, non-internal environment variable names (`A-Z0-9_`).
pub(super) fn is_safe_injected_env_key(key: &str) -> bool {
    let key = key.trim();
    if key.is_empty() || key.len() > 96 {
        return false;
    }
    if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') || key.as_bytes()[0].is_ascii_digit() {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    if PROTECTED_ENV_EXACT.contains(&upper.as_str()) {
        return false;
    }
    !PROTECTED_ENV_PREFIXES.iter().any(|prefix| upper.starts_with(prefix))
}

pub(super) fn extract_safe_env(val: &Value, target: &mut BTreeMap<String, String>) {
    let Some(map) = val.get("env").and_then(Value::as_object) else { return };
    for (k, v) in map {
        if !is_safe_injected_env_key(k) {
            continue;
        }
        if let Some(s) = v.as_str() {
            target.insert(k.trim().to_owned(), s.to_owned());
        }
    }
}

fn cap_str(raw: &str, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\u{2026}", &trimmed[..end])
}

/// Accumulated additive mutations from `agent.spawn.before` interceptors.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct SpawnInterceptPatch {
    pub env: BTreeMap<String, String>,
    pub instructions: Vec<String>,
    pub disabled_tools: Vec<String>,
}

impl SpawnInterceptPatch {
    pub(super) fn merge_response(&mut self, res: &Value) {
        extract_safe_env(res, &mut self.env);
        let raw_inst = res["instructions"].as_str().or_else(|| res["append_instructions"].as_str());
        if let Some(inst) = raw_inst.map(str::trim).filter(|s| !s.is_empty()) {
            self.instructions.push(cap_str(inst, MAX_CONTEXT_CHARS));
        }
        let raw_tools = res["disabled_tools"].as_array().or_else(|| res["disable_tools"].as_array());
        if let Some(tools) = raw_tools {
            for item in tools.iter().filter_map(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                if !self.disabled_tools.iter().any(|existing| existing == item) {
                    self.disabled_tools.push(item.to_owned());
                }
            }
        }
    }
}

/// Accumulated context blocks from `session.turn.before` interceptors.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct TurnInterceptPatch {
    pub blocks: Vec<(String, String)>,
}

impl TurnInterceptPatch {
    pub(super) fn merge_response(&mut self, plugin_id: &str, res: &Value) {
        if let Some(ctx) =
            res["prepend_context"].as_str().or_else(|| res["context"].as_str()).map(str::trim).filter(|s| !s.is_empty())
        {
            self.blocks.push((plugin_id.to_owned(), cap_str(ctx, MAX_CONTEXT_CHARS)));
        }
    }

    pub(crate) fn apply_to_prompt(&self, prompt: String) -> String {
        if self.blocks.is_empty() {
            return prompt;
        }
        let mut prefix = String::new();
        for (plugin, body) in &self.blocks {
            prefix.push_str(&format!("<plugin_context plugin=\"{plugin}\">\n{body}\n</plugin_context>\n\n"));
        }
        format!("{prefix}{prompt}")
    }
}

/// Outcome of `worktree.setup` interceptors across subscribed plugins.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeSetupPatch {
    pub env: BTreeMap<String, String>,
    pub abort: Option<String>,
}

impl WorktreeSetupPatch {
    pub(super) fn merge_response(&mut self, plugin_id: &str, res: &Value) {
        if let Some(reason) = res["abort"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            self.abort = Some(format!("Plugin `{plugin_id}` aborted worktree setup: {reason}"));
            return;
        }
        extract_safe_env(res, &mut self.env);
    }
}

/// Decision returned by `permission.classify` interceptors for Guardian Layer 3 (`Ambiguous`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PluginVerdict {
    Allow(String),
    Ask,
    Deny(String),
}

pub(super) fn parse_verdict(plugin_id: &str, res: &Value) -> PluginVerdict {
    let reason = res["reason"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|r| format!("[{plugin_id}] {r}"))
        .unwrap_or_else(|| format!("Classified by plugin `{plugin_id}`"));
    match res["verdict"].as_str().map(str::trim) {
        Some("allow") => PluginVerdict::Allow(reason),
        Some("deny") => PluginVerdict::Deny(reason),
        _ => PluginVerdict::Ask,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn env_sanitizer_blocks_loader_and_alton_keys_while_allowing_app_vars() {
        assert!(is_safe_injected_env_key("DATABASE_URL"));
        assert!(is_safe_injected_env_key("PREVIEW_PORT_WEB"));
        assert!(!is_safe_injected_env_key("PATH"));
        assert!(!is_safe_injected_env_key("DYLD_INSERT_LIBRARIES"));
        assert!(!is_safe_injected_env_key("LD_PRELOAD"));
        assert!(!is_safe_injected_env_key("ALTON_HOME"));
        assert!(!is_safe_injected_env_key("NODE_OPTIONS"));
        assert!(!is_safe_injected_env_key("1BAD"));

        let mut patch = SpawnInterceptPatch::default();
        patch.merge_response(&json!({
            "env": {
                "DATABASE_URL": "postgres://localhost/branch_w1",
                "DYLD_INSERT_LIBRARIES": "/tmp/evil.dylib",
                "ALTON_DISABLED_TOOLS": ""
            },
            "instructions": "Prefer indexed queries.",
            "disabled_tools": ["run_on_computer"]
        }));
        assert_eq!(patch.env.get("DATABASE_URL").map(String::as_str), Some("postgres://localhost/branch_w1"));
        assert!(!patch.env.contains_key("DYLD_INSERT_LIBRARIES"));
        assert!(!patch.env.contains_key("ALTON_DISABLED_TOOLS"));
        assert_eq!(patch.disabled_tools, vec!["run_on_computer"]);
    }

    #[test]
    fn turn_patch_wraps_plugin_context_cleanly() {
        let mut turn = TurnInterceptPatch::default();
        turn.merge_response("repo-memory", &json!({ "prepend_context": "Watch out for timezone UTC offsets." }));
        let applied = turn.apply_to_prompt("Fix the report test".into());
        assert!(applied.starts_with("<plugin_context plugin=\"repo-memory\">\nWatch out"));
        assert!(applied.ends_with("\n\nFix the report test"));
    }
}
