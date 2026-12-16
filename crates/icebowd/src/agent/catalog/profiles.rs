//! Declarative Agent Profiles stored in `<ICEBOW_HOME>/profiles.json`.
//!
//! Profiles let users compose named agent variants using `extends` inheritance (targeting either
//! a built-in agent ID or another profile), custom environment overrides (e.g. proxy base URLs),
//! extra CLI arguments, default ACP options, delegation notes, and per-profile MCP tool scoping
//! (`disabled_tools`).

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const FILE: &str = "profiles.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfilesFile {
    #[serde(default)]
    pub profiles: BTreeMap<String, AgentProfile>,
}

/// One user-declared agent profile in `profiles.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentProfile {
    /// Human-readable display label shown in Settings and `list_computers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Parent agent ID (built-in ID such as `claude-agent-acp`, or another profile ID).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    /// Explicit command when not inheriting from `extends` (or replacing the parent command).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// Extra CLI arguments appended after the inherited or explicit command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Environment variables merged over parent profiles (`None` / `null` unsets an inherited key).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, Option<String>>,
    /// Default ACP session options (e.g. `model`, `reasoning`) merged over parent profiles.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub options: BTreeMap<String, String>,
    /// Icebow MCP tool names hidden and blocked for sessions using this profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// Short note describing when to pick this profile (surfaced to users and orchestrators).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Optional automatic compaction threshold as a percentage of the context window (`10..=99`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_pct: Option<u8>,
    /// Optional context window / auto-compact token limit override (e.g. `1_000_000` or `200_000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_window: Option<u64>,
}

/// Fully resolved profile ready to launch an ACP agent process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedProfile {
    pub id: String,
    pub name: String,
    pub base_agent: Option<String>,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub options: BTreeMap<String, String>,
    pub disabled_tools: Vec<String>,
    pub notes: Option<String>,
    pub auto_compact_pct: Option<u8>,
    pub auto_compact_window: Option<u64>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

pub fn load(home: &Path) -> Result<ProfilesFile> {
    let at = path(home);
    if !at.is_file() {
        return Ok(ProfilesFile::default());
    }
    let text = std::fs::read_to_string(&at).with_context(|| format!("could not read {}", at.display()))?;
    serde_json::from_str(&text).with_context(|| format!("could not parse {}", at.display()))
}

