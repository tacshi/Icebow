//! `@provider` sidecar access, context packing modes, and deterministic provider handle derivation.

use serde::{Deserialize, Serialize};

/// Permission level enforced for a provider sidecar session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarAccess {
    /// Deterministic read-only mode: file reads, search, and read-only git commands are allowed;
    /// edits, file writes, and mutating commands are denied.
    #[default]
    ReadOnly,
    /// Full workspace permissions matching a normal session.
    Workspace,
}

impl SidecarAccess {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Workspace => "workspace",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "Read-only",
            Self::Workspace => "Workspace",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "read_only" | "read-only" | "readonly" | "ro" => Some(Self::ReadOnly),
            "workspace" | "rw" | "write" => Some(Self::Workspace),
            _ => None,
        }
    }
}

/// Curated context packed for a sidecar when invoked from a parent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidecarContextMode {
    /// Smart default: `DiffAndGoal` when the repository has uncommitted or untracked changes,
    /// `RepoOnly` when the repository is clean, and `RecentSummary` when there is no git repo.
    #[default]
    Auto,
    /// Parent's opening/latest goal plus current git status and diff.
    DiffAndGoal,
    /// Project/worktree folders and the user's prompt only.
    RepoOnly,
    /// Bounded recent transcript summary from the parent session.
    RecentSummary,
}

impl SidecarContextMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::DiffAndGoal => "diff_and_goal",
            Self::RepoOnly => "repo_only",
            Self::RecentSummary => "recent_summary",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::DiffAndGoal => "Diff + Goal",
            Self::RepoOnly => "Repo only",
            Self::RecentSummary => "Recent summary",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "" | "auto" | "smart" => Some(Self::Auto),
            "diff_and_goal" | "diff-and-goal" | "diff" => Some(Self::DiffAndGoal),
            "repo_only" | "repo-only" | "repo" => Some(Self::RepoOnly),
            "recent_summary" | "recent-summary" | "summary" => Some(Self::RecentSummary),
            _ => None,
        }
    }
}

fn is_reserved_or_session_handle(handle: &str) -> bool {
    if matches!(handle, "all" | "here" | "main" | "auto" | "custom") {
        return true;
    }
    crate::id::valid_session_id(handle)
}

/// Validates a `@handle` token: 1–32 lowercase ASCII chars starting with a letter, avoiding
/// session-id collisions (`w12`) and reserved handles.
pub fn valid_sidecar_handle(handle: &str) -> bool {
    if handle.is_empty() || handle.len() > 32 {
        return false;
    }
    let bytes = handle.as_bytes();
    bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !is_reserved_or_session_handle(handle)
}

