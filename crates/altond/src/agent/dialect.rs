//! Isolates ACP capability detection and vendor-specific protocol/environment quirks away from
//! the core JSON-RPC transport in [`super::acp`].

use std::{collections::BTreeMap, path::Path};

use serde_json::{Value, json};

/// How Alton asks an agent for the person's likely next request when it sends none of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Guessing {
    /// Do not inject synthetic next-prompt requests (still accepts native `prompt_suggestions_update`).
    #[default]
    Off,
    /// In the agent's own session (for steering-capable adapters such as Claude Code and Codex).
    InSession,
    /// In a separate side session on the same wire, given the last exchange, so the agent's main
    /// conversation and planning stay untouched.
    Aside,
}

/// How an agent hears what the person says while its turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Steering {
    /// It does not: what is said waits for the turn to end.
    #[default]
    Waits,
    /// Through `_session/steering` (e.g., Claude Code and Codex ACP adapters).
    Request,
    /// Through a prompt of its own (e.g., Antigravity): the prompt before it ends at once and
    /// work continues in the new prompt.
    Prompt,
}

/// Negotiated protocol dialect for one connected ACP agent process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Dialect {
    pub(super) images: bool,
    pub(super) steering: Steering,
    pub(super) guessing: Guessing,
    /// Whether routine non-destructive git/gh commands auto-allow even if the agent does not
    /// advertise `allow_once`-only options.
    pub(super) auto_routine_git: bool,
    /// Whether the agent expects appended system prompt words under `_meta.antigravity` in
    /// addition to standard ACP `systemPrompt`.
    pub(super) append_meta_antigravity_prompt: bool,
    /// Whether the agent advertised native `session/compact` RPC support in `agentCapabilities`.
    pub(super) native_compact_rpc: bool,
    /// Whether a newly opened (`session/new`) session should explicitly confirm its model via
    /// `session/set_config_option` / `session/set_model` even when the reported `currentValue`
    /// already matches, guarding against cold-start executor races (such as Antigravity's
    /// `plan model not specified`).
    pub(super) confirm_model_on_open: bool,
}

impl Dialect {
    /// Derives the negotiated dialect solely from the agent's `initialize` response.
    pub(super) fn from_initialize(agent: &Value) -> Self {
        let agy_meta = &agent["agentCapabilities"]["_meta"]["antigravity"];
        let is_antigravity = agy_meta.is_object();
        let steering = if agent["_meta"]["steering"]["supported"] == true {
            Steering::Request
        } else if is_antigravity {
            Steering::Prompt
        } else {
            Steering::Waits
        };
        let guessing = if is_antigravity {
            Guessing::Aside
        } else if steering == Steering::Request {
            Guessing::InSession
        } else {
            Guessing::Off
        };
        let caps = &agent["agentCapabilities"];
        let native_compact_rpc = caps["session"]["compaction"].is_object()
            || caps["sessionCapabilities"]["compaction"].is_object()
            || caps["session"]["compact"].is_object()
            || caps["sessionCapabilities"]["compact"].is_object();
        Self {
            images: agent["agentCapabilities"]["promptCapabilities"]["image"] == true,
            steering,
            guessing,
            auto_routine_git: is_antigravity,
            append_meta_antigravity_prompt: agy_meta["systemPrompt"]["append"] == true,
            native_compact_rpc,
            confirm_model_on_open: is_antigravity,
        }
    }

    /// Appends Alton's system instructions to `session/new` params using standard ACP
    /// `systemPrompt` plus any negotiated dialect extension.
    pub(super) fn apply_system_prompt(&self, place: &mut Value, told: &str) {
        place["systemPrompt"] = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
        if self.append_meta_antigravity_prompt {
            place["_meta"]["antigravity"]["systemPrompt"]["append"] = json!(told);
        }
    }

