use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail};

mod branch;
pub(crate) mod bundle;
pub(crate) mod carry;
pub(crate) mod ci;
mod find;
pub(crate) mod forge;
pub(crate) mod github;
mod hooks;
mod logo;
pub(crate) mod managed;
mod put_back;
mod remote;
mod ship;
mod worktree;

pub(crate) use branch::{
    Branch, RepoRefs, branch_created_since, branches, checked_out, delete_left, fast_forward_trunk, first_commit,
    git_state, git_work, has_commits, is_managed_origin, is_trunk, left_of, on_branch, on_trunk, schedule_head_commit,
    sync_trunk, trunk,
};
pub(crate) use carry::repath::Repath;
pub(crate) use find::{changed_within, find};
pub(crate) use forge::pr_detect::is_pr_create_command;
pub(crate) use github::{BranchPr, PrLinkMeta, repo_slug};
pub(crate) use logo::Logos;
pub(crate) use managed::{
    ManagedRepoLocks, managed_default_branch, repo_display_name, worktree_has_skipped_setup_hooks,
};
pub(crate) use put_back::{Repository, Span, has_snapshot, laid_over, put_back, what_is_left};
pub(crate) use remote::{Pushed, Remotes, other_worktree_branches};
pub(crate) use ship::{ORIGIN, aside, commit, destination, discard, loose, push, stash, stashed, unstash};
pub(crate) use worktree::{Worktree, tidy_landed_branch};

const MOST: usize = 400_000;

pub(crate) fn is_repository(folder: &Path) -> bool {
    let git = folder.join(".git");
    git.is_file() || git.join("HEAD").is_file()
}

/// Resolves the `.git` directory for `folder`, following a worktree's `.git` file pointer.
pub(super) fn git_dir(folder: &Path) -> Option<PathBuf> {
    let dot_git = folder.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let pointer = std::fs::read_to_string(&dot_git).ok()?;
    Some(folder.join(pointer.strip_prefix("gitdir:")?.trim()))
}

/// Strips Windows extended-length verbatim prefixes (`\\?\` / `\\?\UNC\`) from a path string.
pub(crate) fn strip_verbatim_prefix_str(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\").or_else(|| raw.strip_prefix(r"\\?\unc\")) {
        return format!(r"\\{unc}");
    }
    if let Some(local) = raw.strip_prefix(r"\\?\") {
        return local.to_owned();
    }
    raw.to_owned()
}

/// Strips Windows extended-length verbatim prefixes (`\\?\` / `\\?\UNC\`) from a canonicalized path.
pub(crate) fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    PathBuf::from(strip_verbatim_prefix_str(&path.to_string_lossy()))
}

/// Resolves a path from a git pointer file (`.git`, `gitdir`, or `commondir`) against `base`.
fn resolve_git_pointer(base: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let resolved = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
    std::fs::canonicalize(resolved).ok()
}

fn is_valid_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file()
        && dir.join("objects").is_dir()
        && (dir.join("refs").is_dir() || dir.join("reftable").is_dir())
}

fn canonical_plain(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).map(|p| strip_verbatim_prefix(&p)).unwrap_or_else(|_| strip_verbatim_prefix(path))
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    home.or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty())).map(PathBuf::from)
}

enum EnclosingGit {
    /// A regular `.git` directory containing valid repository metadata.
    Dir,
    /// A `.git` file pointing at a valid git directory (linked worktree, submodule, or separate
    /// gitdir), with its canonical `gitdir` and optional `commondir`.
    File { dot_git: PathBuf, gitdir: PathBuf, common: Option<PathBuf> },
}

fn read_git_file(root: &Path, dot_git: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let raw = std::fs::read_to_string(dot_git).ok()?;
    let target = raw.lines().next().and_then(|line| line.trim().strip_prefix("gitdir:"))?;
    let canon_gitdir = resolve_git_pointer(root, target)?;
    if !canon_gitdir.join("HEAD").is_file() {
        return None;
    }
    let canon_common = std::fs::read_to_string(canon_gitdir.join("commondir"))
        .ok()
        .and_then(|common| resolve_git_pointer(&canon_gitdir, &common))
        .filter(|common| is_valid_git_dir(common));
    if canon_common.is_none() && !is_valid_git_dir(&canon_gitdir) {
        return None;
    }
    Some((canon_gitdir, canon_common))
}