/// Resolved `@handle` identity for one enabled provider/agent profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderHandle {
    pub agent_id: String,
    pub handle: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
            last_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace() || lower == '.')
            && !out.is_empty()
            && !last_dash
        {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 32 {
        out.truncate(32);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

fn strip_adapter_suffix(raw: &str) -> &str {
    for suffix in ["-agent-acp", "_agent_acp", "-acp", "_acp"] {
        if let Some(base) = raw.strip_suffix(suffix)
            && !base.is_empty()
        {
            return base;
        }
    }
    raw
}

fn ensure_valid_handle(candidate: String) -> String {
    if valid_sidecar_handle(&candidate) {
        return candidate;
    }
    let prefixed = if candidate.is_empty() {
        "agent".to_owned()
    } else if !candidate.as_bytes()[0].is_ascii_lowercase() {
        format!("agent-{candidate}")
    } else {
        format!("{candidate}-agent")
    };
    let mut trimmed = prefixed;
    if trimmed.len() > 32 {
        trimmed.truncate(32);
        while trimmed.ends_with('-') {
            trimmed.pop();
        }
    }
    if valid_sidecar_handle(&trimmed) { trimmed } else { "agent".to_owned() }
}

/// Derives the canonical `@handle` (without leading `@`) for an agent provider.
pub fn provider_handle(agent_id: &str, agent_name: &str) -> String {
    let id_lower = agent_id.trim().to_ascii_lowercase();
    match id_lower.as_str() {
        "claude-agent-acp" | "claude-acp" | "claude" => return "claude".to_owned(),
        "codex-acp" | "codex" => return "codex".to_owned(),
        "agy" | "antigravity" => return "agy".to_owned(),
        _ => {}
    }
    let stripped = slugify(strip_adapter_suffix(&id_lower));
    if valid_sidecar_handle(&stripped) {
        return stripped;
    }
    let from_name = slugify(agent_name);
    ensure_valid_handle(if !from_name.is_empty() { from_name } else { stripped })
}

/// Builds deduplicated [`ProviderHandle`] entries for a list of `(agent_id, agent_name)` pairs.
pub fn provider_handles<'a>(agents: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<ProviderHandle> {
    let mut out: Vec<ProviderHandle> = Vec::new();
    for (agent_id, agent_name) in agents {
        let base = provider_handle(agent_id, agent_name);
        let mut handle = base.clone();
        let mut suffix = 2usize;
        while out.iter().any(|existing| existing.handle == handle) {
            let tag = format!("-{suffix}");
            let mut prefix = base.clone();
            if prefix.len() + tag.len() > 32 {
                prefix.truncate(32 - tag.len());
                while prefix.ends_with('-') {
                    prefix.pop();
                }
            }
            handle = format!("{prefix}{tag}");
            suffix += 1;
        }
        let mut aliases = Vec::new();
        let mut push_alias = |raw: &str| {
            let trimmed = raw.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && trimmed != handle && !aliases.iter().any(|a| a == &trimmed) {
                aliases.push(trimmed);
            }
        };
        push_alias(agent_id);
        let id_stripped = slugify(strip_adapter_suffix(&agent_id.trim().to_ascii_lowercase()));
        push_alias(&id_stripped);
        let name_slug = slugify(agent_name);
        push_alias(&name_slug);
        // Its handle before Icebow called it by its command, which people and older hosts still say.
        if handle == "agy" {
            push_alias("antigravity");
        }
        out.push(ProviderHandle {
            agent_id: agent_id.trim().to_owned(),
            handle,
            name: agent_name.trim().to_owned(),
            aliases,
        });
    }
    out
}

/// Resolves a user-supplied provider query (handle, `@handle`, alias, agent ID, or display name)
/// against `handles`. With an `@`, a handle goes before another's ID, as one can be the other.
pub fn resolve_provider_handle<'a>(query: &str, handles: &'a [ProviderHandle]) -> Option<&'a ProviderHandle> {
    let q = query.trim().trim_start_matches('@').to_ascii_lowercase();
    if q.is_empty() {
        return None;
    }
    let by_handle = || handles.iter().find(|h| h.handle == q);
    let called = if query.trim().starts_with('@') { by_handle() } else { None };
    called
        .or_else(|| handles.iter().find(|h| h.handle == q || h.agent_id.eq_ignore_ascii_case(&q)))
        .or_else(|| handles.iter().find(|h| h.aliases.iter().any(|a| a == &q) || h.name.eq_ignore_ascii_case(&q)))
}

