//! Isolates ACP capability detection and vendor-specific protocol/environment quirks away from
//! the core JSON-RPC transport in [`super::acp`].

pub(super) mod antigravity;
pub(crate) mod memory;

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use super::permits::Shell;

/// What a client asks for the sessions of subagents with, and what an agent that tells of them beside
/// ACP offers, as OpenCode does.
pub(super) const CHILD_SESSION_UPDATES: &str = "opencode/child-session-updates";

/// How an agent hears what the person says while its turn runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Steering {
    /// It does not: what is said waits for the turn to end.
    #[default]
    Waits,
    /// Through `_session/steering` (e.g., Claude Code and Codex ACP adapters).
    Request,
    /// Through a prompt of its own (Antigravity, or ACP v2 agents without `_session/steering`
    /// such as Claude Code): sending `session/prompt` while a turn runs steers the active turn.
    Prompt,
}

/// How an agent tells of its subagents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SubagentFeed {
    /// As ACP v2 does, or by the calls that start them alone.
    #[default]
    Acp,
    /// When each starts and ends, beside ACP.
    GrokBuild,
    /// What each does in a session of its own, beside ACP.
    OpenCode,
    /// In the agent's own session, marked with the call that started each.
    QwenCode,
    /// Not at all: only its logs do.
    KimiCode,
}

impl SubagentFeed {
    fn of(agent: &Value) -> Self {
        if agent["_meta"]["grokShell"] == true {
            return Self::GrokBuild;
        }
        if agent["agentCapabilities"]["_meta"][CHILD_SESSION_UPDATES] == true {
            return Self::OpenCode;
        }
        match agent["agentInfo"]["name"].as_str() {
            Some("qwen-code") => Self::QwenCode,
            Some("Kimi Code CLI") => Self::KimiCode,
            _ => Self::Acp,
        }
    }
}

/// Negotiated protocol dialect for one connected ACP agent process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Dialect {
    /// Negotiated ACP wire protocol version (`1` for ACP v1, `2` for ACP v2).
    pub(super) protocol_version: u64,
    pub(super) images: bool,
    pub(super) steering: Steering,
    /// Whether the connected agent is Antigravity (`agy`).
    pub(super) is_antigravity: bool,
    /// Whether the agent runs commands in PowerShell (`pwsh`) on Windows, as Antigravity and Codex do.
    pub(super) powershell_on_windows: bool,
    /// Whether the agent expects appended system prompt words under `_meta.antigravity` in
    /// addition to standard ACP `systemPrompt`.
    pub(super) append_meta_antigravity_prompt: bool,
    /// Whether the agent takes appended system prompt words as `_meta.rules`, as Grok Build does in
    /// place of ACP `systemPrompt`.
    pub(super) append_meta_rules: bool,
    pub(super) subagent_feed: SubagentFeed,
    /// Whether the agent advertised native `session/compact` RPC support in `agentCapabilities`
    /// (ACP v1) or `capabilities` (ACP v2).
    pub(super) native_compact_rpc: bool,
    /// Whether a newly opened (`session/new`) session should explicitly confirm its model via
    /// `session/set_config_option` / `session/set_model` even when the reported `currentValue`
    /// already matches, guarding against cold-start executor races (such as Antigravity's
    /// `plan model not specified`).
    pub(super) confirm_model_on_open: bool,
}

pub(super) fn is_claude_command(command: &[String]) -> bool {
    let Some(first) = command.first() else { return false };
    let joined = command.join(" ").to_ascii_lowercase();
    let bin = Path::new(first).file_stem().and_then(|s| s.to_str()).unwrap_or(first).to_ascii_lowercase();
    bin.contains("claude") || joined.contains("claude-agent-acp") || joined.contains("claude-acp")
}

fn is_codex_command(command: &[String]) -> bool {
    let Some(first) = command.first() else { return false };
    let joined = command.join(" ").to_ascii_lowercase();
    let bin = Path::new(first).file_stem().and_then(|s| s.to_str()).unwrap_or(first).to_ascii_lowercase();
    bin.contains("codex") || joined.contains("codex-acp")
}

const CLAUDE_COMPACT_WINDOW: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
const CLAUDE_COMPACT_PCT: &str = "CLAUDE_AUTOCOMPACT_PCT_OVERRIDE";

const AGY_COMPACT_AT: &str = "AGY_CLI_AUTO_COMPACT_OVERRIDE";
const CODEX_COMPACT_AT: &str = "model_auto_compact_token_limit";

