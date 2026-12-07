//! Declarative `@role` definitions stored in `<ALTON_HOME>/roles.json`.
//!
//! On first load (when `roles.json` does not exist yet), Alton seeds `roles.json` from
//! [`alton_proto::built_in_role_templates`] (`reviewer`, `brainstormer`, and `debugger`). After that,
//! `roles.json` is the single source of truth so users can freely edit, rename, or delete built-in
//! roles without them reappearing on restart, and restore defaults anytime.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use alton_proto::{RoleSpec, RoleSyncEntry, SharedConfig, built_in_role_templates, valid_role_handle};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

const FILE: &str = "roles.json";

/// Per-handle LWW sync metadata stored alongside `roles` in `roles.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleSyncMeta {
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolesFile {
    #[serde(default)]
    pub roles: BTreeMap<String, RoleSpec>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sync: BTreeMap<String, RoleSyncMeta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seeded_builtins: Vec<String>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |since| (since.as_millis() as u64).max(1))
}

fn bump_ms(prev: u64) -> u64 {
    now_ms().max(prev.saturating_add(1))
}

fn normalize_spec(handle: &str, mut spec: RoleSpec) -> RoleSpec {
    if spec.label.trim().is_empty() {
        let mut chars = handle.chars();
        spec.label = match chars.next() {
            Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
            None => handle.to_owned(),
        };
    } else {
        spec.label = spec.label.trim().to_owned();
    }
    spec.agent = spec.agent.map(|a| a.trim().to_owned()).filter(|a| !a.is_empty());
    if spec.agent.is_some() {
        spec.model = spec.model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        spec.effort = spec.effort.map(|e| e.trim().to_owned()).filter(|e| !e.is_empty());
    } else {
        spec.model = None;
        spec.effort = None;
    }
    spec
}

pub fn path(home: &Path) -> PathBuf {
    home.join(FILE)
}

/// Original v0 built-ins that were already seeded in `roles.json` files created before
/// `seeded_builtins` tracking existed.
const LEGACY_SEEDED_BUILTINS: &[&str] = &["reviewer", "brainstormer"];

fn seeded() -> RolesFile {
    let templates = built_in_role_templates();
    let seeded_builtins = templates.iter().map(|(h, _)| h.clone()).collect();
    RolesFile { roles: templates.into_iter().collect(), sync: BTreeMap::new(), seeded_builtins }
}

fn migrate_new_builtins(file: &mut RolesFile) -> bool {
    let mut changed = false;
    for legacy in LEGACY_SEEDED_BUILTINS {
        if !file.seeded_builtins.iter().any(|h| h == legacy) {
            file.seeded_builtins.push((*legacy).to_owned());
            changed = true;
        }
    }
    for (handle, spec) in built_in_role_templates() {
        if !file.seeded_builtins.contains(&handle) {
            file.seeded_builtins.push(handle.clone());
            let explicitly_deleted = file.sync.get(&handle).is_some_and(|m| m.deleted);
            if !explicitly_deleted && !file.roles.contains_key(&handle) {
                file.roles.insert(handle, spec);
            }
            changed = true;
        }
    }
    changed
}

/// Loads `<ALTON_HOME>/roles.json`, seeding it once with built-in templates when absent and
/// migrating any newly introduced built-in templates once on upgrade.
pub fn load(home: &Path) -> Result<RolesFile> {
    let at = path(home);
    if !at.is_file() {
        let defaults = seeded();
        // Best-effort persist so the file exists as the editable source of truth.
        let _ = save(home, &defaults);
        return Ok(defaults);
    }
    let text = std::fs::read_to_string(&at).with_context(|| format!("could not read {}", at.display()))?;
    let mut file: RolesFile =
        serde_json::from_str(&text).with_context(|| format!("could not parse {}", at.display()))?;
    if migrate_new_builtins(&mut file) {
        let _ = save(home, &file);
    }
    Ok(file)
}

pub fn save(home: &Path, file: &RolesFile) -> Result<()> {
    std::fs::create_dir_all(home).with_context(|| format!("could not make {}", home.display()))?;
    let at = path(home);
    let tmp = home.join(format!("roles.json.tmp.{}", std::process::id()));
    let body = serde_json::to_string_pretty(file)?;
    std::fs::write(&tmp, format!("{body}\n")).with_context(|| format!("could not write {}", tmp.display()))?;
    std::fs::rename(&tmp, &at).with_context(|| format!("could not replace {}", at.display()))
}

