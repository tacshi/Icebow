//! Where a command runs, which files it may reach from there, and which are kept from all of them.

use std::{
    path::{Component, Path, PathBuf},
    sync::OnceLock,
};

use super::fill;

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

/// Icebow's database, with the files SQLite keeps beside it.
const STORE: &str = "state.sqlite";

const SENSITIVE_HOME_DIRS: &[&str] = &[".ssh", ".aws", ".gnupg", ".kube", ".docker"];

/// What in `.git` holds secrets, or commands git runs.
const GITS_OWN: &[&str] = &["hooks", "config", "config.worktree", "info", "worktrees", "modules", "credentials"];

const SENSITIVE_FILES: &[&str] = &[
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    "icebowd.local",
    "icebowd.peer",
    "icebowd.sock",
    "icebowd.peer.sock",
    "host.key",
];

fn has_git_component(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")))
}

/// The folders a command may reach, with the one it runs in.
#[derive(Clone)]
pub(super) struct Place {
    roots: Vec<PathBuf>,
    cwd: Option<PathBuf>,
}

/// How many files a word may be held against to see what it is filled in with.
const MOST_FILLED_IN: usize = 20_000;

impl Place {
    /// The first of `allowed_roots`, which is where commands start.
    pub(super) fn first_of(allowed_roots: &[PathBuf]) -> Self {
        let roots = expanded_roots(allowed_roots);
        let cwd = roots.first().cloned();
        Self { roots, cwd }
    }

    pub(super) fn has_roots(&self) -> bool {
        !self.roots.is_empty()
    }

    /// The folder `dir`, as a shell goes to it: by its name, so that `..` leads back from a link to where
    /// the link is.
    pub(super) fn entered(&self, dir: &str) -> Self {
        self.at(|base| normalize_lexical(&base.join(dir)))
    }

    /// The folder `dir`, as a program goes to it: to what is there, so that `..` is above that.
    pub(super) fn gone_to(&self, dir: &str) -> Self {
        self.at(|base| followed(base, Path::new(dir)))
    }

    fn at(&self, from: impl Fn(&Path) -> PathBuf) -> Self {
        Self { roots: self.roots.clone(), cwd: self.cwd.as_deref().map(from) }
    }

    pub(super) fn is_same_folder(&self, other: &Self) -> bool {
        self.cwd == other.cwd
    }

    /// Whether the folder is there and can be gone to.
    pub(super) fn is_there(&self) -> bool {
        self.cwd.as_ref().is_none_or(|folder| std::fs::metadata(folder.join(".")).is_ok_and(|found| found.is_dir()))
    }

    /// Whether `raw`, read by the shell, is of the workspace and no secret.
    pub(super) fn may_read(&self, raw: &str) -> bool {
        let raw = raw.trim();
        raw.is_empty() || raw == "/dev/null" || self.holds(raw, false)
    }

    /// Whether `raw` is a folder of the workspace.
    pub(super) fn holds_folder(&self, raw: &str) -> bool {
        let raw = raw.trim();
        !matches!(raw, "" | "/dev/null") && self.holds(raw, true)
    }

    /// Whether `raw` is a file of the workspace, and not one of git's own.
    pub(super) fn holds_file(&self, raw: &str) -> bool {
        let raw = raw.trim();
        !matches!(raw, "" | "-" | "/dev/null") && self.holds(raw, true)
    }

    /// Where a tool that reads or `writes` a file opens `raw`, when it may.
    pub(super) fn open(&self, raw: &str, writes: bool) -> Option<PathBuf> {
        let opened = resolve_target_path(raw, self.roots.first()?)?;
        let allowed =
            |path: &Path| self.is_inside(path) && !is_sensitive_path(path) && !(writes && has_git_component(path));
        // Some tools take `..` away before they follow any link.
        let by_name = self.leads_to(raw);
        (allowed(&opened) && by_name.iter().all(|path| allowed(path))).then_some(opened)
    }

    fn holds(&self, raw: &str, reject_git_dir: bool) -> bool {
        if !self.has_roots() {
            return !is_unsafe_relative_or_rooted_arg(raw);
        }
        let path = Path::new(raw);
        if raw.starts_with('~') || is_sensitive_path(path) || (reject_git_dir && has_git_component(path)) {
            return false;
        }
        self.leads_to(raw).iter().all(|resolved| {
            !is_sensitive_path(resolved) && !(reject_git_dir && has_git_component(resolved)) && self.is_inside(resolved)
        })
    }

    fn is_inside(&self, resolved: &Path) -> bool {
        self.roots.iter().any(|root| resolved.starts_with(root))
    }