/// Whether the person chose where this agent compacts: in an environment, or in the agent's own
/// settings. A limit Icebow hands the agent would go before that choice.
fn compacts_as_chosen(command: &[String], env: &BTreeMap<String, String>) -> bool {
    let in_env = |keys: &[&str]| keys.iter().any(|key| env.contains_key(*key) || std::env::var_os(key).is_some());
    let saved = |folder_key: &str, folder: &str, file: &str, keys: &[&str]| {
        env.get(folder_key)
            .map(PathBuf::from)
            .or_else(|| std::env::var_os(folder_key).map(PathBuf::from))
            .or_else(|| crate::projects::home_dir().map(|home| home.join(folder)))
            .and_then(|folder| std::fs::read_to_string(folder.join(file)).ok())
            .is_some_and(|settings| keys.iter().any(|key| settings.contains(key)))
    };
    if is_antigravity_command(command) {
        in_env(&[AGY_COMPACT_AT])
    } else if is_claude_command(command) {
        in_env(&[CLAUDE_COMPACT_WINDOW, CLAUDE_COMPACT_PCT])
            || saved(
                "CLAUDE_CONFIG_DIR",
                ".claude",
                "settings.json",
                &["autoCompactWindow", CLAUDE_COMPACT_WINDOW, CLAUDE_COMPACT_PCT],
            )
    } else {
        is_codex_command(command) && saved("CODEX_HOME", ".codex", "config.toml", &[CODEX_COMPACT_AT])
    }
}

fn is_antigravity_command(command: &[String]) -> bool {
    command
        .first()
        .and_then(|program| Path::new(program).file_stem())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("agy"))
}

/// Where macOS looks for `git`, `clang` and the like, ahead of what `xcode-select` was set to.
const DEVELOPER_DIR: &str = "DEVELOPER_DIR";

/// The developer tools `xcode-select` picks on this Mac; none without any, or when Icebow's own
/// environment names some, which its agents get as it is.
#[cfg(target_os = "macos")]
fn developer_dir() -> Option<OsString> {
    if std::env::var_os(DEVELOPER_DIR).is_some() {
        return None;
    }
    let asked = std::process::Command::new("/usr/bin/xcode-select")
        .arg("-p")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|asked| asked.status.success())?;
    let at = String::from_utf8(asked.stdout).ok()?;
    let at = at.trim_end();
    Path::new(at).is_dir().then(|| at.into())
}

#[cfg(not(target_os = "macos"))]
fn developer_dir() -> Option<OsString> {
    None
}

fn ensure_codex_update_plan(config: &mut Value) {
    if let Some(obj) = config.as_object_mut() {
        let tools = obj.entry("tools").or_insert_with(|| json!({}));
        if let Some(tools_obj) = tools.as_object_mut() {
            tools_obj.entry("update_plan").or_insert_with(|| json!({ "enabled": true }));
        }
    }
}

impl Dialect {
    /// Whether this connection negotiated ACP v2 (or newer).
    pub(super) fn is_v2(&self) -> bool {
        self.protocol_version >= 2
    }

    /// The shell the agent runs `call` in on this computer: the one the tool is named for, else the one
    /// the agent uses.
    pub(super) fn shell_of(&self, call: &Value) -> Shell {
        self.shell_on(cfg!(windows), call)
    }

    fn shell_on(&self, windows: bool, call: &Value) -> Shell {
        let named = call["_meta"]["claudeCode"]["toolName"].as_str().or_else(|| call["name"].as_str());
        match named.unwrap_or_default().to_ascii_lowercase().as_str() {
            "powershell" | "pwsh" => Shell::Pwsh,
            "bash" | "zsh" | "sh" => Shell::Posix,
            _ if !windows => Shell::Posix,
            _ if self.powershell_on_windows => Shell::Pwsh,
            _ => Shell::Either,
        }
    }