pub fn upsert(home: &Path, handle: &str, spec: RoleSpec) -> Result<RolesFile> {
    let handle = handle.trim().to_ascii_lowercase();
    if !valid_role_handle(&handle) {
        bail!(
            "Invalid role handle `{handle}` (use 1–32 lowercase ASCII letters, digits, '-' or '_', starting with a \
             letter, and not a session id like w12)."
        );
    }
    let spec = normalize_spec(&handle, spec);
    let mut file = load(home)?;
    let prev = file.sync.get(&handle).map_or(0, |meta| meta.updated_ms);
    file.roles.insert(handle.clone(), spec);
    file.sync.insert(handle, RoleSyncMeta { updated_ms: bump_ms(prev), deleted: false });
    save(home, &file)?;
    Ok(file)
}

pub fn remove(home: &Path, handle: &str) -> Result<RolesFile> {
    let handle = handle.trim().to_ascii_lowercase();
    let mut file = load(home)?;
    if file.roles.remove(&handle).is_none() {
        bail!("No role called `@{handle}`.");
    }
    let prev = file.sync.get(&handle).map_or(0, |meta| meta.updated_ms);
    file.sync.insert(handle, RoleSyncMeta { updated_ms: bump_ms(prev), deleted: true });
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
            template.model = existing.model.clone();
            template.effort = existing.effort.clone();
        }
        let prev = file.sync.get(&handle).map_or(0, |meta| meta.updated_ms);
        file.roles.insert(handle.clone(), template);
        file.sync.insert(handle, RoleSyncMeta { updated_ms: bump_ms(prev), deleted: false });
    }
    save(home, &file)?;
    Ok(file)
}

/// Builds the LWW sync map for all roles (active + tombstones) stored in `<ALTON_HOME>/roles.json`.
pub fn to_sync_entries(home: &Path) -> Result<BTreeMap<String, RoleSyncEntry>> {
    let file = load(home)?;
    Ok(sync_entries_of(&file))
}

fn sync_entries_of(file: &RolesFile) -> BTreeMap<String, RoleSyncEntry> {
    let defaults: BTreeMap<String, RoleSpec> = built_in_role_templates().into_iter().collect();
    let mut out = BTreeMap::new();

    for (handle, spec) in &file.roles {
        let updated_ms = match file.sync.get(handle) {
            Some(meta) if !meta.deleted => meta.updated_ms,
            // Hand-edited back into `roles` over an old tombstone.
            Some(meta) => meta.updated_ms.saturating_add(1),
            None => {
                if defaults.get(handle) == Some(spec) {
                    0
                } else {
                    1
                }
            }
        };
        out.insert(handle.clone(), RoleSyncEntry { updated_ms, spec: Some(spec.clone()) });
    }

    for (handle, meta) in &file.sync {
        if meta.deleted && !file.roles.contains_key(handle) {
            out.insert(handle.clone(), RoleSyncEntry { updated_ms: meta.updated_ms.max(1), spec: None });
        }
    }

    // If a pre-sync `roles.json` omitted a built-in template (deleted before sync existed),
    // expose a low-priority tombstone (ts=1) so it beats untouched seeds (ts=0) on other hosts
    // while still losing to any newer real edit/restore.
    for handle in defaults.keys() {
        if !out.contains_key(handle) {
            out.insert(handle.clone(), RoleSyncEntry { updated_ms: 1, spec: None });
        }
    }

    out
}

