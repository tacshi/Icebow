use std::{
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use super::{git, out, word};

const GITHUB_WAIT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Branch {
    pub name: String,
    pub head: String,
}

impl Branch {
    pub(crate) fn of_its_own(folder: &Path) -> Option<Branch> {
        let name = word(git(folder).args(["symbolic-ref", "--quiet", "--short", "HEAD"])).ok()?;
        let trunk = trunk(folder)?;
        if name == trunk {
            return None;
        }
        let head = word(git(folder).args(["rev-parse", "--verify", "HEAD"])).ok()?;
        (!in_trunk(folder, &head, &trunk)).then_some(Branch { name, head })
    }

    pub(crate) async fn landed(&self, folder: &Path, ask_github: bool) -> bool {
        let (path, head) = (folder.to_path_buf(), self.head.clone());
        let here = tokio::task::spawn_blocking(move || in_its_trunk(&path, &head)).await.unwrap_or(false);
        here || (ask_github && self.merged_on_github(folder).await)
    }

    async fn merged_on_github(&self, folder: &Path) -> bool {
        let asked = tokio::process::Command::new("gh")
            .args(["pr", "view", &self.name, "--json", "state,headRefOid", "--jq", ".state + \" \" + .headRefOid"])
            .current_dir(folder)
            .env("GH_PROMPT_DISABLED", "1")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output();
        let told = match tokio::time::timeout(GITHUB_WAIT, asked).await {
            Ok(Ok(told)) if told.status.success() => String::from_utf8_lossy(&told.stdout).trim().to_owned(),
            _ => return false,
        };
        let Some(merged) = told.strip_prefix("MERGED ") else { return false };
        let (path, head, merged) = (folder.to_path_buf(), self.head.clone(), merged.to_owned());
        tokio::task::spawn_blocking(move || {
            head == merged || succeeds(git(&path).args(["merge-base", "--is-ancestor", &head, &merged]))
        })
        .await
        .unwrap_or(false)
    }
}

fn in_its_trunk(folder: &Path, head: &str) -> bool {
    trunk(folder).is_some_and(|trunk| in_trunk(folder, head, &trunk))
}

fn succeeds(git: &mut Command) -> bool {
    git.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|done| done.success())
}

fn trunk(folder: &Path) -> Option<String> {
    let origin = word(git(folder).args(["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]));
    if let Some((_, name)) = origin.ok().as_deref().and_then(|origin| origin.split_once('/')) {
        return Some(name.to_owned());
    }
    let named =
        |name: &&str| succeeds(git(folder).args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{name}")]));
    ["main", "master", "trunk"].into_iter().find(named).map(str::to_owned)
}

fn in_trunk(folder: &Path, head: &str, trunk: &str) -> bool {
    let targets = [format!("refs/heads/{trunk}"), format!("refs/remotes/origin/{trunk}")];
    targets.iter().filter(|target| succeeds(git(folder).args(["rev-parse", "--verify", "--quiet", target]))).any(
        |target| {
            if succeeds(git(folder).args(["merge-base", "--is-ancestor", head, target])) {
                return true;
            }
            let picked = out(git(folder).args(["cherry", target, head])).unwrap_or_default();
            let picked = String::from_utf8_lossy(&picked);
            let mut commits = picked.lines().filter(|line| !line.trim().is_empty()).peekable();
            commits.peek().is_some() && commits.all(|line| line.starts_with('-'))
        },
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn repository() -> (PathBuf, PathBuf) {
        let home = std::env::temp_dir().join(format!("mf-branch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let done = git(&repo)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        run(&["init", "--quiet"]);
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
        std::fs::write(repo.join("README.md"), "# tide-tables\n").unwrap();
        run(&["add", "--all"]);
        run(&["commit", "--quiet", "-m", "first"]);
        (home, repo)
    }

    #[test]
    fn work_on_a_branch_of_its_own_has_landed_once_the_trunk_holds_it_merged_or_rebased() {
        let (home, repo) = repository();
        let run = |args: &[&str]| {
            let done = git(&repo).args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com"]).args(args).output();
            assert!(done.unwrap().status.success(), "git {args:?}");
        };
        assert_eq!(Branch::of_its_own(&repo), None);
        run(&["switch", "--quiet", "-c", "tide-fix"]);
        assert_eq!(Branch::of_its_own(&repo), None);
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\n").unwrap();
        run(&["commit", "--quiet", "-am", "fix tuesday"]);
        let own = Branch::of_its_own(&repo).unwrap();
        assert_eq!(own.name, "tide-fix");
        assert!(!in_its_trunk(&repo, &own.head));
        run(&["switch", "--quiet", "main"]);
        std::fs::write(repo.join("README.md"), "# tide-tables\n\nFor Whitby.\n").unwrap();
        run(&["commit", "--quiet", "-am", "readme"]);
        run(&["cherry-pick", "--quiet", "tide-fix"]);
        assert!(in_its_trunk(&repo, &own.head), "a rebased copy of the work is the work");
        run(&["reset", "--quiet", "--hard", "HEAD~1"]);
        assert!(!in_its_trunk(&repo, &own.head));
        run(&["merge", "--quiet", "--no-edit", "tide-fix"]);
        assert!(in_its_trunk(&repo, &own.head));
        let _ = std::fs::remove_dir_all(home);
    }
}
