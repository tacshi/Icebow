//! What a turn changed in a project's files (`docs/projects.md`, "What a turn changed"). The
//! state of a repository's files is kept as a commit under a hidden ref before a turn and after
//! it, and the two are compared: that comparison is the Work's Changes.
//!
//! Git does the work, through its command line. A snapshot is made with an index file of
//! Mayfly's own, so the repository's index, its `HEAD` and its branches are never written. It
//! holds the files as they are: tracked ones with their uncommitted changes, and untracked ones
//! that are not ignored. Every call here waits for git, so it runs off the daemon's own threads.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use anyhow::{Context, Result, bail};

/// The longest diff of one file that is handed on, in bytes. A longer one is cut, and said to be.
const MOST: usize = 400_000;

/// Whether `folder` is the top of a repository, by the look of it: a `.git` folder with a
/// `HEAD` in it, or the `.git` file a second checkout has.
pub(crate) fn is_repository(folder: &Path) -> bool {
    let git = folder.join(".git");
    git.is_file() || git.join("HEAD").is_file()
}

/// One line of a file's diff, and what kind of line it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Line<'a> {
    /// Where in the file the lines after it are (`@@ -1,3 +1,4 @@`).
    Place(&'a str),
    Added(&'a str),
    Removed(&'a str),
    /// A line the same on both sides, there to read the change by.
    Around(&'a str),
    /// Something git says about the lines, not one of them.
    Note(&'a str),
}

/// A unified diff of one file as its lines, without git's heading. `None` for a file that is
/// not text, which has no lines to show.
pub(crate) fn lines(diff: &str) -> Option<Vec<Line<'_>>> {
    let mut lines = Vec::new();
    for line in diff.lines() {
        if line.starts_with("@@") {
            lines.push(Line::Place(line));
        } else if lines.is_empty() {
            // The heading: which file, which blobs. A file that is not text ends here.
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

/// Git, in `folder`, deaf to whatever repository the daemon itself was started in.
fn git(folder: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(folder).args(["-c", "core.quotePath=false", "--literal-pathspecs"]);
    for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY"] {
        git.env_remove(inherited);
    }
    git.env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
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

/// The files of `folder` as a tree, by way of `index`.
fn tree(folder: &Path, index: &Path) -> Result<String> {
    out(git(folder).env("GIT_INDEX_FILE", index).args(["add", "--all", "--", "."]))?;
    word(git(folder).env("GIT_INDEX_FILE", index).arg("write-tree"))
}

/// Keeps the files of the repository at `folder` as they are now, under the ref `name`, and
/// returns the commit. `scratch` is a folder of Mayfly's own for the index it works with.
pub(crate) fn record(scratch: &Path, folder: &Path, name: &str) -> Result<String> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let git_dir = PathBuf::from(word(git(folder).args(["rev-parse", "--absolute-git-dir"]))?);
    std::fs::create_dir_all(scratch).with_context(|| format!("could not make {}", scratch.display()))?;
    let index = scratch.join(format!("index-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    // A copy of the repository's index tells git which files it already knows, so only files
    // changed since are read. Where the copy cannot be used, every file is read instead.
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
    // A commit of nobody's: on no branch, in no log, and not what the person's own name is for.
    let commit = word(
        git(folder)
            .args(["commit-tree", &tree, "-m", name])
            .env("GIT_AUTHOR_NAME", "Mayfly")
            .env("GIT_AUTHOR_EMAIL", "mayfly@localhost")
            .env("GIT_COMMITTER_NAME", "Mayfly")
            .env("GIT_COMMITTER_EMAIL", "mayfly@localhost"),
    )?;
    out(git(folder).args(["update-ref", name, &commit]))?;
    Ok(commit)
}

/// What became of a file between two snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    Added,
    Changed,
    Removed,
}

/// One file that differs between two snapshots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Changed {
    /// Where it is, from the top of the project.
    pub path: String,
    pub how: How,
    /// Lines added and removed. `None` for a file that is not text.
    pub lines: Option<(u32, u32)>,
}

/// The files that differ between the snapshots `before` and `after`, in path order. A file that
/// was moved shows as one removed and one added.
pub(crate) fn changed(folder: &Path, before: &str, after: &str) -> Result<Vec<Changed>> {
    let between = |what: &str| out(git(folder).args(["diff", "--no-renames", what, "-z", before, after]));
    let named = between("--name-status")?;
    let counted = between("--numstat")?;
    // `--numstat -z` gives "added<tab>removed<tab>path" a file, with "-" for both in a file
    // that is not text.
    let lines: Vec<(String, Option<(u32, u32)>)> = counted
        .split(|byte| *byte == 0)
        .filter_map(|file| {
            let file = String::from_utf8_lossy(file);
            let mut parts = file.splitn(3, '\t');
            let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
            Some((path.to_owned(), added.parse().ok().zip(removed.parse().ok())))
        })
        .collect();
    // `--name-status -z` gives a letter, then the path.
    let mut fields = named.split(|byte| *byte == 0).map(String::from_utf8_lossy);
    let mut files = Vec::new();
    while let (Some(letter), Some(path)) = (fields.next(), fields.next()) {
        let how = match letter.as_ref() {
            "A" => How::Added,
            "D" => How::Removed,
            _ => How::Changed,
        };
        let lines = lines.iter().find(|(counted, _)| *counted == path).and_then(|(_, lines)| *lines);
        files.push(Changed { path: path.into_owned(), how, lines });
    }
    Ok(files)
}

/// How one file differs between two snapshots, as a unified diff, and whether it was cut short
/// for being too long.
pub(crate) fn diff(folder: &Path, before: &str, after: &str, path: &str) -> Result<(String, bool)> {
    let shown = out(git(folder).args([
        "diff",
        "--no-renames",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--unified=3",
        before,
        after,
        "--",
        path,
    ]))?;
    let cut = shown.len() > MOST;
    Ok((String::from_utf8_lossy(&shown[..shown.len().min(MOST)]).into_owned(), cut))
}

/// The line of a file, as it is now, where its diff first differs: where a person who opens
/// the file wants to land. `None` for a file that is not text, or does not differ.
pub(crate) fn first_change(diff: &str) -> Option<u32> {
    let lines = lines(diff)?;
    let mut lines = lines.iter();
    let Line::Place(place) = lines.next()? else { return None };
    // "@@ -12,6 +14,7 @@": on the new side the lines start at 14.
    let start: u32 = place.split('+').nth(1)?.split([',', ' ']).next()?.parse().ok()?;
    let same = lines.take_while(|line| matches!(line, Line::Around(_))).count() as u32;
    Some((start + same).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repository with one commit, in a folder of its own.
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
        // Something staged, something changed and not staged, something new, something ignored.
        std::fs::write(repo.join("README.md"), "# tide-tables\n\nFor Whitby.\n").unwrap();
        out(git(&repo).args(["add", "README.md"])).unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide on the 3rd\n").unwrap();
        std::fs::create_dir_all(repo.join("build")).unwrap();
        std::fs::write(repo.join("build/out.bin"), "not kept").unwrap();
        let (head, status) = (said(&repo, &["rev-parse", "HEAD"]), said(&repo, &["status", "--porcelain"]));

        let kept = record(&home.join("tmp"), &repo, "refs/mayfly/turns/w1/1/before").unwrap();
        assert_eq!(said(&repo, &["rev-parse", "refs/mayfly/turns/w1/1/before"]), kept);
        let files = said(&repo, &["ls-tree", "-r", "--name-only", &kept]);
        assert_eq!(files.lines().collect::<Vec<_>>(), [".gitignore", "README.md", "notes.txt", "tides.csv"]);
        assert_eq!(said(&repo, &["show", &format!("{kept}:tides.csv")]).lines().count(), 4);
        // Nothing of the person's moved: not their commit, their branch, or what they staged.
        assert_eq!(said(&repo, &["rev-parse", "HEAD"]), head);
        assert_eq!(said(&repo, &["status", "--porcelain"]), status);
        assert_eq!(said(&repo, &["branch", "--list"]), "* main");
        assert_eq!(said(&repo, &["log", "--oneline"]).lines().count(), 1);
        // The snapshot is on no branch. Only a listing of every ref there is shows it.
        assert_eq!(said(&repo, &["for-each-ref", "--format=%(refname)", "refs/heads", "refs/tags"]), "refs/heads/main");
        assert_eq!(std::fs::read_dir(home.join("tmp")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn two_snapshots_are_compared_file_by_file() {
        let (home, repo) = repository("compared");
        let before = record(&home.join("tmp"), &repo, "refs/mayfly/turns/w1/1/before").unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide\n").unwrap();
        std::fs::write(repo.join("chart.png"), [0_u8, 159, 146, 150, 0, 1]).unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        let after = record(&home.join("tmp"), &repo, "refs/mayfly/turns/w1/1/after").unwrap();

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
        // Nothing changed is nothing to show.
        let same = record(&home.join("tmp"), &repo, "refs/mayfly/turns/w1/2/before").unwrap();
        assert_eq!(changed(&repo, &after, &same).unwrap(), []);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_folder_that_only_looks_like_a_repository_is_not_taken_for_one() {
        let home = std::env::temp_dir().join(format!("mf-files-{}-fake", std::process::id()));
        std::fs::create_dir_all(home.join("repo/.git")).unwrap();
        assert!(!is_repository(&home.join("repo")));
        // With a HEAD it looks like one, and git says it is not.
        std::fs::write(home.join("repo/.git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(is_repository(&home.join("repo")));
        assert!(record(&home.join("tmp"), &home.join("repo"), "refs/mayfly/turns/w1/1/before").is_err());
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
        // A person opening the file lands on the first line that changed, not the first shown.
        assert_eq!(first_change(diff), Some(2));
        assert_eq!(first_change("--- a/x\n+++ b/x\n@@ -0,0 +1,2 @@\n+one\n+two\n"), Some(1));
        assert_eq!(first_change(picture), None);
        assert_eq!(first_change(""), None);
    }
}
