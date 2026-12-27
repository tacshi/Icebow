//! What removing a worktree would lose that `git worktree remove` lets go without a word: it looks
//! only at the files of that one worktree, and not even at those when made to.

use std::path::{Path, PathBuf};

use super::{
    branch::{in_its_trunk, on_branch},
    git, git_dir,
    managed::linked_worktrees,
    out, word,
};

/// What git keeps in a worktree's own folder while an operation there waits to be gone on with.
const PAUSED: [(&str, &str); 7] = [
    ("rebase-merge", "rebase"),
    ("rebase-apply", "rebase"),
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("sequencer", "cherry-pick or revert"),
    ("BISECT_LOG", "bisect"),
];

/// Why the worktree at `at` must stay, when removing it would lose work that git would not refuse
/// over. Its own uncommitted files are not looked at, as git does refuse over those. `head_landed`
/// says the commit it has checked out is known to have landed.
pub(super) fn lost_unseen(at: &Path, head_landed: bool) -> Option<String> {
    let git_folder = git_dir(at)?;
    if let Some(why) = beyond_files(at, &git_folder, head_landed) {
        return Some(why);
    }
    nested(at).into_iter().find_map(|inner| {
        let git_folder = git_dir(&inner)?;
        let landed = word(git(&inner).args(["rev-parse", "HEAD"])).is_ok_and(|head| in_its_trunk(&inner, &head));
        let why = if is_unchanged(&inner) || (landed && only_disposable_changed(&inner)) {
            beyond_files(&inner, &git_folder, landed)?
        } else {
            "it has uncommitted changes".to_owned()
        };
        Some(format!("it holds another worktree, {}: {why}", inner.display()))
    })
}

/// What git says is uncommitted in `folder`, whatever it is set to leave out about submodules.
fn uncommitted(folder: &Path) -> anyhow::Result<Vec<u8>> {
    out(git(folder).args(["status", "--porcelain=v1", "-z", "--untracked-files=normal", "--ignore-submodules=none"]))
}

fn is_unchanged(folder: &Path) -> bool {
    uncommitted(folder).is_ok_and(|changes| changes.is_empty())
}

/// Whether all that is uncommitted in `folder` are new lock and setup files, which can go with a
/// worktree whose work has landed.
pub(super) fn only_disposable_changed(folder: &Path) -> bool {
    let Ok(raw) = uncommitted(folder) else { return false };
    raw.split(|b| *b == 0).filter(|entry| !entry.is_empty()).all(|entry| {
        let Some(path_bytes) = entry.strip_prefix(b"?? ") else {
            return false;
        };
        let Ok(rel) = std::str::from_utf8(path_bytes) else {
            return false;
        };
        if rel.is_empty() || rel.ends_with('/') {
            return false;
        }
        let Some(name) = Path::new(rel).file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        matches!(
            name,
            "Cargo.lock"
                | "package-lock.json"
                | "pnpm-lock.yaml"
                | "yarn.lock"
                | "bun.lock"
                | "bun.lockb"
                | ".DS_Store"
                | "Thumbs.db"
                | ".setup-ran"
        )
    })
}

fn beyond_files(at: &Path, git_folder: &Path, head_landed: bool) -> Option<String> {
    if let Some(what) = paused(git_folder) {
        return Some(format!("a {what} is paused in it"));
    }
    if !head_landed && on_branch(at).is_none() && holds_loose_commits(at, git_folder) {
        return Some("it is on no branch, and has commits no branch has".to_owned());
    }
    submodules(at, git_folder).into_iter().find_map(|kept| {
        if let Some(what) = paused(&kept) {
            return Some(format!("a {what} is paused in its submodule at {}", kept.display()));
        }
        // Git tells of a submodule's changes, but not of those in one inside it that is set to be ignored.
        let has = if checked_out_at(&kept).is_some_and(|folder| !is_unchanged(&folder)) {
            "uncommitted changes"
        } else {
            unpushed(&kept)?
        };
        Some(format!("its submodule at {} has {has}", kept.display()))
    })
}

fn paused(git_folder: &Path) -> Option<&'static str> {
    PAUSED.iter().find(|(name, _)| git_folder.join(name).exists()).map(|(_, what)| *what)
}