    /// Where `raw` leads from here: as the system follows it, and as what takes `..` away by name does.
    fn leads_to(&self, raw: &str) -> [PathBuf; 2] {
        let base = self.cwd.as_deref().unwrap_or(&self.roots[0]);
        let path = from_home(raw).unwrap_or_else(|| PathBuf::from(raw));
        [followed(base, &path), canonicalize_with_existing_ancestor(&normalize_lexical(&base.join(&path)))]
    }

    /// Whether `raw` names a secret, be it in the workspace or not.
    pub(super) fn names_secret(&self, raw: &str) -> bool {
        is_sensitive_path(Path::new(raw))
            || self.has_roots() && self.leads_to(raw).iter().any(|to| is_sensitive_path(to))
    }

    /// Whether `candidate` leads out of the workspace, or to a secret.
    pub(super) fn refuses(&self, candidate: &str) -> bool {
        self.refuses_named(candidate) || !candidate.is_empty() && candidate != "/dev/null" && self.leads_out(candidate)
    }

    /// As [`Self::refuses`], for a word that need not be a file's name: only one that is a path by how
    /// it is written is followed.
    pub(super) fn refuses_named(&self, candidate: &str) -> bool {
        if candidate.is_empty() || candidate == "/dev/null" {
            return false;
        }
        let path = Path::new(candidate);
        if candidate.starts_with('~') || is_sensitive_path(path) {
            return true;
        }
        let leaves = |part: Component| matches!(part, Component::ParentDir | Component::Prefix(_) | Component::RootDir);
        path.components().any(leaves) && (!self.has_roots() || self.leads_out(candidate))
    }

    fn leads_out(&self, candidate: &str) -> bool {
        if !self.has_roots() {
            return false;
        }
        self.leads_to(candidate).iter().any(|resolved| is_sensitive_path(resolved) || !self.is_inside(resolved))
    }

    /// Whether `word`, which is filled in with the files it fits, may fit one that is refused; with
    /// `dots`, also those that start with a dot.
    pub(super) fn refuses_filled(&self, word: &str, dots: bool) -> bool {
        let word = word.split_once('=').map_or(word, |(name, value)| if name.starts_with('-') { value } else { word });
        let mut parts: Vec<&str> = word.split(['/', '\\']).filter(|part| !matches!(*part, "" | ".")).collect();
        let may_be = |part: &str, name: &str| !fill::fits_all(part) && fill::fits(part, name, dots);
        if word.starts_with('~') || is_sensitive(&parts, may_be) {
            return true;
        }
        let start = if let Some(drive) = parts.first().filter(|first| first.ends_with(':')) {
            Some(PathBuf::from(format!("{}\\", drive)))
        } else if word.starts_with(['/', '\\']) {
            Some(PathBuf::from("/"))
        } else {
            self.cwd.clone()
        };
        if parts.first().is_some_and(|first| first.ends_with(':')) {
            parts.remove(0);
        }
        let mut left = MOST_FILLED_IN;
        start.is_some_and(|start| self.fills_outside(&start, &parts, dots, &mut left))
    }

    /// Whether anything that fits `parts` from `at` is out of the workspace or a secret, or there are too
    /// many files to tell.
    fn fills_outside(&self, at: &Path, parts: &[&str], dots: bool, left: &mut usize) -> bool {
        let Some((part, rest)) = parts.split_first() else { return self.leads_out(&at.to_string_lossy()) };
        if !fill::is_filled(part) {
            return self.fills_outside(&at.join(part), rest, dots, left);
        }
        // `.?` and `.*` fit `..` in some shells, and `**` fits any number of folders, or none.
        let goes_down = part.len() > 1 && fill::fits_all(part);
        if self.leads_out(&at.to_string_lossy())
            || fill::fits(part, "..", false) && self.fills_outside(&at.join(".."), rest, dots, left)
            || goes_down && self.fills_outside(at, rest, dots, left)
        {
            return true;
        }
        let Ok(entries) = std::fs::read_dir(at) else { return false };
        for entry in entries.flatten() {
            if *left == 0 {
                return true;
            }
            *left -= 1;
            if !entry.file_name().to_str().is_some_and(|name| fill::fits(part, name, dots)) {
                continue;
            }
            let path = entry.path();
            let kind = entry.file_type().ok();
            let is_link = kind.is_none_or(|kind| kind.is_symlink());
            // What is no link is where its folder is, which was looked at.
            let refused = if is_link { self.leads_out(&path.to_string_lossy()) } else { is_sensitive_path(&path) };
            let is_folder = kind.is_some_and(|kind| kind.is_dir());
            if refused
                || goes_down && is_folder && self.fills_outside(&path, parts, dots, left)
                || !rest.is_empty() && (is_link || is_folder) && self.fills_outside(&path, rest, dots, left)
            {
                return true;
            }
        }
        false
    }
}

