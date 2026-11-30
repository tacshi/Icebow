use std::path::Path;

use super::{git, word};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Remotes(Vec<(String, String)>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pushed {
    pub branch: String,
    pub commit: String,
}

impl Remotes {
    pub(crate) fn of(folder: &Path) -> Remotes {
        let listed = word(git(folder).args(["for-each-ref", "--format=%(refname) %(objectname)", "refs/remotes"]));
        let pair = |line: &str| line.split_once(' ').map(|(name, commit)| (name.to_owned(), commit.to_owned()));
        Remotes(listed.unwrap_or_default().lines().filter_map(pair).collect())
    }

    pub(crate) fn pushed_since(&self, folder: &Path) -> Option<Pushed> {
        let commit = word(git(folder).args(["rev-parse", "--verify", "HEAD"])).ok()?;
        let now = Remotes::of(folder);
        let moved = now.0.iter().any(|(name, at)| *at == commit && !self.0.contains(&(name.clone(), at.clone())));
        if !moved {
            return None;
        }
        let branch = word(git(folder).args(["symbolic-ref", "--quiet", "--short", "HEAD"])).unwrap_or_default();
        Some(Pushed { branch, commit })
    }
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
        let place = std::env::temp_dir().join(format!("ternd-remotes-{}", std::process::id()));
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
        let before = Remotes::of(&folder);
        assert_eq!(before.pushed_since(&folder), None, "what was pushed before the turn is not this turn's");
        std::fs::write(folder.join("tides.csv"), "mon,04:12\ntue,05:03\n").unwrap();
        run(&folder, &["commit", "--quiet", "-am", "tuesday"]);
        assert_eq!(before.pushed_since(&folder), None, "a commit kept here is not pushed");
        run(&folder, &["push", "--quiet"]);
        let again = before.pushed_since(&folder).expect("the second push is a push");
        assert_ne!(again.commit, pushed.commit);
        let _ = std::fs::remove_dir_all(&place);
    }
}