/// The other worktrees of this repository in folders inside `at`, as agents make them in ones git
/// ignores, such as `.claude/worktrees`.
fn nested(at: &Path) -> Vec<PathBuf> {
    let Ok(root) = at.canonicalize() else { return Vec::new() };
    let inside = |path: &PathBuf| path.canonicalize().is_ok_and(|path| path != root && path.starts_with(&root));
    linked_worktrees(at).unwrap_or_default().into_iter().filter(inside).collect()
}

/// Whether the commit checked out on no branch in `at` is on none, neither merged nor the one the
/// worktree was made at, which is a pull request's when it was checked out to be read.
fn holds_loose_commits(at: &Path, git_folder: &Path) -> bool {
    let Ok(head) = word(git(at).args(["rev-parse", "--verify", "--quiet", "HEAD"])) else { return false };
    let made_at = moves(git_folder).into_iter().next().map(|(commit, _)| commit);
    let mut asked = git(at);
    asked.args(["rev-list", "--ignore-missing", "--max-count=1", &head, "--not", "--branches", "--tags", "--remotes"]);
    asked.args(made_at);
    holds_any(&mut asked) && !in_its_trunk(at, &head)
}

/// The repositories of the submodules of the worktree at `at`, which go with it: those git keeps in
/// the worktree's own folder, checked out or not, and those that are whole in their own.
fn submodules(at: &Path, git_folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut look = vec![git_folder.join("modules")];
    while let Some(folder) = look.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.join("HEAD").is_file() && path.join("objects").is_dir() {
                look.push(path.join("modules"));
                found.push(path);
            } else if path.is_dir() {
                look.push(path);
            }
        }
    }
    let staged = out(git(at).args(["ls-files", "--stage", "-z"])).unwrap_or_default();
    let whole = staged.split(|byte| *byte == 0).filter_map(|entry| {
        let entry = std::str::from_utf8(entry.strip_prefix(b"160000 ")?).ok()?;
        let kept = at.join(entry.split_once('\t')?.1).join(".git");
        kept.is_dir().then_some(kept)
    });
    found.extend(whole);
    found
}

/// The folder the submodule kept in `kept` is checked out in, if it is.
fn checked_out_at(kept: &Path) -> Option<PathBuf> {
    let folder = if kept.ends_with(".git") {
        kept.parent()?.to_owned()
    } else {
        kept.join(word(git(kept).args(["config", "--file"]).arg(kept.join("config")).arg("core.worktree")).ok()?)
    };
    folder.join(".git").exists().then_some(folder)
}

/// The commits handed to git at once: Windows takes only so long a command.
const ASKED_AT_ONCE: usize = 200;

/// What the submodule kept in `kept` has that none of its remotes has. A commit it was only moved to
/// does not count: git may have fetched it by its id, on no branch.
fn unpushed(kept: &Path) -> Option<&'static str> {
    // Its own setting names a folder that may be gone, which git would not start in.
    let asks = || {
        let mut asked = git(kept);
        asked.env("GIT_DIR", kept).env("GIT_WORK_TREE", kept);
        asked
    };
    if word(asks().args(["rev-parse", "--verify", "--quiet", "refs/stash"])).is_ok() {
        return Some("a stash");
    }
    let moves = moves(kept);
    let only_moved = |how: &str| ["clone", "checkout", "reset", "branch"].iter().any(|way| how.starts_with(way));
    let mut from: Vec<&str> =
        moves.iter().filter(|(_, how)| !only_moved(how)).map(|(commit, _)| commit.as_str()).collect();
    from.sort_unstable();
    from.dedup();
    from.push("--branches");
    if moves.is_empty() {
        from.push("HEAD");
    }
    let only_here = |some: &[&str]| {
        let mut asked = asks();
        asked.args(["rev-list", "--ignore-missing", "--max-count=1"]).args(some).args(["--not", "--remotes"]);
        holds_any(&mut asked)
    };
    from.chunks(ASKED_AT_ONCE).any(only_here).then_some("commits that were never pushed")
}

/// Whether git lists a commit, or could not say.
fn holds_any(asked: &mut std::process::Command) -> bool {
    word(asked).map_or(true, |listed| !listed.is_empty())
}

