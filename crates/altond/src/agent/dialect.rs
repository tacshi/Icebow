//! Isolates ACP capability detection and vendor-specific protocol/environment quirks away from
//! the core JSON-RPC transport in [`super::acp`].

use std::path::Path;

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
pub(super) struct Dialect {
    pub images: bool,
    pub steering: Steering,
    pub guessing: Guessing,
    /// Whether routine non-destructive git/gh commands auto-allow even if the agent does not
    /// advertise `allow_once`-only options.
    pub auto_routine_git: bool,
    /// Whether the agent expects appended system prompt words under `_meta.antigravity` in
    /// addition to standard ACP `systemPrompt`.
    pub append_meta_antigravity_prompt: bool,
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
        Self {
            images: agent["agentCapabilities"]["promptCapabilities"]["image"] == true,
            steering,
            guessing,
            auto_routine_git: is_antigravity,
            append_meta_antigravity_prompt: agy_meta["systemPrompt"]["append"] == true,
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
}
