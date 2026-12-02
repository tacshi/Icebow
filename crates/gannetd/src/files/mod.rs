use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail};

mod branch;
pub(crate) mod ci;
mod find;
pub(crate) mod github;
mod remote;
mod worktree;

pub(crate) use branch::{
    Branch, RepoRefs, branches, checked_out, delete_left, fast_forward_trunk, left_of, on_branch, on_trunk, sync_trunk,
    tidy_landed_branch,
};
pub(crate) use find::find;
pub(crate) use github::{BranchPr, is_github_repo, repo_slug};
pub(crate) use remote::{Pushed, Remotes};
pub(crate) use worktree::Worktree;

const MOST: usize = 400_000;

pub(crate) fn is_repository(folder: &Path) -> bool {
    let git = folder.join(".git");
    git.is_file() || git.join("HEAD").is_file()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line<'a> {
    Place(&'a str),
    Added(&'a str),
    Removed(&'a str),
    Around(&'a str),
    Note(&'a str),
}

pub(crate) fn lines(diff: &str) -> Option<Vec<Line<'_>>> {
    let mut lines = Vec::new();
    for line in diff.lines() {
        if line.starts_with("@@") {
            lines.push(Line::Place(line));
        } else if lines.is_empty() {
            if line.starts_with("Binary files ") {
                return None;
            }
        } else {
            lines.push(match line.split_at_checked(1) {
                Some(("+", added)) => Line::Added(added),
                Some(("-", removed)) => Line::Removed(removed),
                Some(("\\", note)) => Line::Note(note.trim()),
                Some((_, around)) => Line::Around(around),
                None => Line::Around(""),
            });
        }
    }
    Some(lines)
}

fn git(folder: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder).args(["-c", "core.quotePath=false", "--literal-pathspecs"]);
    for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY"] {
        git.env_remove(inherited);
    }
    git.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null());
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

fn tree(folder: &Path, index: &Path) -> Result<String> {
    out(git(folder).env("GIT_INDEX_FILE", index).args(["add", "--all", "--", "."]))?;
    word(git(folder).env("GIT_INDEX_FILE", index).arg("write-tree"))
}

pub(crate) fn record(scratch: &Path, folder: &Path, name: &str) -> Result<String> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let git_dir = PathBuf::from(word(git(folder).args(["rev-parse", "--absolute-git-dir"]))?);
    std::fs::create_dir_all(scratch).with_context(|| format!("could not make {}", scratch.display()))?;
    let index = scratch.join(format!("index-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    let seeded = std::fs::copy(git_dir.join("index"), &index).is_ok();
    let made = tree(folder, &index).or_else(|why| {
        if !seeded {
            return Err(why);
        }
        let _ = std::fs::remove_file(&index);
        tree(folder, &index)
    });
    let _ = std::fs::remove_file(&index);
    let tree = made?;
    let commit = word(
        git(folder)
            .args(["commit-tree", &tree, "-m", name])
            .env("GIT_AUTHOR_NAME", "Gannet")
            .env("GIT_AUTHOR_EMAIL", "gannet@localhost")
            .env("GIT_COMMITTER_NAME", "Gannet")
            .env("GIT_COMMITTER_EMAIL", "gannet@localhost"),
    )?;
    out(git(folder).args(["update-ref", name, &commit]))?;
    Ok(commit)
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

pub(crate) fn diff(folder: &Path, before: &str, after: &str, path: &str) -> Result<(String, bool)> {
    shown(folder, before, after, Some(path))
}

pub(crate) fn patch(folder: &Path, before: &str, after: &str) -> Result<(String, bool)> {
    shown(folder, before, after, None)
}

fn shown(folder: &Path, before: &str, after: &str, only: Option<&str>) -> Result<(String, bool)> {
    let mut asked = git(folder);
    asked.args(["diff", "--no-renames", "--no-color", "--no-ext-diff", "--no-textconv", "--unified=3", before, after]);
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
    let lines = lines(diff)?;
    let mut lines = lines.iter();
    let Line::Place(place) = lines.next()? else { return None };
    let start: u32 = place.split('+').nth(1)?.split([',', ' ']).next()?.parse().ok()?;
    let same = lines.take_while(|line| matches!(line, Line::Around(_))).count() as u32;
    Some((start + same).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(name: &str) -> (PathBuf, PathBuf) {
        let home = std::env::temp_dir().join(format!("mf-files-{}-{name}", std::process::id()));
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

        let kept = record(&home.join("tmp"), &repo, "refs/gannet/turns/w1/1/before").unwrap();
        assert_eq!(said(&repo, &["rev-parse", "refs/gannet/turns/w1/1/before"]), kept);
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
    fn two_snapshots_are_compared_file_by_file() {
        let (home, repo) = repository("compared");
        let before = record(&home.join("tmp"), &repo, "refs/gannet/turns/w1/1/before").unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide\n").unwrap();
        std::fs::write(repo.join("chart.png"), [0_u8, 159, 146, 150, 0, 1]).unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        let after = record(&home.join("tmp"), &repo, "refs/gannet/turns/w1/1/after").unwrap();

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
        let same = record(&home.join("tmp"), &repo, "refs/gannet/turns/w1/2/before").unwrap();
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
        assert!(record(&home.join("tmp"), &home.join("repo"), "refs/gannet/turns/w1/1/before").is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_diff_is_read_as_its_lines() {
        let diff = "diff --git a/tides.csv b/tides.csv\nindex 1a2b..3c4d 100644\n--- a/tides.csv\n+++ b/tides.csv\n\
                    @@ -1,3 +1,3 @@\n day,high\n-tue,05:03\n+tue,05:10\n\n\\ No newline at end of file\n";
        assert_eq!(
            lines(diff).unwrap(),
            [
                Line::Place("@@ -1,3 +1,3 @@"),
                Line::Around("day,high"),
                Line::Removed("tue,05:03"),
                Line::Added("tue,05:10"),
                Line::Around(""),
                Line::Note("No newline at end of file"),
            ]
        );
        let picture =
            "diff --git a/chart.png b/chart.png\nnew file mode 100644\nBinary files /dev/null and b/chart.png differ\n";
        assert_eq!(lines(picture), None);
        assert_eq!(lines("").unwrap(), []);
        assert_eq!(first_change(diff), Some(2));
        assert_eq!(first_change("--- a/x\n+++ b/x\n@@ -0,0 +1,2 @@\n+one\n+two\n"), Some(1));
        assert_eq!(first_change(picture), None);
        assert_eq!(first_change(""), None);
    }
}
