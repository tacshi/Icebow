use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use super::{branch::trunk, git, word};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Remotes {
    refs: Vec<(String, String)>,
    head: Option<String>,
    head_log_len: usize,
}

/// A commit pushed to a branch on a remote, and whether that branch is the repository's trunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pushed {
    pub branch: String,
    pub commit: String,
    pub trunk: bool,
}

impl Remotes {
    pub(crate) fn of(folder: &Path) -> Remotes {
        let listed = word(git(folder).args(["for-each-ref", "--format=%(refname) %(objectname)", "refs/remotes"]));
        let pair = |line: &str| line.split_once(' ').map(|(name, commit)| (name.to_owned(), commit.to_owned()));
        let refs = listed.unwrap_or_default().lines().filter_map(pair).collect();
        let head = head_commit(folder);
        let head_log_len = head_reflog_commits(folder).len();
        Remotes { refs, head, head_log_len }
    }

    /// Whether `HEAD` points to a different commit than when `self` was captured before the turn.
    pub(crate) fn head_moved(&self, folder: &Path) -> bool {
        let now = head_commit(folder);
        now.is_some() && now != self.head
    }

    /// What was pushed since these remotes were seen: a remote branch that a push, not a fetch or a
    /// pull, has moved since `self` was captured, preferring the one matching `HEAD`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pushed_since(&self, folder: &Path) -> Option<Pushed> {
        self.pushed_all_since(folder).into_iter().next()
    }

    /// All remote branches moved by a push from this worktree (not a fetch, pull, or concurrent
    /// sibling worktree's push) since `self` was captured.
    ///
    /// Because all git worktrees share `refs/remotes/*`, only commits visited by THIS worktree's
    /// `HEAD` (at start, at end, or in its per-worktree `HEAD` reflog during the turn) are
    /// attributed here, and `(branch, commit)` pairs currently checked out in another worktree are
    /// excluded. Pushes matching `HEAD` come first; branches pushed before switching away in this
    /// worktree are still included.
    pub(crate) fn pushed_all_since(&self, folder: &Path) -> Vec<Pushed> {
        let head = head_commit(folder);
        let visited = self.visited_heads(folder, head.as_deref());
        let other_worktrees = other_worktree_branch_heads(folder);
        let now = Remotes::of(folder);
        let repo_trunk = trunk(folder);
        let mut at_head = Vec::new();
        let mut other = Vec::new();
        for (name, at) in &now.refs {
            if self.refs.contains(&(name.clone(), at.clone())) || !by_push(folder, name) {
                continue;
            }
            let branch = branch_on_remote(name);
            if branch.is_empty() {
                continue;
            }
            if !visited.contains(at.as_str()) {
                continue;
            }
            if other_worktrees.contains(&(branch.clone(), at.clone())) {
                continue;
            }
            let pushed = Pushed { trunk: repo_trunk.as_deref() == Some(branch.as_str()), branch, commit: at.clone() };
            if head.as_deref() == Some(at.as_str()) {
                if !at_head.contains(&pushed) {
                    at_head.push(pushed);
                }
            } else if !other.contains(&pushed) {
                other.push(pushed);
            }
        }
        for pushed in other {
            if !at_head.contains(&pushed) {
                at_head.push(pushed);
            }
        }
        at_head
    }

    fn visited_heads(&self, folder: &Path, current_head: Option<&str>) -> HashSet<String> {
        let mut visited = HashSet::new();
        if let Some(start) = &self.head {
            visited.insert(start.clone());
        }
        if let Some(cur) = current_head {
            visited.insert(cur.to_owned());
        }
        let log = head_reflog_commits(folder);
        let added = log.len().saturating_sub(self.head_log_len);
        for sha in log.into_iter().take(added) {
            visited.insert(sha);
        }
        visited
    }
}

fn head_commit(folder: &Path) -> Option<String> {
    word(git(folder).args(["rev-parse", "--verify", "HEAD"])).ok().filter(|s| !s.is_empty())
}

fn head_reflog_commits(folder: &Path) -> Vec<String> {
    let out = word(git(folder).args(["reflog", "show", "--format=%H", "HEAD"])).unwrap_or_default();
    out.lines().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned).collect()
}

fn canonical_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Returns branch names currently checked out in linked/main worktrees other than `folder`.
pub(crate) fn other_worktree_branches(folder: &Path) -> HashSet<String> {
    other_worktree_branch_heads(folder).into_iter().map(|(branch, _)| branch).collect()
}

