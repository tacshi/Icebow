//! Declarative `@role` definitions stored in `<GANNET_HOME>/roles.json`.
//!
//! On first load (when `roles.json` does not exist yet), Gannet seeds `roles.json` from
//! [`gannet_proto::built_in_role_templates`] (`reviewer` and `brainstormer`). After that,
//! `roles.json` is the single source of truth so users can freely edit, rename, or delete built-in
//! roles without them reappearing on restart, and restore defaults anytime.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use gannet_proto::{RoleSpec, built_in_role_templates, valid_role_handle};
use serde::{Deserialize, Serialize};

const FILE: &str = "roles.json";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolesFile {
    #[serde(default)]
    pub roles: BTreeMap<String, RoleSpec>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

fn seeded() -> RolesFile {
    RolesFile { roles: built_in_role_templates().into_iter().collect() }
}

/// Loads `<GANNET_HOME>/roles.json`, seeding it once with built-in templates when absent.
pub fn load(home: &Path) -> Result<RolesFile> {
    let at = path(home);
    if !at.is_file() {
        let defaults = seeded();
        // Best-effort persist so the file exists as the editable source of truth.
        let _ = save(home, &defaults);
        return Ok(defaults);
    }
    let text = std::fs::read_to_string(&at).with_context(|| format!("could not read {}", at.display()))?;
    serde_json::from_str(&text).with_context(|| format!("could not parse {}", at.display()))
}

pub fn save(home: &Path, file: &RolesFile) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    let at = path(home);
    let body = serde_json::to_string_pretty(file)?;
    std::fs::write(&at, format!("{body}\n")).with_context(|| format!("could not write {}", at.display()))
}

pub fn upsert(home: &Path, handle: &str, mut spec: RoleSpec) -> Result<RolesFile> {
    let handle = handle.trim().to_ascii_lowercase();
    if !valid_role_handle(&handle) {
        bail!(
            "Invalid role handle `{handle}` (use 1–32 lowercase ASCII letters, digits, '-' or '_', starting with a \
             letter, and not a session id like w12)."
        );
    }
    if spec.label.trim().is_empty() {
        let mut chars = handle.chars();
        spec.label = match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => handle.clone(),
        };
    } else {
        spec.label = spec.label.trim().to_owned();
    }
    spec.agent = spec.agent.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty());
    let mut file = load(home)?;
    file.roles.insert(handle, spec);
    save(home, &file)?;
    Ok(file)
}

pub fn remove(home: &Path, handle: &str) -> Result<RolesFile> {
    let handle = handle.trim().to_ascii_lowercase();
    let mut file = load(home)?;
    if file.roles.remove(&handle).is_none() {
        bail!("No role called `@{handle}`.");
    }
    save(home, &file)?;
    Ok(file)
}

/// Restores built-in templates into `roles.json` without removing custom roles, preserving any
/// previously configured `agent` on a built-in role.
pub fn restore_defaults(home: &Path) -> Result<RolesFile> {
    let mut file = load(home)?;
    for (handle, mut template) in built_in_role_templates() {
        if let Some(existing) = file.roles.get(&handle)
            && existing.agent.is_some()
        {
            template.agent = existing.agent.clone();
        }
        file.roles.insert(handle, template);
    }
    save(home, &file)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gannet_proto::{RoleAccess, RoleContextMode};

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gannet-roles-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn seeds_once_and_respects_deletions_without_reappearing() {
        let home = temp_home("seed");
        let loaded = load(&home).unwrap();
        assert!(loaded.roles.contains_key("reviewer"));
        assert!(loaded.roles.contains_key("brainstormer"));
        assert!(path(&home).is_file());

        // Delete built-in brainstormer; reloading must not resurrect it.
        remove(&home, "brainstormer").unwrap();
        let reloaded = load(&home).unwrap();
        assert!(reloaded.roles.contains_key("reviewer"));
        assert!(!reloaded.roles.contains_key("brainstormer"));

        // Configure reviewer agent and add a custom role.
        let mut rev = reloaded.roles["reviewer"].clone();
        rev.agent = Some("codex-acp".into());
        upsert(&home, "reviewer", rev).unwrap();
        upsert(
            &home,
            "security",
            RoleSpec {
                label: "Security".into(),
                agent: Some("claude-agent-acp".into()),
                access: RoleAccess::ReadOnly,
                context_mode: RoleContextMode::DiffAndGoal,
                system_prompt: "Audit for injection and auth bugs.".into(),
                default_ask: "Audit the changes for security vulnerabilities.".into(),
                ..RoleSpec::default()
            },
        )
        .unwrap();

        // Restore defaults brings brainstormer back, preserves reviewer's agent and custom security role.
        let restored = restore_defaults(&home).unwrap();
        assert!(restored.roles.contains_key("brainstormer"));
        assert_eq!(restored.roles["reviewer"].agent.as_deref(), Some("codex-acp"));
        assert!(restored.roles.contains_key("security"));

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn rejects_invalid_handles() {
        let home = temp_home("invalid");
        assert!(upsert(&home, "w42", RoleSpec::default()).is_err());
        assert!(upsert(&home, "main", RoleSpec::default()).is_err());
        assert!(upsert(&home, "Bad Name", RoleSpec::default()).is_err());
        let _ = std::fs::remove_dir_all(&home);
    }
}