    /// Derives the negotiated dialect solely from the agent's `initialize` response.
    pub(super) fn from_initialize(agent: &Value) -> Self {
        let protocol_version = agent["protocolVersion"].as_u64().unwrap_or(1);
        let caps = if agent["capabilities"].is_object() { &agent["capabilities"] } else { &agent["agentCapabilities"] };
        let agy_meta = &caps["_meta"]["antigravity"];
        let is_antigravity = agy_meta.is_object();
        let is_codex =
            agent["agentInfo"]["name"].as_str().is_some_and(|name| name.to_ascii_lowercase().contains("codex"));
        let steering =
            if agent["_meta"]["steering"]["supported"] == true || caps["_meta"]["steering"]["supported"] == true {
                Steering::Request
            } else if is_antigravity || protocol_version >= 2 {
                Steering::Prompt
            } else {
                Steering::Waits
            };
        let subagent_feed = SubagentFeed::of(agent);
        let native_compact_rpc = caps["session"]["compaction"].is_object()
            || caps["sessionCapabilities"]["compaction"].is_object()
            || caps["session"]["compact"].is_object()
            || caps["sessionCapabilities"]["compact"].is_object();
        let images = caps["promptCapabilities"]["image"] == true
            || caps["session"]["prompt"]["image"] == true
            || caps["session"]["prompt"]["image"].is_object();
        Self {
            protocol_version,
            images,
            steering,
            is_antigravity,
            powershell_on_windows: is_antigravity || is_codex,
            append_meta_antigravity_prompt: agy_meta["systemPrompt"]["append"] == true,
            append_meta_rules: subagent_feed == SubagentFeed::GrokBuild,
            subagent_feed,
            native_compact_rpc,
            confirm_model_on_open: is_antigravity,
        }
    }

    /// Appends Icebow's system instructions to `session/new` params using standard ACP
    /// `systemPrompt` plus any negotiated dialect extension.
    pub(super) fn apply_system_prompt(&self, place: &mut Value, told: &str) {
        place["systemPrompt"] = json!({ "mode": "append", "content": [{ "type": "text", "text": told }] });
        if self.append_meta_antigravity_prompt {
            place["_meta"]["antigravity"]["systemPrompt"]["append"] = json!(told);
        }
        if self.append_meta_rules {
            place["_meta"]["rules"] = json!(told);
        }
    }