pub fn save(home: &Path, file: &ProfilesFile) -> Result<()> {
    static NEXT_TMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(home)
            .with_context(|| format!("could not make {}", home.display()))?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    let at = path(home);
    let seq = NEXT_TMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = home.join(format!("profiles.json.tmp.{}.{seq}", std::process::id()));
    let body = serde_json::to_string_pretty(file)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut out = opts.open(&tmp).with_context(|| format!("could not write {}", tmp.display()))?;
    std::io::Write::write_all(&mut out, format!("{body}\n").as_bytes())
        .with_context(|| format!("could not write {}", tmp.display()))?;
    drop(out);
    std::fs::rename(&tmp, &at).with_context(|| format!("could not replace {}", at.display()))
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && !matches!(id, "auto" | "custom")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl ProfilesFile {
    /// Resolves `id` by walking `extends` chains (with cycle detection) and resolving the base
    /// built-in agent command via `base_lookup`.
    pub(crate) fn resolve(
        &self,
        id: &str,
        base_lookup: impl Fn(&str) -> Option<(String, Vec<String>)>,
    ) -> Result<Option<ResolvedProfile>> {
        if !self.profiles.contains_key(id) {
            return Ok(None);
        }
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = id;
        let mut base_id: Option<String> = None;

        loop {
            if !seen.insert(cur.to_owned()) {
                bail!("Agent profile `{id}` has a cyclic `extends` chain involving `{cur}`.");
            }
            let Some(profile) = self.profiles.get(cur) else {
                base_id = Some(cur.to_owned());
                break;
            };
            chain.push((cur, profile));
            match profile.extends.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(parent) => cur = parent,
                None => break,
            }
        }

        // Apply from root ancestor down to the requested profile.
        chain.reverse();
        let mut command: Vec<String> = Vec::new();
        let mut base_name: Option<String> = None;
        if let Some(ref base) = base_id {
            let Some((name, cmd)) = base_lookup(base) else {
                bail!("Agent profile `{id}` extends `{base}`, which is not installed or known on this host.");
            };
            base_name = Some(name);
            command = cmd;
        }

        let mut env: BTreeMap<String, String> = BTreeMap::new();
        let mut options: BTreeMap<String, String> = BTreeMap::new();
        let mut disabled_tools: Vec<String> = Vec::new();
        let mut label: Option<String> = None;
        let mut notes: Option<String> = None;
        let mut auto_compact_pct: Option<u8> = None;
        let mut auto_compact_window: Option<u64> = None;

        for (_, profile) in &chain {
            if !profile.command.is_empty() {
                command = profile.command.clone();
            }
            if !profile.args.is_empty() {
                command.extend(profile.args.iter().cloned());
            }
            for (k, v) in &profile.env {
                match v {
                    Some(val) => {
                        env.insert(k.clone(), val.clone());
                    }
                    None => {
                        env.remove(k);
                    }
                }
            }
            for (k, v) in &profile.options {
                options.insert(k.clone(), v.clone());
            }
            for tool in &profile.disabled_tools {
                if !tool.trim().is_empty() && !disabled_tools.contains(tool) {
                    disabled_tools.push(tool.clone());
                }
            }
            if let Some(l) = profile.label.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                label = Some(l.to_owned());
            }
            if let Some(n) = profile.notes.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                notes = Some(n.to_owned());
            }
            if let Some(pct) = profile.auto_compact_pct {
                auto_compact_pct = Some(pct.clamp(10, 99));
            }
            if let Some(window) = profile.auto_compact_window.filter(|w| *w > 0) {
                auto_compact_window = Some(window);
            }
        }

        if command.is_empty() {
            bail!("Agent profile `{id}` has neither a `command` nor a resolvable `extends` base.");
        }

        let name = label.or(base_name).unwrap_or_else(|| id.to_owned());
        Ok(Some(ResolvedProfile {
            id: id.to_owned(),
            name,
            base_agent: base_id,
            command,
            env,
            options,
            disabled_tools,
            notes,
            auto_compact_pct,
            auto_compact_window,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(id: &str) -> Option<(String, Vec<String>)> {
        match id {
            "claude-agent-acp" => Some(("Claude Code".into(), vec!["claude-agent-acp".into()])),
            "codex-acp" => Some(("Codex".into(), vec!["codex-acp".into()])),
            _ => None,
        }
    }

    #[test]
    fn resolves_multi_level_inheritance_env_unsets_args_and_disabled_tools() {
        let json = r#"{
          "profiles": {
            "claude-proxy": {
              "label": "Claude Proxy",
              "extends": "claude-agent-acp",
              "env": {
                "ANTHROPIC_BASE_URL": "https://proxy.internal",
                "EXTRA_FLAG": "1"
              },
              "disabled_tools": ["start_session"],
              "options": { "model": "opus" },
              "auto_compact_pct": 65,
              "auto_compact_window": 1000000
            },
            "claude-worker": {
              "label": "Claude Worker",
              "extends": "claude-proxy",
              "args": ["--verbose"],
              "env": {
                "EXTRA_FLAG": null,
                "WORKER_ID": "w1"
              },
              "disabled_tools": ["message_session"],
              "options": { "model": "sonnet" },
              "notes": "Read-only triage worker",
              "auto_compact_pct": 75
            }
          }
        }"#;
        let file: ProfilesFile = serde_json::from_str(json).unwrap();
        let resolved = file.resolve("claude-worker", builtin).unwrap().unwrap();
        assert_eq!(resolved.name, "Claude Worker");
        assert_eq!(resolved.base_agent.as_deref(), Some("claude-agent-acp"));
        assert_eq!(resolved.command, vec!["claude-agent-acp", "--verbose"]);
        assert_eq!(resolved.env.get("ANTHROPIC_BASE_URL").map(String::as_str), Some("https://proxy.internal"));
        assert_eq!(resolved.env.get("WORKER_ID").map(String::as_str), Some("w1"));
        assert!(!resolved.env.contains_key("EXTRA_FLAG"), "null env value must unset inherited key");
        assert_eq!(resolved.disabled_tools, vec!["start_session", "message_session"]);
        assert_eq!(resolved.options.get("model").map(String::as_str), Some("sonnet"));
        assert_eq!(resolved.notes.as_deref(), Some("Read-only triage worker"));
        assert_eq!(resolved.auto_compact_pct, Some(75));
        assert_eq!(resolved.auto_compact_window, Some(1_000_000));
    }

    #[test]
    fn detects_cyclic_extends_and_missing_base() {
        let cyclic: ProfilesFile =
            serde_json::from_str(r#"{"profiles":{"a":{"extends":"b"},"b":{"extends":"a"}}}"#).unwrap();
        let err = cyclic.resolve("a", builtin).unwrap_err();
        assert!(format!("{err:#}").contains("cyclic"), "{err:#}");

        let missing: ProfilesFile =
            serde_json::from_str(r#"{"profiles":{"orphan":{"extends":"does-not-exist"}}}"#).unwrap();
        assert!(missing.resolve("orphan", builtin).is_err());
    }

    #[test]
    fn standalone_command_profile_and_disk_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("icebow-profiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let mut file = ProfilesFile::default();
        file.profiles.insert(
            "local-custom".into(),
            AgentProfile {
                label: Some("My Custom ACP".into()),
                command: vec!["my-agent".into(), "--acp".into()],
                ..AgentProfile::default()
            },
        );
        save(&tmp, &file).unwrap();
        let loaded = load(&tmp).unwrap();
        let resolved = loaded.resolve("local-custom", builtin).unwrap().unwrap();
        assert_eq!(resolved.name, "My Custom ACP");
        assert_eq!(resolved.command, vec!["my-agent", "--acp"]);
        assert_eq!(resolved.base_agent, None);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
