//! What goes from one of the person's computers to another. Here, a repository carried along with a
//! session: the commits that computer has not got, the files as they are, committed or not, and what
//! the session's turns began and ended with. Beside it, what places are called there (`repath`), and
//! files that go as one (`parcel`).

pub(crate) mod parcel;
pub(super) mod repath;

use std::{
    collections::{BTreeSet, HashMap},
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::{branch::succeeds, bundle, git, git_output, is_repository, on_branch, out, record, trunk, word};

/// The most a file git leaves out may hold to be brought along: settings and keys do, builds do not.
const MOST_LEFT_OUT: u64 = 1024 * 1024;
/// The most of them that are offered.
const MOST_OFFERED: usize = 20;

/// How a repository was as it left, for the computer it goes to: all of it is in the bundle beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Carried {
    /// The commit checked out.
    pub head: String,
    /// The files as they were, as a tree.
    pub files: String,
    /// The branch checked out: none on a commit of its own.
    #[serde(default)]
    pub branch: Option<String>,
    /// Where the branch was on the remote.
    #[serde(default)]
    pub pushed: Option<String>,
}

/// What of a repository would come along.
#[derive(Debug, Default)]
pub(crate) struct Along {
    /// How many files have changes that are not committed.
    pub files: u32,
    /// How many commits are nowhere else.
    pub commits: u32,
    /// The files that git leaves out and work there may need, which come only if asked for.
    pub left_out: Vec<String>,
}

/// A repository that is packed: how it was, the trees its turns are named by there, and what git left
/// out of it.
pub(crate) struct Packed {
    pub carried: Carried,
    pub trees: HashMap<String, String>,
    pub left_out: Vec<String>,
}

/// The ref that holds what a session carried, or was carried with: it goes with the session's other
/// snapshots.
fn carrier(session: &str) -> String {
    format!("refs/icebow/turns/{session}/moved")
}

/// What of `folder` would come along.
pub(crate) fn look(folder: &Path) -> Along {
    if !is_repository(folder) {
        return Along::default();
    }
    let files = super::loose(folder).map_or(0, |files| files.len() as u32);
    Along { files, commits: commits_only_here(folder), left_out: left_out(folder) }
}

