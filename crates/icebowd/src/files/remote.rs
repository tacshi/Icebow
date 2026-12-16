use std::path::Path;

use super::{branch::trunk, git, word};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Remotes(Vec<(String, String)>);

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
        Remotes(listed.unwrap_or_default().lines().filter_map(pair).collect())
    }

    /// What was pushed since these remotes were seen: a remote branch that a push, not a fetch or a
    /// pull, has moved since `self` was captured, preferring the one matching `HEAD`.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pushed_since(&self, folder: &Path) -> Option<Pushed> {
        self.pushed_all_since(folder).into_iter().next()
    }

    /// All remote branches moved by a push (not a fetch or pull) since `self` was captured.
    /// Pushes matching `HEAD` come first; branches pushed before switching away are still included.
    pub(crate) fn pushed_all_since(&self, folder: &Path) -> Vec<Pushed> {
        let head = word(git(folder).args(["rev-parse", "--verify", "HEAD"])).ok();
        let now = Remotes::of(folder);
        let repo_trunk = trunk(folder);
        let mut at_head = Vec::new();
        let mut other = Vec::new();
        for (name, at) in &now.0 {
            if self.0.contains(&(name.clone(), at.clone())) || !by_push(folder, name) {
                continue;
            }
            let branch = branch_on_remote(name);
            if branch.is_empty() {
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
}