/// Returns `(branch_name, head_sha)` pairs currently checked out in linked/main worktrees other
/// than `folder`, so an unmoved sibling branch pushed from another worktree is never misattributed
/// to `folder`.
fn other_worktree_branch_heads(folder: &Path) -> HashSet<(String, String)> {
    let here = word(git(folder).args(["rev-parse", "--show-toplevel"]))
        .ok()
        .filter(|p| !p.is_empty())
        .map(|p| canonical_path(Path::new(&p)))
        .unwrap_or_else(|| canonical_path(folder));
    let out = word(git(folder).args(["worktree", "list", "--porcelain"])).unwrap_or_default();
    let mut others = HashSet::new();
    let mut wt_path: Option<PathBuf> = None;
    let mut wt_head: Option<String> = None;
    let mut wt_branch: Option<String> = None;
    let mut flush = |path: &mut Option<PathBuf>, head: &mut Option<String>, branch: &mut Option<String>| {
        if let (Some(p), Some(h), Some(b)) = (path.take(), head.take(), branch.take())
            && canonical_path(&p) != here
        {
            others.insert((b, h));
        }
        *path = None;
        *head = None;
        *branch = None;
    };
    for line in out.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(&mut wt_path, &mut wt_head, &mut wt_branch);
        } else if let Some(p) = trimmed.strip_prefix("worktree ") {
            flush(&mut wt_path, &mut wt_head, &mut wt_branch);
            wt_path = Some(PathBuf::from(p));
        } else if let Some(h) = trimmed.strip_prefix("HEAD ") {
            wt_head = Some(h.trim().to_owned());
        } else if let Some(b) = trimmed.strip_prefix("branch refs/heads/") {
            wt_branch = Some(b.trim().to_owned());
        }
    }
    flush(&mut wt_path, &mut wt_head, &mut wt_branch);
    others
}

fn by_push(folder: &Path, name: &str) -> bool {
    let last = word(git(folder).args(["reflog", "show", "-n1", "--format=%gs", name, "--"]));
    last.is_ok_and(|last| last == "update by push")
}