/// Merges incoming LWW role entries into `<ALTON_HOME>/roles.json`.
/// Returns `true` if `roles.json` changed on disk.
pub fn merge_sync(home: &Path, incoming: &BTreeMap<String, RoleSyncEntry>) -> Result<bool> {
    let mut file = load(home)?;
    let mut current = SharedConfig { roles: sync_entries_of(&file), ..SharedConfig::default() };
    let incoming_cfg = SharedConfig { roles: incoming.clone(), ..SharedConfig::default() };
    if !current.merge(&incoming_cfg) {
        return Ok(false);
    }

    let mut next_roles = BTreeMap::new();
    let mut next_sync = BTreeMap::new();
    for (handle, entry) in current.roles {
        match entry.spec {
            Some(spec) => {
                let spec = normalize_spec(&handle, spec);
                next_roles.insert(handle.clone(), spec);
                if entry.updated_ms > 0 {
                    next_sync.insert(handle, RoleSyncMeta { updated_ms: entry.updated_ms, deleted: false });
                }
            }
            None => {
                next_sync.insert(handle, RoleSyncMeta { updated_ms: entry.updated_ms.max(1), deleted: true });
            }
        }
    }

    file.roles = next_roles;
    file.sync = next_sync;
    save(home, &file)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alton_proto::{RoleAccess, RoleContextMode};

    fn temp_home(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("alton-roles-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn seeds_once_and_respects_deletions_without_reappearing() {
        let home = temp_home("seed");
        let loaded = load(&home).unwrap();
        assert!(loaded.roles.contains_key("reviewer"));
        assert!(loaded.roles.contains_key("brainstormer"));
        assert!(loaded.roles.contains_key("debugger"));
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

    #[test]
    fn lww_sync_propagates_edits_and_deletions_over_seeded_defaults() {
        let mac = temp_home("sync-mac");
        let pc = temp_home("sync-pc");

        // Both start freshly seeded with updated_ms = 0.
        let pc_seed = to_sync_entries(&pc).unwrap();
        assert_eq!(pc_seed["reviewer"].updated_ms, 0);
        assert_eq!(pc_seed["brainstormer"].updated_ms, 0);

        // Mac edits reviewer, deletes brainstormer, and adds @security.
        let mut rev = load(&mac).unwrap().roles["reviewer"].clone();
        rev.label = "Strict Reviewer".into();
        upsert(&mac, "reviewer", rev).unwrap();
        remove(&mac, "brainstormer").unwrap();
        upsert(&mac, "security", RoleSpec { label: "Security".into(), ..RoleSpec::default() }).unwrap();

        let mac_entries = to_sync_entries(&mac).unwrap();
        assert!(mac_entries["reviewer"].updated_ms > 0);
        assert!(mac_entries["brainstormer"].spec.is_none());
        assert!(mac_entries["security"].spec.is_some());

        // Merging Mac's entries into PC updates reviewer, removes brainstormer, adds security.
        assert!(merge_sync(&pc, &mac_entries).unwrap());
        assert!(!merge_sync(&pc, &mac_entries).unwrap(), "second merge must be a no-op");

        let pc_file = load(&pc).unwrap();
        assert_eq!(pc_file.roles["reviewer"].label, "Strict Reviewer");
        assert!(!pc_file.roles.contains_key("brainstormer"));
        assert!(pc_file.roles.contains_key("security"));

        // Restoring defaults on PC later propagates brainstormer back to Mac.
        restore_defaults(&pc).unwrap();
        let pc_restored = to_sync_entries(&pc).unwrap();
        assert!(merge_sync(&mac, &pc_restored).unwrap());
        assert!(load(&mac).unwrap().roles.contains_key("brainstormer"));

        let _ = std::fs::remove_dir_all(&mac);
        let _ = std::fs::remove_dir_all(&pc);
    }

    #[test]
    fn existing_roles_json_migrates_new_debugger_builtin_once_without_resurrecting_deleted_roles() {
        let home = temp_home("migrate-debugger");
        std::fs::create_dir_all(&home).unwrap();
        // Simulate a pre-existing roles.json that had reviewer (kept) and brainstormer (deleted), before debugger was built-in.
        let legacy_json = serde_json::json!({
            "roles": {
                "reviewer": {
                    "label": "Reviewer",
                    "access": "read_only",
                    "context_mode": "diff_and_goal",
                    "system_prompt": "Review.",
                    "default_ask": "Review."
                }
            },
            "sync": {
                "brainstormer": { "updated_ms": 100, "deleted": true }
            }
        });
        std::fs::write(path(&home), serde_json::to_string_pretty(&legacy_json).unwrap()).unwrap();

        let upgraded = load(&home).unwrap();
        assert!(upgraded.roles.contains_key("reviewer"));
        assert!(!upgraded.roles.contains_key("brainstormer"), "deleted brainstormer must stay deleted");
        assert!(upgraded.roles.contains_key("debugger"), "newly promoted @debugger seeds once on upgrade");

        // Deleting @debugger afterwards must persist and never reappear on subsequent loads.
        remove(&home, "debugger").unwrap();
        let after_remove = load(&home).unwrap();
        assert!(!after_remove.roles.contains_key("debugger"));

        let _ = std::fs::remove_dir_all(&home);
    }
}