/// Walks up `folder`'s ancestors looking for the nearest valid `.git` entry.
///
/// Stops before climbing into `ceiling` (the user's home directory) so a dotfiles repository at
/// `$HOME` does not make every unrelated folder under `$HOME` look like a git repository. Empty or
/// incomplete `.git/` directories are skipped (matching git's own discovery), whereas a broken or
/// oversized `.git` file stops the walk rather than leaking into an outer repository.
fn find_enclosing_git(folder: &Path, ceiling: Option<&Path>) -> Option<EnclosingGit> {
    if !folder.is_dir() {
        return None;
    }
    let start = canonical_plain(folder);
    let stop = ceiling.map(canonical_plain);
    for dir in start.ancestors() {
        if stop.as_deref().is_some_and(|home| dir != start && dir == home) {
            break;
        }
        let dot_git = dir.join(".git");
        let Ok(meta) = std::fs::metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            if is_valid_git_dir(&dot_git) {
                return Some(EnclosingGit::Dir);
            }
            continue;
        }
        if meta.is_file() {
            if meta.len() > 4096 {
                return None;
            }
            let (gitdir, common) = read_git_file(dir, &dot_git)?;
            return Some(EnclosingGit::File { dot_git, gitdir, common });
        }
    }
    None
}

/// Whether `folder` is a git repository or sits inside one (including linked worktrees and
/// submodules), walking up ancestors without climbing into the user's home directory.
///
/// Unlike [`is_repository`], which requires `folder` itself to be the repository root, this
/// returns `true` for subfolders of a repository.
pub(crate) fn in_repository(folder: &Path) -> bool {
    let home = home_dir();
    find_enclosing_git(folder, home.as_deref()).is_some()
}

/// External git metadata directories a linked worktree needs to read and write inside an agent
/// sandbox: only `<common>/objects`, `<common>/refs`, `<common>/logs` (when present), and the
/// worktree's own `<common>/worktrees/<name>` directory.
///
/// Never returns `<common>` itself so `<common>/hooks`, `<common>/config`, and sibling worktrees
/// stay outside the sandbox. Verifies both the bidirectional `gitdir` backpointer and that
/// `gitdir` sits directly inside `<common>/worktrees/` so a crafted `.git` file inside a session
/// folder can never gain access to another repository.
pub(crate) fn worktree_git_dirs(folder: &Path) -> Vec<PathBuf> {
    let home = home_dir();
    let Some(EnclosingGit::File { dot_git, gitdir: canon_gitdir, common: Some(canon_common) }) =
        find_enclosing_git(folder, home.as_deref())
    else {
        return Vec::new();
    };
    let Ok(canon_dot_git) = std::fs::canonicalize(&dot_git) else {
        return Vec::new();
    };
    let back_matches = std::fs::read_to_string(canon_gitdir.join("gitdir"))
        .ok()
        .and_then(|back| resolve_git_pointer(&canon_gitdir, &back))
        .is_some_and(|back| back == canon_dot_git);
    if !back_matches {
        return Vec::new();
    }
    let Ok(canon_worktrees) = std::fs::canonicalize(canon_common.join("worktrees")) else {
        return Vec::new();
    };
    if canon_gitdir.parent() != Some(canon_worktrees.as_path()) {
        return Vec::new();
    }

    let mut dirs = Vec::new();
    for name in ["objects", "refs", "logs"] {
        let sub = canon_common.join(name);
        if sub.is_dir()
            && let Ok(canon_sub) = std::fs::canonicalize(&sub)
            && canon_sub.starts_with(&canon_common)
        {
            dirs.push(strip_verbatim_prefix(&canon_sub));
        }
    }
    dirs.push(strip_verbatim_prefix(&canon_gitdir));
    dirs
}

/// Resolves the repository's `config` file path (following `commondir` for linked worktrees).
pub(crate) fn git_config_path(folder: &Path) -> Option<PathBuf> {
    let dir = git_dir(folder)?;
    let commondir = dir.join("commondir");
    if let Ok(rel) = std::fs::read_to_string(&commondir) {
        let trimmed = rel.trim();
        if !trimmed.is_empty() {
            return Some(dir.join(trimmed).join("config"));
        }
    }
    Some(dir.join("config"))
}

/// Latest modified time of user-level git config files (`~/.gitconfig`, `$XDG_CONFIG_HOME/git/config`),
/// used to invalidate cached remote detection when `insteadOf` or global git settings change.
pub(crate) fn global_git_config_mtime() -> Option<std::time::SystemTime> {
    let mut latest: Option<std::time::SystemTime> = None;
    let mut consider = |path: PathBuf| {
        if let Ok(modified) = std::fs::metadata(path).and_then(|m| m.modified()) {
            latest = Some(latest.map_or(modified, |cur| cur.max(modified)));
        }
    };
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from) {
        consider(home.join(".gitconfig"));
        consider(home.join(".config").join("git").join("config"));
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
        consider(xdg.join("git").join("config"));
    }
    latest
}