/// The commits HEAD was moved to in the repository or worktree kept in `git_folder`, the oldest
/// first, each with what moved it there.
fn moves(git_folder: &Path) -> Vec<(String, String)> {
    let log = std::fs::read(git_folder.join("logs").join("HEAD")).unwrap_or_default();
    let read = |line: &str| {
        let (ids, how) = line.split_once('\t').unwrap_or((line, ""));
        Some((ids.split(' ').nth(1)?.to_owned(), how.to_owned()))
    };
    String::from_utf8_lossy(&log).lines().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use icebow_proto::Base;

    use super::*;
    use crate::files::Worktree;

    fn run(at: &Path, args: &[&str]) -> String {
        let done = git(at)
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .env("GIT_SEQUENCE_EDITOR", "echo break >")
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).trim().to_owned()
    }

    fn repository(at: &Path) {
        std::fs::create_dir_all(at).unwrap();
        run(at, &["init", "--quiet"]);
        std::fs::write(at.join(".gitattributes"), crate::files::EXACT_BYTES).unwrap();
        std::fs::write(at.join(".gitignore"), ".claude/\n").unwrap();
        std::fs::write(at.join("tides.csv"), "day,high\n").unwrap();
        run(at, &["add", "--all"]);
        run(at, &["commit", "--quiet", "-m", "first"]);
    }

    fn worktree(name: &str) -> (PathBuf, Worktree) {
        let home = std::env::temp_dir().join(format!("mf-unsaved-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        repository(&repo);
        let worktree = Worktree::of(&home, "w7", "repo", repo);
        worktree.make_from(Base::Trunk).unwrap();
        (home, worktree)
    }

    fn kept(worktree: &Worktree, landed: bool, over: &str) {
        let why = lost_unseen(&worktree.at, landed).unwrap_or_default();
        assert!(why.contains(over), "kept over {over:?}: {why:?}");
        assert!(!worktree.remove_settled(landed) && worktree.at.is_dir());
    }

    #[test]
    fn a_worktree_with_a_paused_rebase_stays_for_the_edits_git_put_aside() {
        let (home, worktree) = worktree("rebase");
        run(&worktree.at, &["commit", "--quiet", "--allow-empty", "-m", "fix tuesday"]);
        std::fs::write(worktree.at.join("tides.csv"), "day,high\nmon,04:12\n").unwrap();
        run(&worktree.at, &["rebase", "--quiet", "--interactive", "--autostash", "HEAD~1"]);
        assert_eq!(run(&worktree.at, &["status", "--porcelain"]), "", "git sees nothing to lose");
        kept(&worktree, true, "rebase is paused");
        run(&worktree.at, &["rebase", "--abort"]);
        run(&worktree.at, &["checkout", "--quiet", "--", "tides.csv"]);
        assert!(worktree.remove_settled(false), "nothing waits in it any more");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_stays_while_any_operation_is_paused_in_it() {
        let (home, worktree) = worktree("paused");
        let git_folder = git_dir(&worktree.at).unwrap();
        for (name, what) in PAUSED {
            std::fs::write(git_folder.join(name), "").unwrap();
            kept(&worktree, true, &format!("{what} is paused"));
            std::fs::remove_file(git_folder.join(name)).unwrap();
        }
        assert!(worktree.remove_settled(false));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_on_no_branch_stays_for_its_own_commits_and_goes_without_any() {
        let (home, worktree) = worktree("loose");
        run(&worktree.at, &["checkout", "--quiet", "--detach"]);
        assert_eq!(lost_unseen(&worktree.at, false), None, "it is where main is");
        run(&worktree.at, &["commit", "--quiet", "--allow-empty", "-m", "on no branch"]);
        kept(&worktree, false, "on no branch");
        assert_eq!(lost_unseen(&worktree.at, true), None, "unless they landed, as squashed into the trunk");
        run(&worktree.at, &["branch", "tide-fix"]);
        assert!(worktree.remove_settled(false), "a branch has them");

        // A pull request read on no branch, whose own ref went once it was merged.
        let read = home.join("read");
        let commit = run(&worktree.origin, &["rev-parse", "tide-fix"]);
        run(&worktree.origin, &["worktree", "add", "--quiet", "--detach", &read.to_string_lossy(), &commit]);
        run(&worktree.origin, &["branch", "--quiet", "-D", "tide-fix"]);
        assert_eq!(lost_unseen(&read, false), None, "nothing was made there");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_stays_for_the_work_in_one_an_agent_made_inside_it() {
        let (home, worktree) = worktree("nested");
        let inner = worktree.at.join(".claude").join("worktrees").join("agent");
        run(&worktree.at, &["worktree", "add", "--quiet", "-b", "agent", &inner.to_string_lossy()]);
        std::fs::write(inner.join("draft.rs"), "pub fn draft() {}\n").unwrap();
        assert_eq!(run(&worktree.at, &["status", "--porcelain"]), "", "git sees nothing to lose");
        kept(&worktree, false, "uncommitted changes");
        std::fs::rename(inner.join("draft.rs"), inner.join("Cargo.lock")).unwrap();
        assert_eq!(lost_unseen(&worktree.at, false), None, "a lock file can go where all else landed");
        run(&inner, &["commit", "--quiet", "--allow-empty", "-m", "not landed"]);
        kept(&worktree, false, "uncommitted changes");
        run(&inner, &["add", "--all"]);
        run(&inner, &["checkout", "--quiet", "--detach"]);
        run(&inner, &["commit", "--quiet", "-m", "draft"]);
        kept(&worktree, true, "on no branch");
        run(&inner, &["switch", "--quiet", "-C", "agent"]);
        assert!(worktree.remove_settled(false), "the branch keeps what the inner one made");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_stays_for_commits_only_its_submodule_has() {
        let (home, worktree) = worktree("submodule");
        let library = home.join("library");
        repository(&library);
        run(&library, &["switch", "--quiet", "--detach"]);
        run(&worktree.at, &["submodule", "--quiet", "add", &library.to_string_lossy(), "library"]);
        run(&worktree.at, &["commit", "--quiet", "-m", "add the library"]);
        assert_eq!(lost_unseen(&worktree.at, true), None, "the library's remote has all of it");

        let inner = worktree.at.join("library");
        run(&inner, &["commit", "--quiet", "--allow-empty", "-m", "only here"]);
        run(&worktree.at, &["commit", "--quiet", "--all", "-m", "a newer library"]);
        assert_eq!(run(&worktree.at, &["status", "--porcelain"]), "", "git sees nothing to lose");
        kept(&worktree, true, "never pushed");
        run(&inner, &["push", "--quiet", "origin", "HEAD:refs/heads/tide-fix"]);
        assert_eq!(lost_unseen(&worktree.at, true), None, "it was pushed");

        run(&inner, &["commit", "--quiet", "--allow-empty", "-m", "left behind"]);
        run(&worktree.at, &["submodule", "--quiet", "update"]);
        run(&worktree.at, &["submodule", "--quiet", "deinit", "--force", "library"]);
        kept(&worktree, true, "never pushed");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_stays_for_what_waits_in_a_submodule_and_in_one_inside_it() {
        let (home, worktree) = worktree("submodules");
        let (library, tables) = (home.join("library"), home.join("tables"));
        repository(&tables);
        repository(&library);
        run(&library, &["submodule", "--quiet", "add", &tables.to_string_lossy(), "tables"]);
        run(&library, &["config", "--file", ".gitmodules", "submodule.tables.ignore", "all"]);
        run(&library, &["commit", "--quiet", "--all", "-m", "add the tables"]);
        run(&worktree.at, &["submodule", "--quiet", "add", &library.to_string_lossy(), "library"]);
        run(&worktree.at, &["submodule", "--quiet", "update", "--init", "--recursive"]);
        run(&worktree.at, &["commit", "--quiet", "-m", "add the library"]);
        assert_eq!(lost_unseen(&worktree.at, true), None);

        let (outer, inner) = (worktree.at.join("library"), worktree.at.join("library").join("tables"));
        std::fs::write(inner.join("draft.csv"), "day,low\n").unwrap();
        assert!(uncommitted(&worktree.at).unwrap().is_empty(), "git sees nothing to lose");
        kept(&worktree, true, "uncommitted changes");
        std::fs::remove_file(inner.join("draft.csv")).unwrap();

        std::fs::write(outer.join("tides.csv"), "day,high\nmon,04:12\n").unwrap();
        run(&outer, &["stash", "--quiet"]);
        kept(&worktree, true, "a stash");
        run(&outer, &["stash", "drop", "--quiet"]);

        let paused = git_dir(&outer).unwrap().join("CHERRY_PICK_HEAD");
        std::fs::write(&paused, "").unwrap();
        kept(&worktree, true, "cherry-pick is paused in its submodule");
        std::fs::remove_file(paused).unwrap();
        assert!(worktree.remove_settled(true), "nothing waits in them any more");
        let _ = std::fs::remove_dir_all(home);
    }
}
