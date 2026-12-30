//! Workspace path resolution, canonicalization, and sensitive-path checks shared by `always` and
//! `guardian`.

use std::{
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

/// What is in Icebow's own folder of keys, of programs it runs and of settings. The settings change by
/// the `settings` tool, where the person has their say.
const ICEBOWS_OWN: &[&str] = &[
    "hosts",
    "connectors",
    "forges",
    "tsnet",
    "plugins",
    "agents",
    "runtimes",
    "prefs",
    "keybindings.json",
    "shared_config.json",
    "rex.json",
    "profiles.json",
    "agents.md",
];

const SENSITIVE_HOME_DIRS: &[&str] = &[".ssh", ".aws", ".gnupg", ".kube", ".docker", ".config/gh"];

fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")))
}

/// Returns whether `candidate` resolves inside `expanded_roots` without touching sensitive paths
/// (and, when `reject_git_dir` is true, without referencing any `.git` path component).
pub(super) fn is_safe_workspace_path(
    candidate: &str,
    effective_cwd: Option<&Path>,
    expanded_roots: &[PathBuf],
    reject_git_dir: bool,
) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed == "/dev/null" {
        return !reject_git_dir;
    }
    if trimmed.starts_with('~') {
        return false;
    }
    let path = Path::new(trimmed);
    if is_sensitive_path(path) || (reject_git_dir && has_git_component(path)) {
        return false;
    }
    if expanded_roots.is_empty() {
        return false;
    }
    let base = effective_cwd.unwrap_or(&expanded_roots[0]);
    let rooted = path.is_absolute() || path.has_root();
    let resolved = resolve_target_path(trimmed, base)
        .unwrap_or_else(|| if rooted { normalize_lexical(path) } else { normalize_lexical(&base.join(path)) });
    if is_sensitive_path(&resolved) || (reject_git_dir && has_git_component(&resolved)) {
        return false;
    }
    expanded_roots.iter().any(|root| resolved.starts_with(root))
}

/// Expands `allowed_roots` with canonicalized paths and any linked git worktrees registered under
/// `<root>/.git/worktrees/*/gitdir`.
pub(in crate::agent) fn expanded_roots(allowed_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::with_capacity(allowed_roots.len());
    let mut push_root = |path: &Path| {
        let canon = canonicalize_with_existing_ancestor(path);
        if !roots.contains(&canon) {
            roots.push(canon);
        }
    };
    for root in allowed_roots {
        push_root(root);
        let worktrees_dir = root.join(".git").join("worktrees");
        let Ok(entries) = std::fs::read_dir(&worktrees_dir) else { continue };
        for entry in entries.flatten() {
            let entry_dir = entry.path();
            let Ok(raw) = std::fs::read_to_string(entry_dir.join("gitdir")) else { continue };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let gitdir = Path::new(trimmed);
            let resolved_gitdir = if gitdir.is_absolute() { gitdir.to_path_buf() } else { entry_dir.join(gitdir) };
            if resolved_gitdir.file_name().and_then(|n| n.to_str()) != Some(".git") {
                continue;
            }
            if let Some(worktree_root) = resolved_gitdir.parent()
                && worktree_root.is_dir()
            {
                push_root(worktree_root);
            }
        }
    }
    roots
}

fn canonicalize_with_existing_ancestor(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut ancestor = path;
    let mut tail = Vec::new();
    while !ancestor.exists() {
        let Some(part) = ancestor.file_name() else {
            return normalize_lexical(path);
        };
        tail.push(part.to_os_string());
        let Some(parent) = ancestor.parent() else {
            return normalize_lexical(path);
        };
        ancestor = parent;
    }
    let Ok(mut base) = std::fs::canonicalize(ancestor) else {
        return normalize_lexical(path);
    };
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    normalize_lexical(&base)
}

pub(in crate::agent) fn resolve_target_path(raw: &str, base_root: &Path) -> Option<PathBuf> {
    resolve_target_path_with_home(raw, base_root, crate::projects::home_dir().as_deref())
}

fn resolve_target_path_with_home(raw: &str, base_root: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let joined = if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        home?.join(rest)
    } else if trimmed.starts_with('~') {
        return None;
    } else {
        let path = Path::new(trimmed);
        if path.is_absolute() || path.has_root() { path.to_path_buf() } else { base_root.join(path) }
    };
    // Canonicalize existing ancestor to defeat symlinks escaping the workspace.
    if let Ok(canon) = std::fs::canonicalize(&joined) {
        return Some(canon);
    }
    let mut ancestor = joined.as_path();
    let mut tail = Vec::new();
    while !ancestor.exists() {
        let part = ancestor.file_name()?;
        tail.push(part.to_os_string());
        ancestor = ancestor.parent()?;
    }
    let mut base = std::fs::canonicalize(ancestor).ok()?;
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    Some(normalize_lexical(&base))
}

pub(in crate::agent) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether `name` is something of Icebow's own, right in its folder.
fn is_icebows_own(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("state.sqlite") || ICEBOWS_OWN.contains(&name.as_str())
}