fn branch_on_remote(name: &str) -> String {
    let branch = name.strip_prefix("refs/remotes/").and_then(|name| name.split_once('/'));
    branch.map(|(_, branch)| branch.to_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn run(folder: &Path, args: &[&str]) {
        let done = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .unwrap();
        assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    }

    #[test]
    fn a_commit_pushed_during_a_turn_is_told_apart_from_one_that_was_there_before() {
        let place = std::env::temp_dir().join(format!("icebowd-remotes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&place);
        let (remote, folder) = (place.join("remote.git"), place.join("storefront"));
        std::fs::create_dir_all(&folder).unwrap();
        run(&place, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&folder, &["init", "--quiet"]);
        std::fs::write(folder.join("tides.csv"), "mon,04:12\n").unwrap();
        run(&folder, &["add", "--all"]);
        run(&folder, &["commit", "--quiet", "-m", "first"]);
        let never = Remotes::of(&folder);
        assert_eq!(never.pushed_since(&folder), None, "nothing was pushed");
        run(&folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&folder, &["push", "--quiet", "-u", "origin", "main"]);
        let pushed = never.pushed_since(&folder).expect("the first push is a push");
        assert_eq!(pushed.branch, "main");
        assert!(pushed.trunk);
        let before = Remotes::of(&folder);
        assert_eq!(before.pushed_since(&folder), None, "what was pushed before the turn is not this turn's");
        std::fs::write(folder.join("tides.csv"), "mon,04:12\ntue,05:03\n").unwrap();
        run(&folder, &["commit", "--quiet", "-am", "tuesday"]);
        assert_eq!(before.pushed_since(&folder), None, "a commit kept here is not pushed");
        run(&folder, &["push", "--quiet"]);
        let again = before.pushed_since(&folder).expect("the second push is a push");
        assert_ne!(again.commit, pushed.commit);

        let colleague = place.join("colleague");
        run(&place, &["clone", "--quiet", remote.to_str().unwrap(), colleague.to_str().unwrap()]);
        std::fs::write(colleague.join("tides.csv"), "mon,04:12\ntue,05:03\nwed,05:51\n").unwrap();
        run(&colleague, &["commit", "--quiet", "-am", "wednesday"]);
        run(&colleague, &["push", "--quiet"]);
        let before = Remotes::of(&folder);
        run(&folder, &["pull", "--quiet", "--ff-only"]);
        assert_eq!(before.pushed_since(&folder), None, "a pull that brings someone else's commit is not a push");

        run(&folder, &["switch", "--quiet", "-c", "icebow/w7"]);
        std::fs::write(folder.join("tides.csv"), "thu,06:40\n").unwrap();
        run(&folder, &["commit", "--quiet", "-am", "thursday"]);
        let before = Remotes::of(&folder);
        run(&folder, &["push", "--quiet", "-u", "origin", "HEAD"]);
        let own = before.pushed_since(&folder).expect("a branch of its own pushed is a push");
        assert_eq!((own.branch.as_str(), own.trunk), ("icebow/w7", false));
        let before = Remotes::of(&folder);
        run(&folder, &["push", "--quiet", "origin", "HEAD:main"]);
        let onto = before.pushed_since(&folder).expect("a branch pushed onto main is a push");
        assert_eq!(onto.branch, "main", "it names the branch pushed to, not the one the folder is on");
        assert!(onto.trunk);

        run(&folder, &["switch", "--quiet", "-c", "feat/other"]);
        std::fs::write(folder.join("tides.csv"), "fri,07:15\n").unwrap();
        run(&folder, &["commit", "--quiet", "-am", "friday"]);
        let before = Remotes::of(&folder);
        run(&folder, &["push", "--quiet", "-u", "origin", "feat/other"]);
        run(&folder, &["switch", "--quiet", "main"]);
        let after_switch = before.pushed_all_since(&folder);
        assert_eq!(after_switch.len(), 1);
        assert_eq!(after_switch[0].branch, "feat/other");
        assert!(!after_switch[0].trunk);
        let _ = std::fs::remove_dir_all(&place);
    }

    #[test]
    fn sibling_worktree_pushes_are_not_attributed_to_other_sessions() {
        let place = std::env::temp_dir().join(format!("icebowd-remotes-worktree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&place);
        let (remote, main_dir, wt1, wt4) =
            (place.join("remote.git"), place.join("repo"), place.join("wt-w1"), place.join("wt-w4"));
        std::fs::create_dir_all(&main_dir).unwrap();
        run(&place, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        run(&main_dir, &["init", "--quiet"]);
        std::fs::write(main_dir.join("notes.txt"), "base\n").unwrap();
        run(&main_dir, &["add", "--all"]);
        run(&main_dir, &["commit", "--quiet", "-m", "base"]);
        run(&main_dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run(&main_dir, &["push", "--quiet", "-u", "origin", "main"]);

        // Create two sibling worktrees (w1 and w4) while main_dir stays on `main`.
        run(&main_dir, &["worktree", "add", "--quiet", "-b", "w1", wt1.to_str().unwrap(), "main"]);
        run(&main_dir, &["worktree", "add", "--quiet", "-b", "w4", wt4.to_str().unwrap(), "main"]);

        // Capture remotes before turn starts in all three checkouts.
        let before_main = Remotes::of(&main_dir);
        let before_w1 = Remotes::of(&wt1);
        let before_w4 = Remotes::of(&wt4);

        // 1. Even pushing an unmoved branch at `base` from w1 must not leak into main_dir or w4.
        run(&wt1, &["push", "--quiet", "-u", "origin", "w1"]);
        assert!(
            before_main.pushed_all_since(&main_dir).is_empty(),
            "main checkout must not claim w1's unmoved branch push"
        );
        assert!(before_w4.pushed_all_since(&wt4).is_empty(), "w4 worktree must not claim w1's unmoved branch push");
        let w1_initial = before_w1.pushed_all_since(&wt1);
        assert_eq!(w1_initial.len(), 1);
        assert_eq!(w1_initial[0].branch, "w1");

        // 2. w1 commits and pushes, then its worktree is removed before main_dir/w4 end their turns.
        let before_main = Remotes::of(&main_dir);
        let before_w1 = Remotes::of(&wt1);
        let before_w4 = Remotes::of(&wt4);
        std::fs::write(wt1.join("notes.txt"), "from w1\n").unwrap();
        run(&wt1, &["commit", "--quiet", "-am", "w1 change"]);
        run(&wt1, &["push", "--quiet", "origin", "w1"]);
        let w1_pushed = before_w1.pushed_all_since(&wt1);
        assert_eq!(w1_pushed.len(), 1);
        assert_eq!(w1_pushed[0].branch, "w1");
        assert!(!w1_pushed[0].trunk);

        // Remove w1's worktree (as Icebow does after merge) before w3/main_dir finishes its turn.
        run(&main_dir, &["worktree", "remove", "--force", wt1.to_str().unwrap()]);
        assert!(
            before_main.pushed_all_since(&main_dir).is_empty(),
            "main checkout must not claim w1's push even after w1 worktree is removed"
        );
        assert!(
            before_w4.pushed_all_since(&wt4).is_empty(),
            "w4 worktree must not claim w1's push even after w1 worktree is removed"
        );

        // 3. A linked worktree pushing `HEAD:main` (with new commits) is still attributed to that worktree,
        //    even though `main` is checked out in main_dir at an older commit.
        let before_w4 = Remotes::of(&wt4);
        let before_main = Remotes::of(&main_dir);
        std::fs::write(wt4.join("notes.txt"), "from w4\n").unwrap();
        run(&wt4, &["commit", "--quiet", "-am", "w4 change"]);
        run(&wt4, &["push", "--quiet", "origin", "HEAD:main"]);
        let w4_pushed = before_w4.pushed_all_since(&wt4);
        assert_eq!(w4_pushed.len(), 1);
        assert_eq!(w4_pushed[0].branch, "main");
        assert!(w4_pushed[0].trunk);
        assert!(
            before_main.pushed_all_since(&main_dir).is_empty(),
            "main checkout at older commit must not claim w4's push to origin/main"
        );

        let _ = std::fs::remove_dir_all(&place);
    }
}