fn is_unsafe_relative_or_rooted_arg(raw: &str) -> bool {
    if raw.starts_with('~') {
        return true;
    }
    let path = Path::new(raw);
    if path.is_absolute()
        || path.has_root()
        || path.components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_) | Component::RootDir))
    {
        return true;
    }
    path.components().filter_map(|c| c.as_os_str().to_str()).any(|part| {
        matches!(
            part.to_ascii_lowercase().as_str(),
            ".git" | ".ssh" | ".aws" | ".gnupg" | ".netrc" | ".npmrc" | ".pypirc"
        )
    })
}

/// Expands `allowed_roots` with canonicalized paths and any linked git worktrees registered under
/// `<root>/.git/worktrees/*/gitdir`.
fn expanded_roots(allowed_roots: &[PathBuf]) -> Vec<PathBuf> {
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
        // What is written by a link to nothing comes to be where it leads.
        if let Ok(to) = std::fs::read_link(ancestor) {
            let to = normalize_lexical(&ancestor.with_file_name("").join(to));
            return std::fs::canonicalize(&to).unwrap_or(to).join(tail.iter().rev().collect::<PathBuf>());
        }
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

fn resolve_target_path(raw: &str, base_root: &Path) -> Option<PathBuf> {
    resolve_target_path_with_home(raw, base_root, crate::projects::home_dir().as_deref())
}

fn resolve_target_path_with_home(raw: &str, base_root: &Path, home: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = match in_home(trimmed) {
        Some(rest) => home?.join(rest),
        None if trimmed.starts_with('~') => return None,
        None => PathBuf::from(trimmed),
    };
    Some(followed(base_root, &path))
}

/// What `raw` names in the person's own folder, when it starts there.
fn in_home(raw: &str) -> Option<&str> {
    raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
}

fn from_home(raw: &str) -> Option<PathBuf> {
    Some(crate::projects::home_dir()?.join(in_home(raw)?))
}

/// Where `path` leads from `base` as the system follows it: through a link before `..` leaves the folder
/// there.
fn followed(base: &Path, path: &Path) -> PathBuf {
    let mut at = base.to_path_buf();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                at = canonicalize_with_existing_ancestor(&at);
                at.pop();
            }
            other => at.push(other),
        }
    }
    canonicalize_with_existing_ancestor(&at)
}

fn normalize_lexical(path: &Path) -> PathBuf {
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

/// Icebow's folder where the person put it elsewhere than in `.icebow`, as it is given and as it is.
fn moved_home() -> &'static [PathBuf] {
    static HOME: OnceLock<Vec<PathBuf>> = OnceLock::new();
    HOME.get_or_init(|| {
        let Some(home) = std::env::var_os("ICEBOW_HOME").map(PathBuf::from) else { return Vec::new() };
        let real = std::fs::canonicalize(&home).ok();
        std::iter::once(home).chain(real).collect()
    })
}

fn is_sensitive_path(path: &Path) -> bool {
    is_sensitive_with(path, moved_home())
}

fn is_sensitive_with(path: &Path, homes: &[PathBuf]) -> bool {
    let same = |part: &str, name: &str| part.eq_ignore_ascii_case(name);
    let in_home = |home: &PathBuf| path.strip_prefix(home).ok().and_then(|rest| rest.components().next());
    if homes
        .iter()
        .filter_map(in_home)
        .any(|first| first.as_os_str().to_str().is_some_and(|name| is_icebows_own(name, same)))
    {
        return true;
    }
    let parts: Vec<&str> = path.components().filter_map(|c| c.as_os_str().to_str()).collect();
    is_sensitive(&parts, same)
}

/// Whether `part` is something of Icebow's own, right in its folder.
fn is_icebows_own(part: &str, is: impl Fn(&str, &str) -> bool) -> bool {
    part.get(..STORE.len()).is_some_and(|start| start.eq_ignore_ascii_case(STORE))
        || is(part, STORE)
        || ICEBOWS_OWN.iter().any(|name| is(part, name))
}

/// Whether the path of `parts` is a secret, where `is` tells whether a part is, or may be, a name.
fn is_sensitive(parts: &[&str], is: impl Fn(&str, &str) -> bool + Copy) -> bool {
    let is_secret_folder = |part: &str| SENSITIVE_HOME_DIRS.iter().any(|dir| is(part, dir));
    let in_folders = parts.windows(2).any(|pair| {
        (is(pair[0], ".git") && GITS_OWN.iter().any(|name| is(pair[1], name)))
            || (is(pair[0], ".icebow") && is_icebows_own(pair[1], is))
            || (is(pair[0], ".config") && is(pair[1], "gh"))
            || is_secret_folder(pair[0])
            || is_secret_folder(pair[1])
    });
    in_folders || parts.last().is_some_and(|last| SENSITIVE_FILES.iter().any(|name| is(last, name)))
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