/// Returns the git repository root containing `folder`, when `folder` is inside a git worktree.
pub(crate) fn git_root(folder: &Path) -> Option<PathBuf> {
    if !folder.is_dir() {
        return None;
    }
    let root = word(git(folder).args(["rev-parse", "--show-toplevel"])).ok()?;
    let path = PathBuf::from(root);
    path.is_dir().then_some(path)
}

const SKIP_NESTED_DIRS: &[&str] = &["node_modules", "target", "vendor", "dist", "build", "__pycache__", "venv"];
const MAX_NESTED_DEPTH: usize = 2;
const MAX_NESTED_VISITED: usize = 256;
const MAX_NESTED_REPOS: usize = 32;

/// All git repositories belonging to `folders`: each direct git repository, plus any nested git
/// repositories (up to two levels deep) inside non-repository workspace folders.
pub(crate) fn repositories_in(folders: &[PathBuf]) -> Vec<PathBuf> {
    let mut repos = Vec::new();
    let mut non_repos = Vec::new();
    for folder in folders {
        if is_repository(folder) {
            if !repos.contains(folder) {
                repos.push(folder.clone());
            }
        } else {
            non_repos.push(folder);
        }
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    for root in non_repos {
        if root.parent().is_none() || home.as_ref().is_some_and(|h| h == root) {
            continue;
        }
        let mut visited = 0usize;
        let mut found = 0usize;
        scan_nested_repos(root, 0, &mut visited, &mut found, &mut repos);
    }
    repos
}

fn scan_nested_repos(dir: &Path, depth: usize, visited: &mut usize, found: &mut usize, repos: &mut Vec<PathBuf>) {
    if depth >= MAX_NESTED_DEPTH || *visited >= MAX_NESTED_VISITED || *found >= MAX_NESTED_REPOS {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if name.starts_with('.') || SKIP_NESTED_DIRS.contains(&name) {
                return None;
            }
            let path = entry.path();
            path.is_dir().then_some(path)
        })
        .collect();
    children.sort();
    for child in children {
        if *visited >= MAX_NESTED_VISITED || *found >= MAX_NESTED_REPOS {
            break;
        }
        *visited += 1;
        if is_repository(&child) {
            if !repos.contains(&child) {
                repos.push(child);
                *found += 1;
            }
        } else {
            scan_nested_repos(&child, depth + 1, visited, found, repos);
        }
    }
}

fn git_program() -> std::ffi::OsString {
    #[cfg(windows)]
    {
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                let candidate = dir.join("git.exe");
                if candidate.is_file() {
                    return candidate.into_os_string();
                }
            }
        }
        let mut fallbacks = Vec::new();
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            fallbacks.push(PathBuf::from(pf).join("Git").join("cmd").join("git.exe"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            fallbacks.push(PathBuf::from(local).join("Programs").join("Git").join("cmd").join("git.exe"));
        }
        if let Some(found) = fallbacks.into_iter().find(|p| p.is_file()) {
            return found.into_os_string();
        }
    }
    "git".into()
}

pub(super) fn git_bare() -> Command {
    let mut git = Command::new(git_program());
    icebow_link::active_subprocess_env().apply_std(&mut git);
    for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY"] {
        git.env_remove(inherited);
    }
    git.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null());
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        git.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut git, 0x0800_0000);
    git
}

fn git(folder: &Path) -> Command {
    let mut git = git_bare();
    git.arg("-C").arg(folder).args(["-c", "core.quotePath=false", "--literal-pathspecs"]);
    git
}