    /// Vendor-specific environment variables scoped strictly to the agent being spawned, avoiding
    /// cross-vendor env pollution for unrelated ACP servers.
    pub(super) fn spawn_env(command: &[String]) -> Vec<(&'static str, &'static str)> {
        let Some(first) = command.first() else { return Vec::new() };
        let joined = command.join(" ").to_ascii_lowercase();
        let bin = Path::new(first).file_stem().and_then(|s| s.to_str()).unwrap_or(first).to_ascii_lowercase();

        let mut env = Vec::new();
        if is_claude_command(command) {
            env.push(("CLAUDE_CODE_ENABLE_TODO_TOOLS", "1"));
        }
        if is_codex_command(command) {
            env.push(("CODEX_CONFIG", r#"{"tools":{"update_plan":{"enabled":true}}}"#));
        }
        if bin == "droid" || bin.ends_with("-droid") || joined.contains("factory-droid") {
            env.push(("DROID_DISABLE_AUTO_UPDATE", "true"));
            env.push(("FACTORY_DROID_AUTO_UPDATE_ENABLED", "false"));
        }
        if bin == "grok" || joined.contains("@xai-official/grok") {
            env.push(("GROK_DISABLE_AUTOUPDATER", "1"));
        }
        env
    }

    /// Merges vendor defaults from [`Self::spawn_env`] with caller-provided `extra` env vars.
    ///
    /// Antigravity is also told where the developer tools are: its sandbox keeps `git` and the
    /// other tools macOS finds through `xcode-select` from reading the link that says so.
    ///
    /// Caller keys take precedence over defaults, except Codex's `CODEX_CONFIG` JSON object is
    /// merged so custom user settings never silently drop `tools.update_plan.enabled` unless the
    /// user explicitly configured `tools.update_plan`.
    pub(super) fn merge_spawn_env(command: &[String], extra: &[(&str, OsString)]) -> Vec<(String, OsString)> {
        let mut merged: BTreeMap<String, OsString> =
            Self::spawn_env(command).into_iter().map(|(k, v)| (k.to_owned(), OsString::from(v))).collect();
        if is_antigravity_command(command)
            && let Some(tools) = developer_dir()
        {
            merged.insert(DEVELOPER_DIR.to_owned(), tools);
        }
        let codex = is_codex_command(command);
        for (k, v) in extra {
            if codex
                && *k == "CODEX_CONFIG"
                && let Some(raw) = v.to_str()
                && let Ok(mut parsed) = serde_json::from_str::<Value>(raw)
                && parsed.is_object()
            {
                ensure_codex_update_plan(&mut parsed);
                if let Ok(serialized) = serde_json::to_string(&parsed) {
                    merged.insert((*k).to_owned(), OsString::from(serialized));
                    continue;
                }
            }
            merged.insert((*k).to_owned(), v.clone());
        }
        merged.into_iter().collect()
    }

    /// Injects provider-specific automatic compaction thresholds into `env`: those a profile asks
    /// for, else the host's own `compact_at` (in tokens) when the person did not choose one for the
    /// agent itself. With neither, every agent compacts where it does by itself. Never overrides
    /// explicit user env keys or clobbers existing `CODEX_CONFIG` entries.
    pub(crate) fn apply_compaction_env(
        command: &[String],
        pct: Option<u8>,
        window: Option<u64>,
        compact_at: Option<u64>,
        env: &mut BTreeMap<String, String>,
    ) {
        let pct = pct.map(|p| p.clamp(10, 99));
        let window = window
            .filter(|w| *w > 0)
            .or_else(|| compact_at.filter(|_| pct.is_none() && !compacts_as_chosen(command, env)));
        if pct.is_none() && window.is_none() {
            return;
        }
        if is_antigravity_command(command) {
            let limit = match (window, pct) {
                (Some(w), p) => (u128::from(w) * u128::from(p.unwrap_or(100)) / 100).to_string(),
                (None, Some(p)) => format!("{p}%"),
                (None, None) => return,
            };
            env.entry(AGY_COMPACT_AT.to_owned()).or_insert(limit);
            return;
        }
        if is_claude_command(command) {
            if let Some(p) = pct {
                env.entry(CLAUDE_COMPACT_PCT.to_owned()).or_insert_with(|| p.to_string());
            }
            if let Some(w) = window {
                env.entry(CLAUDE_COMPACT_WINDOW.to_owned()).or_insert_with(|| w.to_string());
            }
            return;
        }
        if is_codex_command(command) {
            let mut config = env
                .get("CODEX_CONFIG")
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({ "tools": { "update_plan": { "enabled": true } } }));
            ensure_codex_update_plan(&mut config);
            if let Some(obj) = config.as_object_mut() {
                match (window, pct) {
                    (Some(w), Some(p)) => {
                        let limit = (w as u128 * p as u128 / 100) as u64;
                        obj.entry("model_context_window").or_insert_with(|| json!(w));
                        obj.entry(CODEX_COMPACT_AT).or_insert_with(|| json!(limit));
                    }
                    (Some(w), None) => {
                        obj.entry(CODEX_COMPACT_AT).or_insert_with(|| json!(w));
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
        assert!(!d.powershell_on_windows);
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
        assert!(!d_generic.images);

        let agy = json!({
            "agentCapabilities": {
                "_meta": { "antigravity": { "tier": true, "systemPrompt": { "append": true } } }
            }
        });
        let d_agy = Dialect::from_initialize(&agy);
        assert_eq!(d_agy.steering, Steering::Prompt);
        assert!(d_agy.powershell_on_windows);
        assert!(d_agy.append_meta_antigravity_prompt);
        assert!(d_agy.confirm_model_on_open);

        let opencode = json!({ "agentCapabilities": { "_meta": { "opencode/child-session-updates": true } } });
        assert_eq!(Dialect::from_initialize(&opencode).subagent_feed, SubagentFeed::OpenCode);
        assert_eq!(d_agy.subagent_feed, SubagentFeed::Acp);
        let named = |name: &str| Dialect::from_initialize(&json!({ "agentInfo": { "name": name } })).subagent_feed;
        assert_eq!(named("qwen-code"), SubagentFeed::QwenCode);
        assert_eq!(named("Kimi Code CLI"), SubagentFeed::KimiCode);
        assert_eq!(named("gemini-cli"), SubagentFeed::Acp);

        let call = |name: &str| json!({ "name": name });
        let claude = json!({ "_meta": { "claudeCode": { "toolName": "PowerShell" } } });
        for windows in [true, false] {
            assert_eq!(d.shell_on(windows, &claude), Shell::Pwsh, "the tool says which");
            assert_eq!(d.shell_on(windows, &call("Bash")), Shell::Posix);
            assert_eq!(d_agy.shell_on(windows, &call("Bash")), Shell::Posix);
        }
        let codex = Dialect::from_initialize(&json!({ "agentInfo": { "name": "codex-acp" } }));
        for agent in [&d_agy, &codex] {
            assert_eq!(agent.shell_on(true, &call("run_command")), Shell::Pwsh);
            assert_eq!(agent.shell_on(false, &call("run_command")), Shell::Posix);
        }
        assert_eq!(d_generic.shell_on(true, &call("shell")), Shell::Either);

        let grok = Dialect::from_initialize(&json!({ "_meta": { "grokShell": true } }));
        let mut place_grok = json!({ "cwd": "/tmp" });
        grok.apply_system_prompt(&mut place_grok, "be concise");
        assert_eq!(place_grok["_meta"]["rules"], "be concise");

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
        Dialect::apply_compaction_env(&["claude-agent-acp".into()], Some(70), Some(1_000_000), None, &mut claude_env);
        assert_eq!(claude_env.get("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE").map(String::as_str), Some("70"));
        assert_eq!(claude_env.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW").map(String::as_str), Some("1000000"));

        // Explicit user env values take precedence over profile knobs.
        claude_env.insert("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE".into(), "55".into());
        Dialect::apply_compaction_env(&["claude-agent-acp".into()], Some(80), None, Some(200_000), &mut claude_env);
        assert_eq!(claude_env.get("CLAUDE_AUTOCOMPACT_PCT_OVERRIDE").map(String::as_str), Some("55"));

        // Claude Code compacts where the host says unless the person chose in its own settings.
        let folder = std::env::temp_dir().join(format!("icebow-claude-compact-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let window_with = |settings: &str| {
            std::fs::write(folder.join("settings.json"), settings).unwrap();
            let mut env = BTreeMap::from([("CLAUDE_CONFIG_DIR".to_owned(), folder.to_string_lossy().into_owned())]);
            Dialect::apply_compaction_env(&["claude-agent-acp".into()], None, None, Some(200_000), &mut env);
            env.remove(CLAUDE_COMPACT_WINDOW)
        };
        assert_eq!(window_with(r#"{ "model": "opus" }"#).as_deref(), Some("200000"));
        assert_eq!(window_with(r#"{ "autoCompactWindow": 500000 }"#), None);

        // So does Codex.
        let codex_with = |config: &str| {
            std::fs::write(folder.join("config.toml"), config).unwrap();
            let mut env = BTreeMap::from([("CODEX_HOME".to_owned(), folder.to_string_lossy().into_owned())]);
            Dialect::apply_compaction_env(&["codex-acp".into()], None, None, Some(200_000), &mut env);
            env.remove("CODEX_CONFIG").map(|raw| serde_json::from_str::<Value>(&raw).unwrap())
        };
        let limited = codex_with("model = \"gpt\"").unwrap();
        assert_eq!(limited["model_auto_compact_token_limit"], 200_000);
        assert_eq!(limited["tools"]["update_plan"]["enabled"], true);
        assert_eq!(codex_with("model_auto_compact_token_limit = 150000"), None);
        let _ = std::fs::remove_dir_all(&folder);

        // Codex merges into CODEX_CONFIG while keeping `tools.update_plan.enabled`.
        let mut codex_env = BTreeMap::new();
        Dialect::apply_compaction_env(&["codex-acp".into()], Some(75), Some(400_000), None, &mut codex_env);
        let parsed: Value = serde_json::from_str(codex_env.get("CODEX_CONFIG").unwrap()).unwrap();
        assert_eq!(parsed["tools"]["update_plan"]["enabled"], true);
        assert_eq!(parsed["model_context_window"], 400_000);
        assert_eq!(parsed["model_auto_compact_token_limit"], 300_000);

        // Antigravity takes one threshold: a token count, or a share of the model's window.
        let agy = |pct, window| {
            let mut env = BTreeMap::new();
            Dialect::apply_compaction_env(
                &["C:/agents/agy/agy.exe".into(), "acp".into()],
                pct,
                window,
                Some(200_000),
                &mut env,
            );
            env.remove(AGY_COMPACT_AT)
        };
        assert_eq!(agy(None, None).as_deref(), Some("200000"), "it compacts where the host says");
        let mut own = BTreeMap::from([(AGY_COMPACT_AT.to_owned(), "600K".to_owned())]);
        Dialect::apply_compaction_env(&["agy".into(), "acp".into()], None, None, Some(200_000), &mut own);
        assert_eq!(own[AGY_COMPACT_AT], "600K", "the person's own threshold stands");
        let mut left = BTreeMap::new();
        for agent in ["agy", "claude-agent-acp", "codex-acp", "opencode"] {
            Dialect::apply_compaction_env(&[agent.into()], None, None, None, &mut left);
            assert!(left.is_empty(), "{agent} compacts by itself when nobody set a limit");
        }
        assert_eq!(agy(Some(70), Some(1_000_000)).as_deref(), Some("700000"));
        assert_eq!(agy(None, Some(200_000)).as_deref(), Some("200000"));
        assert_eq!(agy(Some(20), None).as_deref(), Some("20%"));

        // Unrelated agents stay clean.
        let mut other_env = BTreeMap::new();
        Dialect::apply_compaction_env(
            &["opencode".into(), "acp".into()],
            Some(70),
            Some(1_000_000),
            Some(200_000),
            &mut other_env,
        );
        assert!(other_env.is_empty());
    }

    #[test]
    fn dialect_negotiates_acp_v2_capabilities_and_merges_codex_config_without_clobbering_update_plan() {
        let v2 = json!({
            "protocolVersion": 2,
            "capabilities": {
                "session": {
                    "prompt": { "image": true },
                    "compaction": {}
                }
            },
            "info": { "name": "@agentclientprotocol/claude-agent-acp", "version": "0.117.1" }
        });
        let d = Dialect::from_initialize(&v2);
        assert!(d.is_v2());
        assert_eq!(d.protocol_version, 2);
        assert!(d.images);
        assert!(d.native_compact_rpc);
        assert_eq!(d.steering, Steering::Prompt, "ACP v2 agents without _meta.steering steer via session/prompt");

        let v2_with_meta_steering = json!({
            "protocolVersion": 2,
            "capabilities": { "session": { "prompt": { "image": {} } } },
            "_meta": { "steering": { "supported": true } }
        });
        assert_eq!(Dialect::from_initialize(&v2_with_meta_steering).steering, Steering::Request);

        let v2_caps_meta_steering = json!({
            "protocolVersion": 2,
            "capabilities": {
                "session": { "prompt": { "image": {} } },
                "_meta": { "steering": { "supported": true } }
            }
        });
        assert_eq!(Dialect::from_initialize(&v2_caps_meta_steering).steering, Steering::Request);

        let v2_obj_image = json!({
            "protocolVersion": 2,
            "capabilities": { "session": { "prompt": { "image": {} } } }
        });
        assert!(Dialect::from_initialize(&v2_obj_image).images);

        let v1 = json!({ "protocolVersion": 1, "agentCapabilities": {} });
        let d_v1 = Dialect::from_initialize(&v1);
        assert!(!d_v1.is_v2());
        assert_eq!(d_v1.steering, Steering::Waits);

        // Only Antigravity's sandbox hides what `xcode-select` was set to, and a profile's own choice wins.
        let agy = ["agy".to_owned(), "acp".to_owned()];
        let tools = |command: &[String], extra: &[(&str, OsString)]| {
            Dialect::merge_spawn_env(command, extra)
                .into_iter()
                .find(|(name, _)| name == DEVELOPER_DIR)
                .map(|(_, at)| at)
        };
        assert_eq!(tools(&agy, &[]), developer_dir());
        assert_eq!(tools(&agy, &[(DEVELOPER_DIR, "/mine".into())]), Some("/mine".into()));
        assert_eq!(tools(&["codex-acp".to_owned()], &[]), None);

        // Custom profile CODEX_CONFIG without compaction thresholds must preserve `tools.update_plan.enabled`.
        let cmd = vec!["codex-acp".to_owned()];
        let extra = vec![("CODEX_CONFIG", OsString::from(r#"{"model_reasoning_effort":"high"}"#))];
        let merged: BTreeMap<String, OsString> = Dialect::merge_spawn_env(&cmd, &extra).into_iter().collect();
        let parsed: Value = serde_json::from_str(merged["CODEX_CONFIG"].to_str().unwrap()).unwrap();
        assert_eq!(parsed["model_reasoning_effort"], "high");
        assert_eq!(parsed["tools"]["update_plan"]["enabled"], true);

        // Explicit user override of `tools.update_plan.enabled` is respected.
        let explicit_off = vec![("CODEX_CONFIG", OsString::from(r#"{"tools":{"update_plan":{"enabled":false}}}"#))];
        let merged_off: BTreeMap<String, OsString> =
            Dialect::merge_spawn_env(&cmd, &explicit_off).into_iter().collect();
        let parsed_off: Value = serde_json::from_str(merged_off["CODEX_CONFIG"].to_str().unwrap()).unwrap();
        assert_eq!(parsed_off["tools"]["update_plan"]["enabled"], false);
    }
}