    /// Vendor-specific environment variables scoped strictly to the agent being spawned, avoiding
    /// cross-vendor env pollution for unrelated ACP servers.
    pub(super) fn spawn_env(command: &[String]) -> Vec<(&'static str, &'static str)> {
        let Some(first) = command.first() else { return Vec::new() };
        let joined = command.join(" ").to_ascii_lowercase();
        let bin = Path::new(first).file_stem().and_then(|s| s.to_str()).unwrap_or(first).to_ascii_lowercase();

        let mut env = Vec::new();
        if bin.contains("claude") || joined.contains("claude-agent-acp") || joined.contains("claude-acp") {
            env.push(("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1"));
        }
        if bin.contains("codex") || joined.contains("codex-acp") {
            env.push(("CODEX_CONFIG", r#"{"tools":{"update_plan":{"enabled":true}}}"#));
        }
        if bin == "droid" || bin.ends_with("-droid") || joined.contains("factory-droid") {
            env.push(("DROID_DISABLE_AUTO_UPDATE", "true"));
            env.push(("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"));
        }
        env
    }

    /// Injects opt-in provider-specific automatic compaction thresholds into `env` without
    /// overriding explicit user env keys or clobbering existing `CODEX_CONFIG` entries.
    pub(crate) fn apply_compaction_env(
        command: &[String],
        pct: Option<u8>,
        window: Option<u64>,
        env: &mut BTreeMap<String, String>,
    ) {
        let pct = pct.map(|p| p.clamp(10, 99));
        let window = window.filter(|w| *w > 0);
        if pct.is_none() && window.is_none() {
            return;
        }
        let Some(first) = command.first() else { return };
        let joined = command.join(" ").to_ascii_lowercase();
        let bin = Path::new(first).file_stem().and_then(|s| s.to_str()).unwrap_or(first).to_ascii_lowercase();

        if bin.contains("claude") || joined.contains("claude-agent-acp") || joined.contains("claude-acp") {
            if let Some(p) = pct {
                env.entry("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".to_owned()).or_insert_with(|| p.to_string());
            }
            if let Some(w) = window {
                env.entry("CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_owned()).or_insert_with(|| w.to_string());
            }
            return;
        }
        if bin.contains("codex") || joined.contains("codex-acp") {
            let mut config = env
                .get("CODEX_CONFIG")
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({ "tools": { "update_plan": { "enabled": true } } }));
            if let Some(obj) = config.as_object_mut() {
                let tools = obj.entry("tools").or_insert_with(|| json!({}));
                if let Some(tools_obj) = tools.as_object_mut() {
                    tools_obj.entry("update_plan").or_insert_with(|| json!({ "enabled": true }));
                }
                match (window, pct) {
                    (Some(w), Some(p)) => {
                        let limit = (w as u128 * p as u128 / 100) as u64;
                        obj.entry("model_context_window").or_insert_with(|| json!(w));
                        obj.entry("model_auto_compact_token_limit").or_insert_with(|| json!(limit));
                    }
                    (Some(w), None) => {
                        obj.entry("model_auto_compact_token_limit").or_insert_with(|| json!(w));
                    }
                    (None, Some(_)) => {}
                    (None, None) => {}
                }
            }
            if let Ok(serialized) = serde_json::to_string(&config) {
                env.insert("CODEX_CONFIG".to_owned(), serialized);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_negotiates_standard_acp_and_antigravity_extensions_cleanly() {
        let standard = json!({
            "agentCapabilities": { "promptCapabilities": { "image": true } },
            "_meta": { "steering": { "supported": true } }
        });
        let d = Dialect::from_initialize(&standard);
        assert!(d.images);
        assert_eq!(d.steering, Steering::Request);
        assert_eq!(d.guessing, Guessing::InSession);
        assert!(!d.auto_routine_git);
        assert!(!d.append_meta_antigravity_prompt);
        assert!(!d.native_compact_rpc);
        assert!(!d.confirm_model_on_open);

        let with_compact = json!({
            "agentCapabilities": { "session": { "compaction": {} } }
        });
        assert!(Dialect::from_initialize(&with_compact).native_compact_rpc);

        let mut place = json!({ "cwd": "/tmp" });
        d.apply_system_prompt(&mut place, "be concise");
        assert!(place.get("_meta").is_none());
        assert_eq!(place["systemPrompt"]["content"][0]["text"], "be concise");

        let generic = json!({
            "agentCapabilities": { "promptCapabilities": { "image": false } }
        });
        let d_generic = Dialect::from_initialize(&generic);
        assert_eq!(d_generic.steering, Steering::Waits);
        assert_eq!(d_generic.guessing, Guessing::Off);
        assert!(!d_generic.images);

        let agy = json!({
            "agentCapabilities": {
                "_meta": { "antigravity": { "tier": true, "systemPrompt": { "append": true } } }
            }
        });
        let d_agy = Dialect::from_initialize(&agy);
        assert_eq!(d_agy.steering, Steering::Prompt);
        assert_eq!(d_agy.guessing, Guessing::Aside);
        assert!(d_agy.auto_routine_git);
        assert!(d_agy.append_meta_antigravity_prompt);
        assert!(d_agy.confirm_model_on_open);

        let mut place_agy = json!({ "cwd": "/tmp" });
        d_agy.apply_system_prompt(&mut place_agy, "be concise");
        assert_eq!(place_agy["_meta"]["antigravity"]["systemPrompt"]["append"], "be concise");
    }

    #[test]
    fn spawn_env_scopes_vendor_variables_only_to_matching_agents() {
        let claude = Dialect::spawn_env(&["claude-agent-acp".into()]);
        assert_eq!(claude, vec![("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1")]);

        let codex = Dialect::spawn_env(&["npx".into(), "@agentclientprotocol/codex-acp@2.12.1".into()]);
        assert_eq!(codex, vec![("CODEX_CONFIG", r#"{"tools":{"update_plan":{"enabled":true}}}"#)]);

        let droid = Dialect::spawn_env(&["droid".into(), "exec".into(), "--output-format".into(), "acp-daemon".into()]);
        assert_eq!(droid, vec![("DROID_DISABLE_AUTO_UPDATE", "true"), ("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false")]);

        assert!(Dialect::spawn_env(&["agy".into(), "acp".into()]).is_empty());
        assert!(Dialect::spawn_env(&["opencode".into(), "acp".into()]).is_empty());
        assert!(Dialect::spawn_env(&["gemini".into(), "--acp".into()]).is_empty());
        assert!(Dialect::spawn_env(&["android-helper".into()]).is_empty());
    }

    #[test]
    fn compaction_env_maps_claude_and_codex_thresholds_without_clobbering_defaults() {
        let mut claude_env = BTreeMap::new();
        Dialect::apply_compaction_env(&["claude-agent-acp".into()], Some(70), Some(1_000_000), &mut claude_env);
        assert_eq!(claude_env.get("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE").map(String::as_str), Some("70"));
        assert_eq!(claude_env.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW").map(String::as_str), Some("1000000"));

        // Explicit user env values take precedence over profile knobs.
        claude_env.insert("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(), "55".into());
        Dialect::apply_compaction_env(&["claude-agent-acp".into()], Some(80), None, &mut claude_env);
        assert_eq!(claude_env.get("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE").map(String::as_str), Some("55"));

        // Codex merges into CODEX_CONFIG while keeping `tools.update_plan.enabled`.
        let mut codex_env = BTreeMap::new();
        Dialect::apply_compaction_env(&["codex-acp".into()], Some(75), Some(400_000), &mut codex_env);
        let parsed: Value = serde_json::from_str(codex_env.get("CODEX_CONFIG").unwrap()).unwrap();
        assert_eq!(parsed["tools"]["update_plan"]["enabled"], true);
        assert_eq!(parsed["model_context_window"], 400_000);
        assert_eq!(parsed["model_auto_compact_token_limit"], 300_000);

        // Unrelated agents stay clean.
        let mut agy_env = BTreeMap::new();
        Dialect::apply_compaction_env(&["agy".into(), "acp".into()], Some(70), Some(1_000_000), &mut agy_env);
        assert!(agy_env.is_empty());
    }
}
