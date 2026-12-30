//! A worktree made as a session had it on the computer it came from.

use std::path::Path;

use anyhow::{Context, Result, bail};

use super::{Worktree, validate_branch};
use crate::files::{
    branch::{succeeds, trunk, worktree_of},
    carry::Carried,
    files_of, git, git_output, keep_after, on_branch, out, word,
};

/// How many names a branch of the session's own is looked for under before giving up.
const NAMES_TRIED: usize = 20;

impl Worktree {
    /// Makes this worktree as `carried` has it, its commits being in the repository already: on the
    /// branch it was on, or on one named after `session` where that one is the trunk, is checked out
    /// elsewhere or holds other work.
    ///
    /// One that still stands from before the session left is brought up to date. Should it have
    /// changed since, as `left` tells, what it held is kept first, at the ref this gives back.
    pub(crate) fn make_carried(
        &mut self,
        scratch: &Path,
        session: &str,
        carried: &Carried,
        left: Option<&Carried>,
    ) -> Result<Option<String>> {
        let stands = self.stands()?;
        self.settle_on_a_branch(session, &carried.head, left)?;
        let _ = out(git(&self.origin).args(["worktree", "prune"]));
        let at = self.at.to_string_lossy().into_owned();
        let mut aside = None;
        if stands {
            aside = self.set_aside(scratch, session, left)?;
            out(git(&self.at).args(["reset", "--quiet", "--hard"]))?;
            out(git(&self.at).args(["clean", "--quiet", "--force", "-d"]))?;
            let checkout = ["checkout", "--quiet", "--force", "--no-track", "-B", &self.branch, &carried.head];
            out(git(&self.at).args(checkout)).context("could not bring its folder up to date")?;
        } else {
            let parent = self.at.parent().context("a worktree has a folder to be made in")?;
            std::fs::create_dir_all(parent).with_context(|| format!("could not make {}", parent.display()))?;
            out(git(&self.origin)
                .args(["worktree", "add", "--quiet", "--no-track", "-B", &self.branch, &at])
                .arg(&carried.head))
            .with_context(|| format!("could not make a worktree of {}", self.origin.display()))?;
        }
        let committed = word(git(&self.at).args(["rev-parse", "HEAD^{tree}"]))?;
        if committed != carried.files {
            let source = format!("--source={}", carried.files);
            out(git(&self.at).args(["restore", "--quiet", "--worktree", &source, "--", "."]))
                .context("could not bring the changes that are not committed")?;
        }
        self.follow(carried);
        if !stands {
            self.initialize()?;
        }
        Ok(aside)
    }

    /// Brings `path`, a file git leaves out, from the folder `from` into this worktree, in place of what
    /// is there.
    pub(crate) fn bring(&self, from: &Path, path: &str) -> Result<()> {
        let within = |path: &Path| path.components().all(|part| matches!(part, std::path::Component::Normal(_)));
        let path = Path::new(path);
        if path.as_os_str().is_empty() || !within(path) || path.starts_with(".git") {
            bail!("{} is not a file of the project", path.display());
        }
        let at = self.at.join(path);
        if let Some(folder) = at.parent() {
            std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
            if !folder.canonicalize()?.starts_with(self.at.canonicalize()?) {
                bail!("{} leads out of the project", path.display());
            }
        }
        if std::fs::symlink_metadata(&at).is_ok_and(|about| !about.is_file()) {
            bail!("{} is not a file here", path.display());
        }
        std::fs::copy(from.join(path), &at).with_context(|| format!("could not bring {}", path.display()))?;
        Ok(())
    }

    /// Takes the branch the session was on, moved to `head`, or else one of the session's own.
    fn settle_on_a_branch(&mut self, session: &str, head: &str, left: Option<&Carried>) -> Result<()> {
        let own = (1..NAMES_TRIED).map(|n| if n == 1 { session.to_owned() } else { format!("{session}-{n}") });
        let asked = (!self.branch.is_empty()).then(|| (self.branch.clone(), self.made));
        let names = asked.into_iter().chain(own.map(|name| (name, true)));
        for (name, made) in names {
            if validate_branch(&name).is_ok() && self.can_take(&name, head, left) {
                (self.branch, self.made) = (name, made);
                return Ok(());
            }
        }
        bail!("could not find a branch for it in {}", self.origin.display())
    }

