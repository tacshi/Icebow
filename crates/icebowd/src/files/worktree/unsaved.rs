//! What removing a worktree would lose that `git worktree remove` lets go without a word: it looks
//! only at the files of that one worktree, and not even at those when made to.

use std::path::{Path, PathBuf};

use crate::files::{
    branch::{in_its_trunk, on_branch},
    git::{git, out, refs::git_dir, word},
    worktree::listed,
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
    let Ok(inside) = nested(at) else {
        return Some("git could not say which other worktrees are in it".to_owned());
    };
    inside.into_iter().find_map(|inner| {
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
fn nested(at: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let root = at.canonicalize()?;
    let inside = |path: &PathBuf| path.canonicalize().is_ok_and(|path| path != root && path.starts_with(&root));
    Ok(listed(at)?.into_iter().map(|one| one.at).filter(inside).collect())
}

/// Whether the commit checked out on no branch in `at` is on none, neither merged nor the one the
/// worktree was made at, which is a pull request's when it was checked out to be read.
fn holds_loose_commits(at: &Path, git_folder: &Path) -> bool {
    let Ok(head) = word(git(at).args(["rev-parse", "--verify", "--quiet", "HEAD"])) else { return false };
    let moves = moves(git_folder);
    let made_at = moves.first().filter(|first| first.is_making()).map(|first| &first.to);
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
    // Git forgets moves with time. A commit it was moved to later may then be one made there before.
    let all_known =
        moves.first().is_some_and(Move::is_making) && moves.windows(2).all(|pair| pair[0].to == pair[1].from);
    let mut from: Vec<&str> =
        moves.iter().filter(|one| !(all_known && one.is_only_there())).map(|one| one.to.as_str()).collect();
    if !all_known {
        from.extend(moves.iter().map(|one| one.from.as_str()).filter(|id| !is_none(id)));
    }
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

/// A move of HEAD from one commit to another, and what made it.
struct Move {
    from: String,
    to: String,
    how: String,
}

impl Move {
    /// Whether it is how the repository or worktree was made. One made on a branch without commits
    /// begins with a commit instead, and one whose first moves git forgot with any other.
    fn is_making(&self) -> bool {
        is_none(&self.from) && (self.how.is_empty() || self.how.starts_with("clone"))
    }

    /// Whether it went to a commit that was there already.
    fn is_only_there(&self) -> bool {
        self.is_making() || ["checkout", "reset", "branch"].iter().any(|way| self.how.starts_with(way))
    }
}

/// Whether `id` is what git writes for no commit.
fn is_none(id: &str) -> bool {
    id.bytes().all(|digit| digit == b'0')
}

/// The moves of HEAD that git still knows of in the repository or worktree kept in `git_folder`,
/// the oldest first.
fn moves(git_folder: &Path) -> Vec<Move> {
    let log = std::fs::read(git_folder.join("logs").join("HEAD")).unwrap_or_default();
    let read = |line: &str| {
        let (ids, how) = line.split_once('\t').unwrap_or((line, ""));
        let mut ids = ids.split(' ').map(str::to_owned);
        Some(Move { from: ids.next()?, to: ids.next()?, how: how.to_owned() })
    };
    String::from_utf8_lossy(&log).lines().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use icebow_proto::Base;

    use super::*;
    use crate::files::{Worktree, tests::run};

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

    /// Leaves of the log of HEAD in `git_folder` only the last `count` moves, as git does with time.
    fn forget_all_but(git_folder: &Path, count: usize) {
        let log = git_folder.join("logs").join("HEAD");
        let text = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let left: String = lines[lines.len() - count..].iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(log, left).unwrap();
    }

    #[test]
    fn a_worktree_on_no_branch_stays_for_its_own_commits_once_git_forgot_how_it_was_made() {
        let (home, worktree) = worktree("forgotten");
        run(&worktree.at, &["checkout", "--quiet", "--detach"]);
        run(&worktree.at, &["commit", "--quiet", "--allow-empty", "-m", "on no branch"]);
        let git_folder = git_dir(&worktree.at).unwrap();
        forget_all_but(&git_folder, 1);
        kept(&worktree, false, "on no branch");
        run(&worktree.at, &["reflog", "expire", "--expire=all", "HEAD"]);
        kept(&worktree, false, "on no branch");

        // One made on a branch without commits begins with a commit of its own.
        let orphan = home.join("orphan");
        run(&worktree.origin, &["worktree", "add", "--quiet", "--detach", &orphan.to_string_lossy()]);
        run(&orphan, &["switch", "--quiet", "--orphan", "notes"]);
        std::fs::write(git_dir(&orphan).unwrap().join("logs").join("HEAD"), "").unwrap();
        run(&orphan, &["commit", "--quiet", "--allow-empty", "-m", "first note"]);
        run(&orphan, &["checkout", "--quiet", "--detach"]);
        run(&orphan, &["branch", "--quiet", "-D", "notes"]);
        assert!(lost_unseen(&orphan, false).is_some_and(|why| why.contains("on no branch")));
        let _ = std::fs::remove_dir_all(home);
    }

    #[cfg(unix)]
    #[test]
    fn a_worktree_stays_for_the_work_in_one_inside_it_whatever_its_name() {
        for name in ["agent ", "two\nlines"] {
            let (home, worktree) = worktree("odd-names");
            let inner = worktree.at.join(".claude").join("worktrees").join(name);
            run(&worktree.at, &["worktree", "add", "--quiet", "-b", "agent", &inner.to_string_lossy()]);
            std::fs::write(inner.join("draft.rs"), "pub fn draft() {}\n").unwrap();
            kept(&worktree, false, "uncommitted changes");
            let _ = std::fs::remove_dir_all(home);
        }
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
    fn a_submodule_moved_back_to_its_own_commit_keeps_its_worktree_once_git_forgot_making_it() {
        let (home, worktree) = worktree("submodule-forgotten");
        let library = home.join("library");
        repository(&library);
        run(&worktree.at, &["submodule", "--quiet", "add", &library.to_string_lossy(), "library"]);
        run(&worktree.at, &["commit", "--quiet", "-m", "add the library"]);
        let inner = worktree.at.join("library");
        run(&inner, &["checkout", "--quiet", "--detach"]);
        run(&inner, &["commit", "--quiet", "--allow-empty", "-m", "only here"]);
        run(&worktree.at, &["commit", "--quiet", "--all", "-m", "a newer library"]);
        run(&inner, &["checkout", "--quiet", "main"]);
        run(&worktree.at, &["submodule", "--quiet", "update"]);
        forget_all_but(&git_dir(&inner).unwrap(), 1);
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