/// The one of `agents`, each with the id and name `named` gives, that `wanted` calls by id, name or
/// handle. An id or name goes before another's handle, unless `wanted` starts with `@`. `agents`
/// are all that are enabled, as a handle taken twice is numbered by their order.
pub fn find_provider<T>(
    agents: impl IntoIterator<Item = T>,
    wanted: &str,
    named: impl Fn(&T) -> (&str, &str),
) -> Option<T> {
    let wanted = wanted.trim();
    let mut agents: Vec<T> = agents.into_iter().collect();
    let called = |agent: &T| {
        let (id, name) = named(agent);
        id == wanted || name.eq_ignore_ascii_case(wanted)
    };
    let exact = if wanted.starts_with('@') { None } else { agents.iter().position(called) };
    let at = exact.or_else(|| {
        let handles = provider_handles(agents.iter().map(&named));
        let matched = resolve_provider_handle(wanted, &handles)?;
        handles.iter().position(|handle| handle == matched)
    })?;
    Some(agents.swap_remove(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_clean_provider_handles_for_builtin_and_custom_agents() {
        assert_eq!(provider_handle("claude-agent-acp", "Claude Code"), "claude");
        assert_eq!(provider_handle("codex-acp", "Codex"), "codex");
        assert_eq!(provider_handle("agy", "agy"), "agy");
        assert_eq!(provider_handle("gemini-acp", "Gemini CLI"), "gemini");
        assert_eq!(provider_handle("opencode", "OpenCode"), "opencode");
        assert_eq!(provider_handle("w12", "Work Profile"), "work-profile");
        assert_eq!(provider_handle("w-4k9m2x", "Work Profile"), "work-profile");
        assert!(!valid_sidecar_handle("w12"));
        assert!(!valid_sidecar_handle("w-4k9m2x"));
        assert_eq!(provider_handle("main", "My Custom"), "my-custom");
        assert!(valid_sidecar_handle(&provider_handle("123", "456")));
    }

    #[test]
    fn a_provider_is_found_by_id_name_or_handle_and_an_at_sign_means_its_handle() {
        let agents = [
            ("claude-agent-acp", "Claude Code"),
            ("codex-acp", "Codex"),
            ("w-4k9m2x", "Claude"),
            ("w-7p3q8r", "Codex"),
        ];
        let found = |wanted: &str| find_provider(agents, wanted, |agent| *agent).map(|(id, _)| id);
        for wanted in ["claude-agent-acp", "claude code", "@claude", " @Claude "] {
            assert_eq!(found(wanted), Some("claude-agent-acp"), "{wanted}");
        }
        assert_eq!(found("Claude"), Some("w-4k9m2x"), "a name goes before another's handle");
        assert_eq!((found("codex"), found("@codex")), (Some("codex-acp"), Some("codex-acp")));
        assert_eq!(found("@codex-2"), Some("w-7p3q8r"), "two of one name are told apart by handle");
        assert_eq!((found("heron"), found("@"), found("")), (None, None, None));
    }

    #[test]
    fn each_handle_told_finds_its_own_provider_though_it_is_another_ones_id_or_name() {
        let agents = [
            ("claude-agent-acp", "Claude Code"),
            ("codex-acp", "Codex"),
            ("codex.acp", "Codex at work"),
            ("codex", "Codex Local"),
            ("w-4k9m2x", "@claude"),
            ("w-7p3q8r", "Codex"),
        ];
        let handles = provider_handles(agents);
        assert_eq!(handles[2].handle, "codex-acp", "the ID of the one before it");
        for told in &handles {
            let wanted = format!("@{}", told.handle);
            assert_eq!(resolve_provider_handle(&wanted, &handles), Some(told), "{wanted}");
            let found = find_provider(agents, &wanted, |agent| *agent).map(|(id, _)| id);
            assert_eq!(found, Some(told.agent_id.as_str()), "{wanted}");
        }
        let bare = resolve_provider_handle("codex-acp", &handles).map(|told| told.agent_id.as_str());
        assert_eq!(bare, Some("codex-acp"), "without an @ it is the ID, as a kept choice is");
    }

    #[test]
    fn deduplicates_colliding_provider_handles_and_resolves_aliases() {
        let handles = provider_handles([
            ("claude-agent-acp", "Claude Code"),
            ("codex-acp", "Codex"),
            ("agy", "agy"),
            ("custom-codex", "Codex"),
            ("codex", "Codex Local"),
        ]);
        assert_eq!(handles[0].handle, "claude");
        assert_eq!(handles[1].handle, "codex");
        assert_eq!(handles[2].handle, "agy");
        assert_eq!(handles[3].handle, "custom-codex");
        assert_eq!(handles[4].handle, "codex-2");

        assert_eq!(resolve_provider_handle("@agy", &handles).map(|h| h.agent_id.as_str()), Some("agy"));
        assert_eq!(resolve_provider_handle("antigravity", &handles).map(|h| h.agent_id.as_str()), Some("agy"));
        assert_eq!(
            resolve_provider_handle("Claude Code", &handles).map(|h| h.agent_id.as_str()),
            Some("claude-agent-acp")
        );
        assert_eq!(resolve_provider_handle("codex-acp", &handles).map(|h| h.agent_id.as_str()), Some("codex-acp"));
        assert_eq!(resolve_provider_handle("@codex-2", &handles).map(|h| h.agent_id.as_str()), Some("codex"));
        assert_eq!(resolve_provider_handle("", &handles), None);
    }

    #[test]
    fn sidecar_access_and_context_mode_parse_round_trip() {
        assert_eq!(SidecarAccess::default(), SidecarAccess::ReadOnly);
        assert_eq!(SidecarAccess::parse("ro"), Some(SidecarAccess::ReadOnly));
        assert_eq!(SidecarAccess::parse("workspace"), Some(SidecarAccess::Workspace));

        assert_eq!(SidecarContextMode::default(), SidecarContextMode::Auto);
        assert_eq!(SidecarContextMode::parse("auto"), Some(SidecarContextMode::Auto));
        assert_eq!(SidecarContextMode::parse("diff"), Some(SidecarContextMode::DiffAndGoal));
        assert_eq!(SidecarContextMode::parse("repo"), Some(SidecarContextMode::RepoOnly));
        assert_eq!(SidecarContextMode::parse("summary"), Some(SidecarContextMode::RecentSummary));
    }
}