fn out(git: &mut Command) -> Result<Vec<u8>> {
    let done = git.output().context("git could not be run")?;
    if !done.status.success() {
        bail!("git said: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(done.stdout)
}

fn word(git: &mut Command) -> Result<String> {
    Ok(String::from_utf8_lossy(&out(git)?).trim().to_owned())
}

/// What git says to `args` when told `input`.
fn fed(folder: &Path, args: &[&str], input: &str) -> Result<Vec<u8>> {
    let mut child = git(folder)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("git could not be run")?;
    let mut stdin = child.stdin.take().context("git takes what it is told")?;
    let input = input.to_owned();
    // Told from beside: git may answer before it has heard it all.
    let telling = std::thread::spawn(move || std::io::Write::write_all(&mut stdin, input.as_bytes()));
    let done = child.wait_with_output().context("git could not be run")?;
    let _ = telling.join();
    if !done.status.success() {
        bail!("git said: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(done.stdout)
}

/// The object each of `names` stands for in `folder`, if it is there. They are asked for together: on
/// Windows it takes git far longer to start than to answer.
fn objects(folder: &Path, names: &[String]) -> Result<Vec<Option<String>>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    // A name is a line of its own, and none that git knows holds a space.
    let asked = |name: &String| if name.contains(char::is_whitespace) { "\n".to_owned() } else { format!("{name}\n") };
    let told = fed(folder, &["cat-file", "--batch-check=%(objectname)"], &names.iter().map(asked).collect::<String>())?;
    let told = String::from_utf8_lossy(&told).into_owned();
    let found = |line: &str| bundle::is_valid_commit_hash(line).then(|| line.to_owned());
    let found: Vec<_> = told.lines().map(found).collect();
    if found.len() != names.len() {
        bail!("git did not say what each name is in {}", folder.display());
    }
    Ok(found)
}

fn tree(folder: &Path, index: &Path) -> Result<String> {
    out(git(folder).env("GIT_INDEX_FILE", index).args(["add", "--all", "--", "."]))?;
    word(git(folder).env("GIT_INDEX_FILE", index).arg("write-tree"))
}

/// A name in `scratch` for an index of our own, so the repository's stays as it is.
fn scratch_index(scratch: &Path) -> Result<PathBuf> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(scratch).with_context(|| format!("could not make {}", scratch.display()))?;
    Ok(scratch.join(format!("index-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed))))
}

/// Keeps the files of `folder` as they are, committed or not, at `name`, and says which commit holds them.
pub(crate) fn record(scratch: &Path, folder: &Path, name: &str) -> Result<String> {
    keep(folder, &files_of(scratch, folder)?, name)
}

/// The tree that names the files of `folder` as they are, committed or not.
fn files_of(scratch: &Path, folder: &Path) -> Result<String> {
    let git_dir = PathBuf::from(word(git(folder).args(["rev-parse", "--absolute-git-dir"]))?);
    let index = scratch_index(scratch)?;
    let seeded = std::fs::copy(git_dir.join("index"), &index).is_ok();
    let made = tree(folder, &index).or_else(|why| {
        if !seeded {
            return Err(why);
        }
        let _ = std::fs::remove_file(&index);
        tree(folder, &index)
    });
    let _ = std::fs::remove_file(&index);
    made
}

/// Keeps the files `tree` names at `name`, and says which commit holds them.
fn keep(folder: &Path, tree: &str, name: &str) -> Result<String> {
    keep_after(folder, tree, name, None)
}

/// Keeps the files `tree` names at `name`, in a commit that follows `parent`, and says which it is.
fn keep_after(folder: &Path, tree: &str, name: &str, parent: Option<&str>) -> Result<String> {
    let follows = parent.map(|parent| ["-p", parent]);
    let commit = word(
        git(folder)
            .args(["commit-tree", tree, "-m", name])
            .args(follows.iter().flatten())
            .env("GIT_AUTHOR_NAME", "Icebow")
            .env("GIT_AUTHOR_EMAIL", "icebow@localhost")
            .env("GIT_COMMITTER_NAME", "Icebow")
            .env("GIT_COMMITTER_EMAIL", "icebow@localhost"),
    )?;
    out(git(folder).args(["update-ref", name, &commit]))?;
    Ok(commit)
}

/// Removes `refs/icebow/turns/<session>/*` snapshot refs recorded for an archived session.
pub(crate) fn prune_turn_refs(folder: &Path, session: &str) {
    if !is_repository(folder) || session.is_empty() {
        return;
    }
    let prefix = format!("refs/icebow/turns/{session}/");
    let Ok(listed) = out(git(folder).args(["for-each-ref", "--format=%(refname)", &prefix])) else {
        return;
    };
    let text = String::from_utf8_lossy(&listed);
    let mut stdin_buf = String::new();
    for line in text.lines().map(str::trim).filter(|l| l.starts_with(&prefix)) {
        stdin_buf.push_str("delete ");
        stdin_buf.push_str(line);
        stdin_buf.push('\n');
    }
    if stdin_buf.is_empty() {
        return;
    }
    if let Ok(mut child) = git(folder)
        .args(["update-ref", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = std::io::Write::write_all(&mut stdin, stdin_buf.as_bytes());
        }
        let _ = child.wait();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    Added,
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Changed {
    pub path: String,
    pub how: How,
    pub lines: Option<(u32, u32)>,
}

pub(crate) fn changed(folder: &Path, before: &str, after: &str) -> Result<Vec<Changed>> {
    let between = |what: &str| out(git(folder).args(["diff", "--no-renames", what, "-z", before, after]));
    let named = between("--name-status")?;
    let counted = between("--numstat")?;
    let lines: std::collections::HashMap<String, Option<(u32, u32)>> = counted
        .split(|byte| *byte == 0)
        .filter_map(|file| {
            let file = String::from_utf8_lossy(file);
            let mut parts = file.splitn(3, '\t');
            let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
            Some((path.to_owned(), added.parse().ok().zip(removed.parse().ok())))
        })
        .collect();
    let mut fields = named.split(|byte| *byte == 0).map(String::from_utf8_lossy);
    let mut files = Vec::new();
    while let (Some(letter), Some(path)) = (fields.next(), fields.next()) {
        let how = match letter.as_ref() {
            "A" => How::Added,
            "D" => How::Removed,
            _ => How::Changed,
        };
        let lines = lines.get(path.as_ref()).and_then(|lines| *lines);
        files.push(Changed { path: path.into_owned(), how, lines });
    }
    Ok(files)
}

/// What `git <args>` prints in `dir`, trimmed: none when it fails or prints nothing.
pub(crate) fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let out = git(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

pub(crate) fn diff(folder: &Path, before: &str, after: &str, path: &str) -> Result<(String, bool)> {
    shown(folder, before, after, Some(path))
}

pub(crate) fn patch(folder: &Path, before: &str, after: &str) -> Result<(String, bool)> {
    shown(folder, before, after, None)
}

/// Asks Git for a diff to be read line by line, whatever the person's own diff settings are: no
/// colours, no programs of theirs run, and an unchanged blank line keeps the space it starts with.
pub(crate) const PLAIN_DIFF: [&str; 6] =
    ["-c", "diff.suppressBlankEmpty=false", "diff", "--no-color", "--no-ext-diff", "--no-textconv"];

fn shown(folder: &Path, before: &str, after: &str, only: Option<&str>) -> Result<(String, bool)> {
    let mut asked = git(folder);
    asked.args(PLAIN_DIFF).args(["--no-renames", "--unified=3", before, after]);
    if let Some(path) = only {
        asked.args(["--", path]);
    }
    let shown = out(&mut asked)?;
    let cut = shown.len() > MOST;
    let kept = if cut {
        shown[..MOST].iter().rposition(|byte| *byte == b'\n').map_or(MOST, |end| end + 1)
    } else {
        shown.len()
    };
    Ok((String::from_utf8_lossy(&shown[..kept]).into_owned(), cut))
}

pub(crate) fn first_change(diff: &str) -> Option<u32> {
    let mut lines = diff.lines();
    let place = loop {
        let line = lines.next()?;
        if line.starts_with("@@") {
            break line;
        }
        if line.starts_with("Binary files ") {
            return None;
        }
    };
    let start: u32 = place.split('+').nth(1)?.split([',', ' ']).next()?.parse().ok()?;
    let same = lines.take_while(|line| line.is_empty() || line.starts_with(' ')).count() as u32;
    Some((start + same).max(1))
}

/// A test repository's `.gitattributes`: its files are checked out as written, whatever line endings the
/// Git of this computer is set to use.
#[cfg(test)]
const EXACT_BYTES: &str = "* -text\n";

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Runs git in `at` as a person with a name, and gives what it said.
    pub(crate) fn run(at: &Path, args: &[&str]) -> String {
        let done = git(at)
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
            .args(["-c", "protocol.file.allow=always", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
            .args(args)
            .env("GIT_SEQUENCE_EDITOR", "echo break >")
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).trim().to_owned()
    }

    pub(super) fn repository(name: &str) -> (PathBuf, PathBuf) {
        let home = std::env::temp_dir().join(format!("mf-files-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| run(&repo, args);
        run(&["init", "--quiet"]);
        std::fs::write(repo.join(".gitignore"), "build/\n").unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
        std::fs::write(repo.join("README.md"), "# tide-tables\n").unwrap();
        run(&["add", "--all"]);
        run(&["commit", "--quiet", "-m", "first"]);
        (home, repo)
    }

    fn said(repo: &Path, args: &[&str]) -> String {
        word(git(repo).args(args)).unwrap()
    }

    #[test]
    fn a_snapshot_holds_the_files_as_they_are_and_leaves_the_repository_as_it_was() {
        let (home, repo) = repository("holds");
        std::fs::write(repo.join("README.md"), "# tide-tables\n\nFor Whitby.\n").unwrap();
        out(git(&repo).args(["add", "README.md"])).unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide on the 3rd\n").unwrap();
        std::fs::create_dir_all(repo.join("build")).unwrap();
        std::fs::write(repo.join("build/out.bin"), "not kept").unwrap();
        let (head, status) = (said(&repo, &["rev-parse", "HEAD"]), said(&repo, &["status", "--porcelain"]));

        let kept = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/before").unwrap();
        assert_eq!(said(&repo, &["rev-parse", "refs/icebow/turns/w1/1/before"]), kept);
        let files = said(&repo, &["ls-tree", "-r", "--name-only", &kept]);
        assert_eq!(files.lines().collect::<Vec<_>>(), [".gitignore", "README.md", "notes.txt", "tides.csv"]);
        assert_eq!(said(&repo, &["show", &format!("{kept}:tides.csv")]).lines().count(), 4);
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(said(&repo, &["status", "--porcelain"]), status);
        assert_eq!(said(&repo, &["branch", "--list"]), "* main");
        assert_eq!(said(&repo, &["log", "--oneline"]).lines().count(), 1);
        assert_eq!(said(&repo, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/tags"]), "refs/heads/main");
        assert_eq!(std::fs::read_dir(home.join("tmp")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn names_are_looked_up_together_and_each_that_is_not_there_is_known_as_such() {
        let (home, repo) = repository("objects");
        let head = word(git(&repo).args(["rev-parse", "HEAD"])).unwrap();
        let tree = word(git(&repo).args(["rev-parse", "HEAD^{tree}"])).unwrap();
        let none = "0123456789abcdef0123456789abcdef01234567";
        let asked = ["HEAD^{commit}", "refs/heads/none", "", "HEAD\nHEAD", none, "HEAD^{tree}"].map(str::to_owned);
        let found = objects(&repo, &asked).unwrap();
        assert_eq!(found, [Some(head), None, None, None, None, Some(tree)]);
        assert_eq!(objects(&repo, &[]).unwrap(), []);

        let empty = home.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        run(&empty, &["init", "--quiet"]);
        assert_eq!(objects(&empty, &asked[..1]).unwrap(), [None], "nothing is committed yet");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn two_snapshots_are_compared_file_by_file() {
        let (home, repo) = repository("compared");
        let before = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/before").unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide\n").unwrap();
        std::fs::write(repo.join("chart.png"), [0_u8, 159, 146, 150, 0, 1]).unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        let after = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/after").unwrap();

        let files = changed(&repo, &before, &after).unwrap();
        let file = |path: &str, how, lines| Changed { path: path.into(), how, lines };
        assert_eq!(
            files,
            [
                file("README.md", How::Removed, Some((0, 1))),
                file("chart.png", How::Added, None),
                file("notes.txt", How::Added, Some((1, 0))),
                file("tides.csv", How::Changed, Some((2, 1))),
            ]
        );
        let (shown, cut) = diff(&repo, &before, &after, "tides.csv").unwrap();
        assert!(!cut);
        assert!(shown.contains("@@ -1,3 +1,4 @@"), "{shown}");
        assert!(shown.contains("-tue,05:03\n+tue,05:10\n+wed,05:51\n"), "{shown}");
        out(git(&repo).args(["config", "diff.suppressBlankEmpty", "true"])).unwrap();
        std::fs::write(repo.join("notes.txt"), "a\n\nb\n").unwrap();
        let blank = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/3/before").unwrap();
        std::fs::write(repo.join("notes.txt"), "a\n\nc\n").unwrap();
        let past = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/3/after").unwrap();
        assert!(diff(&repo, &blank, &past, "notes.txt").unwrap().0.contains("\n a\n \n-b\n+c\n"));
        std::fs::write(repo.join("notes.txt"), "spring tide\n").unwrap();
        let same = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/2/before").unwrap();
        assert_eq!(changed(&repo, &after, &same).unwrap(), []);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_folder_that_only_looks_like_a_repository_is_not_taken_for_one() {
        let home = std::env::temp_dir().join(format!("mf-files-{}-fake", std::process::id()));
        std::fs::create_dir_all(home.join("repo/.git")).unwrap();
        assert!(!is_repository(&home.join("repo")));
        std::fs::write(home.join("repo/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(is_repository(&home.join("repo")));
        assert!(record(&home.join("tmp"), &home.join("repo"), "refs/icebow/turns/w1/1/before").is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn first_change_finds_the_first_changed_line_in_a_diff() {
        let diff = "diff --git a/tides.csv b/tides.csv\nindex 1a2b..3c4d 100644\n--- a/tides.csv\n+++ b/tides.csv\n\
                    @@ -1,3 +1,3 @@\n day,high\n-tue,05:03\n+tue,05:10\n\n\\ No newline at end of file\n";
        let picture =
            "diff --git a/chart.png b/chart.png\nnew file mode 100644\nBinary files /dev/null and b/chart.png differ\n";
        assert_eq!(first_change(diff), Some(2));
        assert_eq!(first_change("--- a/x\n+++ b/x\n@@ -0,0 +1,2 @@\n+one\n+two\n"), Some(1));
        assert_eq!(first_change(picture), None);
        assert_eq!(first_change(""), None);
    }

    #[test]
    fn repositories_in_discovers_direct_and_nested_repos_without_duplicates() {
        let root = std::env::temp_dir().join(format!("mf-files-{}-nested", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let make_repo = |path: &Path| {
            std::fs::create_dir_all(path.join(".git")).unwrap();
            std::fs::write(path.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        };
        let workspace = root.join("115");
        let lab = workspace.join("115Lab");
        let api = workspace.join("packages/api");
        let portkey = root.join("Portkey");
        let hidden = workspace.join(".hidden-repo");
        let ignored = workspace.join("node_modules/ignored-repo");
        make_repo(&lab);
        make_repo(&api);
        make_repo(&portkey);
        make_repo(&hidden);
        make_repo(&ignored);

        let found = repositories_in(&[workspace.clone(), portkey.clone(), lab.clone()]);
        assert_eq!(found, vec![portkey, lab, api]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn worktree_git_dirs_resolves_verified_linked_worktrees_and_rejects_crafted_pointers() {
        let (home, repo) = repository("worktree-git-dirs");
        // Regular repo keeps `.git` inside itself, so it needs no external git directory.
        assert!(worktree_git_dirs(&repo).is_empty());

        let clean = |path: PathBuf| strip_verbatim_prefix(&std::fs::canonicalize(path).unwrap());

        let wt = home.join("wt/linked");
        out(git(&repo).args(["worktree", "add", "--quiet", "-b", "wt-branch", &wt.to_string_lossy(), "main"])).unwrap();
        let common = clean(repo.join(".git"));
        let wt_gitdir = clean(git_dir(&wt).unwrap());
        let expected_linked = vec![common.join("objects"), common.join("refs"), common.join("logs"), wt_gitdir.clone()];
        assert_eq!(worktree_git_dirs(&wt), expected_linked);
        // Never returns `.git` itself, `hooks`, or `config`.
        assert!(!worktree_git_dirs(&wt).contains(&common));
        assert!(!worktree_git_dirs(&wt).contains(&common.join("hooks")));

        // Subfolders inside a linked worktree resolve to the same safe subdirectories.
        let nested = wt.join("sub/dir");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(worktree_git_dirs(&nested), expected_linked);

        // Bare repository worktrees resolve to the bare repo's objects/refs/(logs) + worktree gitdir.
        let bare = home.join("bare.git");
        out(git(&home).args(["clone", "--quiet", "--bare", &repo.to_string_lossy(), &bare.to_string_lossy()])).unwrap();
        let bare_wt = home.join("wt/from-bare");
        out(git(&bare).args(["worktree", "add", "--quiet", "-b", "bare-branch", &bare_wt.to_string_lossy(), "main"]))
            .unwrap();
        let clean_bare = clean(bare.clone());
        let bare_wt_gitdir = clean(git_dir(&bare_wt).unwrap());
        let mut expected_bare = vec![clean_bare.join("objects"), clean_bare.join("refs")];
        if clean_bare.join("logs").is_dir() {
            expected_bare.push(clean_bare.join("logs"));
        }
        expected_bare.push(bare_wt_gitdir);
        assert_eq!(worktree_git_dirs(&bare_wt), expected_bare);

        // Relative `gitdir:` pointers work when the backpointer still matches.
        let rel_wt = home.join("wt/relative");
        out(git(&repo).args(["worktree", "add", "--quiet", "-b", "rel-branch", &rel_wt.to_string_lossy(), "main"]))
            .unwrap();
        let rel_gitdir = clean(git_dir(&rel_wt).unwrap());
        let rel_name = rel_gitdir.file_name().unwrap().to_string_lossy();
        std::fs::write(rel_wt.join(".git"), format!("gitdir: ../../repo/.git/worktrees/{rel_name}\n")).unwrap();
        assert_eq!(
            worktree_git_dirs(&rel_wt),
            vec![common.join("objects"), common.join("refs"), common.join("logs"), rel_gitdir.clone()]
        );

        // Crafted `.git` pointing to an unrelated directory or another worktree's gitdir is rejected.
        let fake_other = home.join("fake-unrelated");
        std::fs::create_dir_all(&fake_other).unwrap();
        let secret = home.join("secret");
        std::fs::create_dir_all(&secret).unwrap();
        std::fs::write(fake_other.join(".git"), format!("gitdir: {}\n", secret.display())).unwrap();
        assert!(worktree_git_dirs(&fake_other).is_empty());

        let hijacked = home.join("hijacked");
        std::fs::create_dir_all(&hijacked).unwrap();
        std::fs::write(hijacked.join(".git"), format!("gitdir: {}\n", rel_gitdir.display())).unwrap();
        assert!(worktree_git_dirs(&hijacked).is_empty());

        // Self-crafted fake gitdir inside the session folder pointing `commondir` at another repo
        // MUST be rejected because `gitdir` is not directly inside `<common>/worktrees/`.
        let spoofed = home.join("spoofed");
        let fake_gitdir = spoofed.join("fake-gitdir");
        std::fs::create_dir_all(&fake_gitdir).unwrap();
        std::fs::write(spoofed.join(".git"), format!("gitdir: {}\n", fake_gitdir.display())).unwrap();
        std::fs::write(fake_gitdir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(fake_gitdir.join("gitdir"), format!("{}\n", spoofed.join(".git").display())).unwrap();
        std::fs::write(fake_gitdir.join("commondir"), format!("{}\n", common.display())).unwrap();
        assert!(worktree_git_dirs(&spoofed).is_empty());

        // Same spoof attempt without `commondir` must also be rejected (no fallback).
        std::fs::remove_file(fake_gitdir.join("commondir")).unwrap();
        assert!(worktree_git_dirs(&spoofed).is_empty());

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn in_repository_walks_ancestors_across_subfolders_and_worktrees_and_respects_ceilings_and_broken_git() {
        let (home, repo) = repository("in-repository");
        let sub = repo.join("packages/app");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(in_repository(&repo));
        assert!(in_repository(&sub));
        assert!(!is_repository(&sub));

        // Linked worktree and a subfolder inside it both count.
        let wt = home.join("wt/linked");
        out(git(&repo).args(["worktree", "add", "--quiet", "-b", "wt-sub", &wt.to_string_lossy(), "main"])).unwrap();
        let wt_sub = wt.join("packages/app");
        std::fs::create_dir_all(&wt_sub).unwrap();
        assert!(in_repository(&wt));
        assert!(in_repository(&wt_sub));

        // A folder outside any repository (and a nonexistent path inside a repo) does not count.
        let outside = home.join("plain/notes");
        std::fs::create_dir_all(&outside).unwrap();
        assert!(!in_repository(&outside));
        assert!(!in_repository(&repo.join("does-not-exist")));

        // Empty or incomplete `.git/` folders do not count on their own, and are skipped when an
        // outer valid repository exists (matching git's discovery).
        let empty_standalone = home.join("empty-git");
        std::fs::create_dir_all(empty_standalone.join(".git")).unwrap();
        assert!(!in_repository(&empty_standalone));
        let partial_standalone = home.join("partial-git");
        std::fs::create_dir_all(partial_standalone.join(".git")).unwrap();
        std::fs::write(partial_standalone.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(!in_repository(&partial_standalone));

        let empty_inside = repo.join("stray-empty/nested");
        std::fs::create_dir_all(repo.join("stray-empty/.git")).unwrap();
        std::fs::create_dir_all(&empty_inside).unwrap();
        assert!(in_repository(&empty_inside));

        // Broken `.git` files (garbage or dangling `gitdir:`) neither count on their own nor leak
        // past the boundary into an enclosing repository.
        let broken_standalone = home.join("broken-file");
        std::fs::create_dir_all(&broken_standalone).unwrap();
        std::fs::write(broken_standalone.join(".git"), "gitdir: /nonexistent/gitdir\n").unwrap();
        assert!(!in_repository(&broken_standalone));

        let broken_inside = repo.join("broken-sub/nested");
        std::fs::create_dir_all(&broken_inside).unwrap();
        std::fs::write(repo.join("broken-sub/.git"), "not a gitdir\n").unwrap();
        assert!(!in_repository(&broken_inside));
        std::fs::write(repo.join("broken-sub/.git"), "gitdir: /nonexistent/gitdir\n").unwrap();
        assert!(!in_repository(&broken_inside));

        // A dotfiles repository at `$HOME` must not make unrelated folders under `$HOME` count,
        // while repositories nested inside `$HOME` (and their subfolders) still do.
        let fake_home = home.join("fake-home");
        std::fs::create_dir_all(&fake_home).unwrap();
        run(&fake_home, &["init", "--quiet"]);
        let unrelated = fake_home.join(".icebow/general");
        std::fs::create_dir_all(&unrelated).unwrap();
        assert!(find_enclosing_git(&unrelated, Some(&fake_home)).is_none());
        assert!(find_enclosing_git(&fake_home, Some(&fake_home)).is_some());

        let nested_repo = fake_home.join("code/monorepo");
        std::fs::create_dir_all(&nested_repo).unwrap();
        run(&nested_repo, &["init", "--quiet"]);
        let nested_sub = nested_repo.join("packages/web");
        std::fs::create_dir_all(&nested_sub).unwrap();
        assert!(find_enclosing_git(&nested_repo, Some(&fake_home)).is_some());
        assert!(find_enclosing_git(&nested_sub, Some(&fake_home)).is_some());

        let _ = std::fs::remove_dir_all(home);
    }
}