/// Packs what `folder` holds into the file `bundle`, without the commits in `have`, and says how the
/// repository was. `snapshots` are commits of the session's turns: each comes back as the tree that
/// names the same files, which is in the bundle too, unless it is gone.
pub(crate) fn pack(
    scratch: &Path,
    folder: &Path,
    session: &str,
    snapshots: &BTreeSet<String>,
    have: &[String],
    bundle: &Path,
) -> Result<Packed> {
    let head = word(git(folder).args(["rev-parse", "--verify", "--quiet", "HEAD"]))
        .context("It has no commit yet, so there is nothing to send.")?;
    let name = carrier(session);
    let kept = record(scratch, folder, &name)?;
    let files = word(git(folder).args(["rev-parse", &format!("{kept}^{{tree}}")]))?;
    let trees = trees_of(folder, snapshots)?;

    // One commit holds them all, a folder for each. Its parent is the commit checked out, so what the
    // other computer has of that is not sent again.
    let all: BTreeSet<&String> = std::iter::once(&files).chain(trees.values()).collect();
    let listed: String = all.iter().enumerate().map(|(n, tree)| format!("040000 tree {tree}\t{n}\n")).collect();
    let tree = String::from_utf8_lossy(&fed(folder, &["mktree"], &listed)?).trim().to_owned();
    let sent = super::keep_after(folder, &tree, &name, Some(&head))?;

    let mut make = git(folder);
    make.args(["bundle", "create", "--quiet"]).arg(bundle).arg(&name);
    // The same files sent again within a second are the same commit, which is there by then. It goes
    // all the same: git makes no bundle of nothing.
    for commit in have.iter().filter(|&commit| *commit != sent && is_commit(folder, commit)) {
        make.arg(format!("^{commit}"));
    }
    out(&mut make).with_context(|| format!("could not pack {}", folder.display()))?;

    let branch = on_branch(folder);
    let pushed = branch.as_ref().and_then(|branch| {
        git_output(folder, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/origin/{branch}")])
    });
    Ok(Packed { carried: Carried { head, files, branch, pushed }, trees, left_out: left_out(folder) })
}

/// Takes what `bundle` holds into the repository `origin`, where a worktree can be made of it.
pub(crate) fn take_in(origin: &Path, session: &str, bundle: &Path) -> Result<()> {
    let name = carrier(session);
    out(git(origin).args(["fetch", "--quiet", "--no-tags"]).arg(bundle).arg(format!("+{name}:{name}")))
        .with_context(|| format!("could not take in what came for {}", origin.display()))?;
    Ok(())
}

/// The commits `repo` has that another computer need not send, for a session on `branch`.
pub(crate) fn known_commits(repo: &Path, session: &str, branch: Option<&str>) -> Vec<String> {
    let mut known = bundle::collect_repo_have_tips(repo);
    let own = branch.map(|branch| format!("refs/heads/{branch}"));
    for name in [Some(carrier(session)), Some(format!("refs/heads/{session}")), own].into_iter().flatten() {
        let found = git_output(repo, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")]);
        if let Some(commit) = found.filter(|commit| !known.contains(commit)) {
            known.push(commit);
        }
    }
    known
}

/// The first commit of a repository, which its copies share.
pub(crate) fn first_commit(repo: &Path) -> Option<String> {
    let roots = git_output(repo, &["rev-list", "--max-parents=0", "HEAD"])?;
    roots.lines().last().map(str::to_owned)
}

/// Whether `repo` holds `commit`.
pub(crate) fn is_commit(repo: &Path, commit: &str) -> bool {
    let named = matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
    named && succeeds(git(repo).args(["cat-file", "-e", &format!("{commit}^{{commit}}")]))
}

/// How many commits checked out in `folder` are on no remote; with no remote, how many the trunk has not.
fn commits_only_here(folder: &Path) -> u32 {
    let remote = git_output(folder, &["remote"]).is_some_and(|names| !names.is_empty());
    let counted = if remote {
        git_output(folder, &["rev-list", "--count", "HEAD", "--not", "--remotes"])
    } else {
        trunk(folder).and_then(|trunk| git_output(folder, &["rev-list", "--count", &format!("{trunk}..HEAD")]))
    };
    counted.and_then(|count| count.trim().parse().ok()).unwrap_or(0)
}

/// The files of `folder` that git leaves out and work there may need: its settings by environment, as
/// `.env.local`, and what `.worktreeinclude` names.
fn left_out(folder: &Path) -> Vec<String> {
    let listed = |args: &[&str]| -> Vec<String> {
        let told = out(git(folder).args(["ls-files", "--others", "--ignored", "-z"]).args(args)).unwrap_or_default();
        let paths = told.split(|&byte| byte == 0).filter_map(|path| std::str::from_utf8(path).ok());
        paths.filter(|path| !path.is_empty()).map(str::to_owned).collect()
    };
    // Folders come by their name alone, so that what builds leave is not walked through.
    let ignored = |by: &str| listed(&["--directory", "--no-empty-directory", by]);
    let of_environment = |path: &String| path.rsplit('/').next().is_some_and(|name| name.starts_with(".env"));
    let mut found: BTreeSet<String> = ignored("--exclude-standard").into_iter().filter(of_environment).collect();
    if folder.join(".worktreeinclude").is_file() {
        let by = "--exclude-from=.worktreeinclude";
        for path in ignored(by) {
            if path.ends_with('/') {
                // One with a few files holds keys or settings, and one with many was built.
                found.extend(
                    Some(listed(&[by, "--", &path])).filter(|files| files.len() <= MOST_OFFERED).into_iter().flatten(),
                );
            } else {
                found.insert(path);
            }
        }
    }
    let small = |path: &String| {
        std::fs::symlink_metadata(folder.join(path)).is_ok_and(|about| about.is_file() && about.len() <= MOST_LEFT_OUT)
    };
    found.into_iter().filter(small).take(MOST_OFFERED).collect()
}

/// The tree of each of `commits` that is still there.
fn trees_of(folder: &Path, commits: &BTreeSet<String>) -> Result<HashMap<String, String>> {
    if commits.is_empty() {
        return Ok(HashMap::new());
    }
    let asked: String = commits.iter().map(|commit| format!("{commit}^{{tree}}\n")).collect();
    let told = fed(folder, &["cat-file", "--batch-check=%(objectname) %(objecttype)"], &asked)?;
    let told = String::from_utf8_lossy(&told).into_owned();
    let found = commits.iter().zip(told.lines()).filter_map(|(commit, line)| {
        let tree = line.strip_suffix(" tree")?;
        Some((commit.clone(), tree.to_owned()))
    });
    Ok(found.collect())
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
    let telling = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let done = child.wait_with_output().context("git could not be run")?;
    let _ = telling.join();
    if !done.status.success() {
        bail!("git said: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(done.stdout)
}

/// Copies `path`, one of [`left_out`], from one folder to another, in place of what is there.
pub(crate) fn bring(from: &Path, to: &Path, path: &str) -> Result<()> {
    let within = |path: &Path| path.components().all(|part| matches!(part, std::path::Component::Normal(_)));
    let path = PathBuf::from(path);
    if path.as_os_str().is_empty() || !within(&path) || path.starts_with(".git") {
        bail!("{} is not a file of the project", path.display());
    }
    let at = to.join(&path);
    if let Some(folder) = at.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        let (folder, to) = (folder.canonicalize()?, to.canonicalize()?);
        if !folder.starts_with(&to) {
            bail!("{} leads out of the project", path.display());
        }
    }
    if std::fs::symlink_metadata(&at).is_ok_and(|about| !about.is_file()) {
        bail!("{} is not a file here", path.display());
    }
    std::fs::copy(from.join(&path), &at).with_context(|| format!("could not bring {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{repository, run};

    #[test]
    fn what_git_leaves_out_and_work_needs_is_offered_and_brought_within_the_project() {
        let (home, repo) = repository("carry-left-out");
        std::fs::write(repo.join(".gitignore"), "build/\n.env*\nkeys/\n").unwrap();
        std::fs::write(repo.join(".worktreeinclude"), "keys/local.pem\nbuild/\n").unwrap();
        for n in 0..=MOST_OFFERED {
            std::fs::create_dir_all(repo.join("build")).unwrap();
            std::fs::write(repo.join(format!("build/{n}.o")), "built").unwrap();
        }
        for (path, holds) in [(".env.local", "PORT=5173"), ("keys/local.pem", "key")] {
            std::fs::create_dir_all(repo.join(path).parent().unwrap()).unwrap();
            std::fs::write(repo.join(path), holds).unwrap();
        }
        assert_eq!(look(&repo).left_out, [".env.local", "keys/local.pem"]);
        assert!(look(&home).left_out.is_empty());
        let there = home.join("there");
        std::fs::create_dir_all(&there).unwrap();
        for path in left_out(&repo) {
            bring(&repo, &there, &path).unwrap();
        }
        assert_eq!(std::fs::read_to_string(there.join("keys/local.pem")).unwrap(), "key");
        for path in ["../out.txt", "/etc/hosts", ".git/config", ""] {
            assert!(bring(&repo, &there, path).is_err(), "{path}");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn commits_only_here_are_counted_from_the_remote_or_from_the_trunk() {
        let (home, repo) = repository("carry-counts");
        run(&repo, &["switch", "--quiet", "-c", "ebb"]);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "one"]);
        assert_eq!(commits_only_here(&repo), 1);
        let there = home.join("there.git");
        run(&home, &["init", "--quiet", "--bare", there.to_str().unwrap()]);
        run(&repo, &["remote", "add", "origin", there.to_str().unwrap()]);
        run(&repo, &["push", "--quiet", "origin", "ebb"]);
        assert_eq!(commits_only_here(&repo), 0);
        run(&repo, &["commit", "--quiet", "--allow-empty", "-m", "two"]);
        assert_eq!(commits_only_here(&repo), 1);
        let _ = std::fs::remove_dir_all(home);
    }
}