/// Icebow's folder where the person put it elsewhere than in `.icebow`, as it is given and as it is.
fn moved_home() -> &'static [PathBuf] {
    static HOME: OnceLock<Vec<PathBuf>> = OnceLock::new();
    HOME.get_or_init(|| {
        let Some(home) = std::env::var_os("ICEBOW_HOME").map(PathBuf::from) else { return Vec::new() };
        let real = std::fs::canonicalize(&home).ok();
        std::iter::once(home).chain(real).collect()
    })
}

pub(in crate::agent) fn is_sensitive_path(path: &Path) -> bool {
    is_sensitive_with(path, moved_home())
}

fn is_sensitive_with(path: &Path, homes: &[PathBuf]) -> bool {
    let in_home = |home: &PathBuf| path.strip_prefix(home).ok().and_then(|rest| rest.components().next());
    if homes.iter().filter_map(in_home).any(|first| first.as_os_str().to_str().is_some_and(is_icebows_own)) {
        return true;
    }
    let parts: Vec<String> =
        path.components().filter_map(|c| c.as_os_str().to_str()).map(str::to_ascii_lowercase).collect();
    for window in parts.windows(2) {
        if window[0] == ".git"
            && matches!(
                window[1].as_str(),
                "hooks" | "config" | "config.worktree" | "info" | "worktrees" | "modules" | "credentials"
            )
        {
            return true;
        }
        if window[0] == ".icebow" && is_icebows_own(&window[1]) {
            return true;
        }
        if SENSITIVE_HOME_DIRS.iter().any(|dir| {
            let mut segs = dir.split('/');
            let first = segs.next().unwrap_or("");
            match segs.next() {
                Some(second) => window[0] == first && window[1] == second,
                None => window[0] == first || window[1] == first,
            }
        }) {
            return true;
        }
    }
    parts.last().is_some_and(|name| {
        matches!(
            name.as_str(),
            ".netrc"
                | ".npmrc"
                | ".pypirc"
                | ".git-credentials"
                | "icebowd.local"
                | "icebowd.peer"
                | "icebowd.sock"
                | "icebowd.peer.sock"
                | "host.key"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icebows_own_settings_are_not_written_around_the_person() {
        let moved = [PathBuf::from("/Volumes/Work/icebow-home")];
        for name in ["state.sqlite", "state.sqlite-wal"].iter().chain(ICEBOWS_OWN) {
            assert!(is_sensitive_path(Path::new(&format!("/Users/me/.icebow/{name}"))), "{name}");
            assert!(!is_sensitive_path(Path::new(&format!("/Users/me/.icebow/worktrees/w-1/{name}"))), "{name}");
            let there = |path: &str| is_sensitive_with(&moved[0].join(path), &moved);
            assert!(there(name) && !there(&format!("worktrees/w-1/{name}")), "{name}");
        }
        assert!(is_sensitive_with(Path::new("/Volumes/Work/icebow-home/AGENTS.md"), &moved));
        assert!(!is_sensitive_with(Path::new("/Volumes/Work/AGENTS.md"), &moved));
    }

    #[test]
    fn tilde_paths_expand_safely_in_resolve_target_path() {
        let tmp = std::env::temp_dir().join(format!("icebow-guardian-tilde-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let wt = home.join(".icebow/worktrees/w1142-hooks");
        std::fs::create_dir_all(wt.join("src")).unwrap();
        let existing = wt.join("src/lib.rs");
        std::fs::write(&existing, "pub fn ok() {}\n").unwrap();

        let canon_home = std::fs::canonicalize(&home).unwrap();
        let resolved = resolve_target_path_with_home("~/.icebow/worktrees/w1142-hooks/src/lib.rs", &wt, Some(&home))
            .expect("leading ~/ should expand against home");
        assert_eq!(resolved, canon_home.join(".icebow/worktrees/w1142-hooks/src/lib.rs"));

        let resolved_new =
            resolve_target_path_with_home("~/.icebow/worktrees/w1142-hooks/src/new/mod.rs", &wt, Some(&home))
                .expect("non-existent tail under ~/ should still resolve");
        assert_eq!(resolved_new, canon_home.join(".icebow/worktrees/w1142-hooks/src/new/mod.rs"));

        // `~user/...` and bare `~` must fail closed.
        assert!(resolve_target_path_with_home("~root/.ssh/id_rsa", &wt, Some(&home)).is_none());
        assert!(resolve_target_path_with_home("~", &wt, Some(&home)).is_none());
        assert!(resolve_target_path_with_home("~/anything", &wt, None).is_none());

        // Traversal out of the worktree via `~/...` resolves outside `wt`.
        let escaped =
            resolve_target_path_with_home("~/.icebow/worktrees/w1142-hooks/../../../outside.txt", &wt, Some(&home))
                .expect("lexical traversal resolves to canonical target");
        let canon_wt = std::fs::canonicalize(&wt).unwrap();
        assert!(!escaped.starts_with(&canon_wt));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