    /// Whether this worktree can go on at `head` on the branch `name` without losing work on it: it has
    /// none that is not in `head`, or is where the session `left` it, which then rewrote its commits.
    fn can_take(&self, name: &str, head: &str, left: Option<&Carried>) -> bool {
        if trunk(&self.origin).as_deref() == Some(name) {
            return false;
        }
        let kept = format!("refs/heads/{name}");
        let Some(at) = git_output(&self.origin, &["rev-parse", "--verify", "--quiet", &kept]) else { return true };
        let elsewhere = worktree_of(&self.origin, &kept).is_some_and(|at| {
            let same =
                |a: &Path, b: &Path| a.canonicalize().ok().zip(b.canonicalize().ok()).is_some_and(|(a, b)| a == b);
            !same(&at, &self.at)
        });
        let as_left = left.is_some_and(|left| left.head == at.trim());
        !elsewhere && (as_left || succeeds(git(&self.origin).args(["merge-base", "--is-ancestor", &kept, head])))
    }

    /// Keeps what this worktree holds now, commits and all, unless it is as the session left it.
    fn set_aside(&self, scratch: &Path, session: &str, left: Option<&Carried>) -> Result<Option<String>> {
        let files = files_of(scratch, &self.at)?;
        let head = word(git(&self.at).args(["rev-parse", "HEAD"]))?;
        if left.is_some_and(|left| left.files == files && left.head == head) {
            return Ok(None);
        }
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_millis());
        let name = format!("refs/icebow/turns/{session}/aside/{at}");
        keep_after(&self.at, &files, &name, Some(&head))?;
        Ok(Some(name))
    }

    /// Has the branch follow the one it was pushed to, as it did where it came from, so what is not
    /// pushed yet is told as before.
    fn follow(&self, carried: &Carried) {
        let Some(pushed) = carried.pushed.as_ref().filter(|_| carried.branch.as_ref() == Some(&self.branch)) else {
            return;
        };
        if on_branch(&self.at).as_ref() != Some(&self.branch)
            || git_output(&self.origin, &["remote", "get-url", "origin"]).is_none()
        {
            return;
        }
        let remembered = format!("refs/remotes/origin/{}", self.branch);
        if !succeeds(git(&self.origin).args(["rev-parse", "--verify", "--quiet", &remembered])) {
            let _ = out(git(&self.origin).args(["update-ref", &remembered, pushed]));
        }
        let _ = out(git(&self.origin).args(["config", &format!("branch.{}.remote", self.branch), "origin"]));
        let merges = format!("refs/heads/{}", self.branch);
        let _ = out(git(&self.origin).args(["config", &format!("branch.{}.merge", self.branch), &merges]));
    }

    /// Removes this worktree when all it holds is as the session left it, even what is on no remote:
    /// the session took that along. The branch Icebow made goes too.
    pub(crate) fn remove_left(&self, scratch: &Path, session: &str, left: &Carried) -> Result<bool> {
        if !self.stands()? {
            return Ok(true);
        }
        if self.set_aside(scratch, session, Some(left))?.is_some() {
            return Ok(false);
        }
        self.discard(Some(&left.head));
        Ok(!self.at.is_dir())
    }

    /// Removes this worktree with all it holds, and the branch Icebow made for it while that is still
    /// at `head`.
    pub(crate) fn discard(&self, head: Option<&str>) {
        let at = self.at.to_string_lossy();
        let _ = out(git(&self.origin).args(["worktree", "remove", "--force", "--", &at]));
        if self.at.is_dir() {
            let _ = std::fs::remove_dir_all(&self.at);
        }
        self.folder_gone();
        if self.made_branch().is_some_and(|made| Some(made.head.as_str()) == head) {
            let _ = out(git(&self.origin).args(["branch", "--delete", "--force", "--", &self.branch]));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeSet,
        path::{Path, PathBuf},
    };

    use super::*;
    use crate::files::{
        carry,
        tests::{repository, run},
    };

    /// A repository, and the copy of it another computer has.
    fn two(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let (home, here) = repository(&format!("carried-{name}"));
        let there = home.join("there/tides");
        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        run(&home, &["clone", "--quiet", "--no-local", here.to_str().unwrap(), there.to_str().unwrap()]);
        (home, here, there)
    }

    fn carried(home: &Path, from: &Path, to: &Path, snapshots: &[&str]) -> (Carried, Vec<Option<String>>) {
        let have = carry::known_commits(to, "w1", None);
        let snapshots: BTreeSet<String> = snapshots.iter().map(|commit| (*commit).to_owned()).collect();
        let bundle = home.join("sent.bundle");
        let carry::Packed { carried, trees, .. } =
            carry::pack(&home.join("tmp"), from, "w1", &snapshots, &have, &bundle).unwrap();
        carry::take_in(to, "w1", &bundle).unwrap();
        (carried, snapshots.iter().map(|commit| trees.get(commit).cloned()).collect())
    }

    fn arrives(home: &Path, origin: &Path, carried: &Carried, left: Option<&Carried>) -> (Worktree, Option<String>) {
        let branch = carried.branch.clone().unwrap_or_default();
        let mut worktree =
            Worktree { branch, ..Worktree::of(&home.join("there"), "w1", "tides", origin.to_path_buf()) };
        let aside = worktree.make_carried(&home.join("tmp"), "w1", carried, left).unwrap();
        (worktree, aside)
    }

    #[test]
    fn what_git_leaves_out_is_brought_within_the_project_alone() {
        let (home, repo) = repository("carried-brought");
        std::fs::create_dir_all(repo.join("keys")).unwrap();
        std::fs::write(repo.join("keys/local.pem"), "key").unwrap();
        let there = Worktree::of(&home.join("there"), "w1", "tides", repo.clone());
        std::fs::create_dir_all(&there.at).unwrap();
        there.bring(&repo, "keys/local.pem").unwrap();
        assert_eq!(std::fs::read_to_string(there.at.join("keys/local.pem")).unwrap(), "key");
        for path in ["../out.txt", "/etc/hosts", ".git/config", ""] {
            assert!(there.bring(&repo, path).is_err(), "{path}");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_arrives_with_its_commits_its_changes_and_what_its_turns_began_with() {
        let (home, here, there) = two("arrives");
        run(&here, &["switch", "--quiet", "-c", "ebb"]);
        let before = crate::files::record(&home.join("tmp"), &here, "refs/icebow/turns/w1/1/before").unwrap();
        std::fs::write(here.join("ebb.csv"), "mon,10:20\n").unwrap();
        run(&here, &["add", "--all"]);
        run(&here, &["commit", "--quiet", "-m", "the ebb"]);
        std::fs::write(here.join("README.md"), "# tide-tables\n\nNot committed.\n").unwrap();
        std::fs::write(here.join("new.txt"), "not tracked\n").unwrap();
        std::fs::remove_file(here.join("tides.csv")).unwrap();
        let status = run(&here, &["status", "--porcelain"]);

        let (sent, trees) = carried(&home, &here, &there, &[&before, "0123456789012345678901234567890123456789"]);
        let (worktree, aside) = arrives(&home, &there, &sent, None);
        assert_eq!((worktree.branch.as_str(), aside), ("ebb", None));
        assert_eq!(run(&worktree.at, &["branch", "--show-current"]), "ebb");
        assert_eq!(run(&worktree.at, &["log", "-1", "--format=%s"]), "the ebb");
        assert_eq!(run(&worktree.at, &["status", "--porcelain"]), status, "what was not committed still is not");
        assert_eq!(run(&here, &["status", "--porcelain"]), status, "the one it left is as it was");
        let first = trees[1].as_ref().or(trees[0].as_ref()).unwrap();
        assert_eq!(trees.iter().flatten().count(), 1, "a snapshot that is gone does not come");
        let since = run(&worktree.at, &["diff", "--name-only", first, &sent.files]);
        assert_eq!(since.lines().collect::<Vec<_>>(), ["README.md", "ebb.csv", "new.txt", "tides.csv"]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn work_on_the_trunk_or_on_a_branch_used_elsewhere_goes_on_on_a_branch_of_its_own() {
        let (home, here, there) = two("branches");
        let (sent, _) = carried(&home, &here, &there, &[]);
        assert_eq!(sent.branch.as_deref(), Some("main"));
        let (worktree, _) = arrives(&home, &there, &sent, None);
        assert_eq!((worktree.branch.as_str(), worktree.made), ("w1", true));
        worktree.discard(Some(&sent.head));
        assert_eq!(run(&there, &["branch", "--list", "w1"]), "", "one that does not stay leaves no branch");

        run(&here, &["switch", "--quiet", "-c", "ebb"]);
        run(&there, &["switch", "--quiet", "-c", "ebb"]);
        run(&there, &["commit", "--quiet", "--allow-empty", "-m", "work of its own"]);
        run(&there, &["switch", "--quiet", "main"]);
        let own = run(&there, &["rev-parse", "ebb"]);
        let (sent, _) = carried(&home, &here, &there, &[]);
        let (worktree, _) = arrives(&home, &there, &sent, None);
        assert_eq!(worktree.branch, "w1", "the branch there has commits this one has not");
        assert_eq!(run(&there, &["rev-parse", "ebb"]), own);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_worktree_that_comes_back_takes_up_what_was_done_and_keeps_what_changed_meanwhile() {
        let (home, here, there) = two("back");
        run(&here, &["switch", "--quiet", "-c", "ebb"]);
        let (left, _) = carried(&home, &here, &there, &[]);
        let (away, _) = arrives(&home, &there, &left, None);
        std::fs::write(away.at.join("done.txt"), "done there\n").unwrap();
        run(&away.at, &["add", "--all"]);
        run(&away.at, &["commit", "--quiet", "-m", "done there"]);

        // Back into the worktree it left, unchanged since: it only moves on.
        run(&here, &["switch", "--quiet", "main"]);
        let at_home = Worktree::on(&home.join("there"), "w2", "tides", here.clone(), "ebb".into());
        at_home.make().unwrap();
        let back = |left: Option<&Carried>| {
            let (sent, _) = carried(&home, &away.at, &here, &[]);
            let mut worktree = at_home.clone();
            let aside = worktree.make_carried(&home.join("tmp"), "w1", &sent, left).unwrap();
            (worktree, aside)
        };
        let (worktree, aside) = back(Some(&left));
        assert_eq!((worktree.branch.as_str(), aside), ("ebb", None));
        // Git writes line endings as it is set to on the computer, as `\r\n` on many with Windows.
        let came_back = std::fs::read_to_string(worktree.at.join("done.txt")).unwrap();
        assert_eq!(came_back.replace("\r\n", "\n"), "done there\n");

        // Changed since: what it held is kept first.
        std::fs::write(worktree.at.join("mine.txt"), "changed here meanwhile\n").unwrap();
        let (worktree, aside) = back(Some(&left));
        assert!(!worktree.at.join("mine.txt").exists());
        let kept = run(&here, &["show", &format!("{}:mine.txt", aside.unwrap())]);
        assert_eq!(kept, "changed here meanwhile");

        // Its commits rewritten there: it stays on its branch here, which holds nothing else.
        let (left, _) = carried(&home, &worktree.at, &there, &[]);
        run(&away.at, &["commit", "--quiet", "--amend", "-m", "done there, and said better"]);
        let (worktree, _) = back(Some(&left));
        assert_eq!(worktree.branch, "ebb");
        assert_eq!(run(&worktree.at, &["log", "-1", "--format=%s"]), "done there, and said better");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_copy_goes_only_while_it_is_as_the_session_left_it() {
        let (home, here, there) = two("copy");
        let worktree = Worktree::of(&home.join("here"), "w1", "tides", here.clone());
        worktree.make().unwrap();
        std::fs::write(worktree.at.join("draft.txt"), "not committed\n").unwrap();
        let (left, _) = carried(&home, &worktree.at, &there, &[]);
        std::fs::write(worktree.at.join("later.txt"), "after it left\n").unwrap();
        assert!(!worktree.remove_left(&home.join("tmp"), "w1", &left).unwrap());
        assert!(worktree.at.join("later.txt").exists(), "work of someone's stays");
        std::fs::remove_file(worktree.at.join("later.txt")).unwrap();
        assert!(worktree.remove_left(&home.join("tmp"), "w1", &left).unwrap());
        assert!(!worktree.at.exists());
        assert_eq!(run(&here, &["branch", "--list", "w1"]), "");
        let _ = std::fs::remove_dir_all(home);
    }
}
