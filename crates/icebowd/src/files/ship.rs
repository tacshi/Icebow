//! What a person does to a repository's work themselves: committing it, pushing it, taking files
//! back to the last commit, and putting changes aside for a while.

use std::{
    collections::HashSet,
    io::Write as _,
    path::Path,
    process::Stdio,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{FileChangeKind, LooseFile};

use super::{
    branch::{is_managed_origin, on_branch},
    git, git_bare, out,
    put_back::take_to,
    record, word,
};

/// Long enough for a repository's own checks before a commit or a push.
const TAKES_AT_MOST: Duration = Duration::from_secs(600);

/// The place a repository is pushed to unless it says otherwise, and whose pull requests Icebow shows.
pub(crate) const ORIGIN: &str = "origin";

/// Held while a stash is added, found or dropped. All worktrees of a repository share one list, whose
/// entries go by their place in it.
static STASHING: Mutex<()> = Mutex::new(());

/// Looks at or changes `folder` without holding up all else that goes on.
pub(crate) async fn aside<T: Send + 'static>(
    folder: &Path,
    act: impl FnOnce(&Path) -> Result<T> + Send + 'static,
) -> Result<T> {
    let folder = folder.to_path_buf();
    tokio::task::spawn_blocking(move || act(&folder)).await?
}

/// What is not committed in `folder`.
pub(crate) fn loose(folder: &Path) -> Result<Vec<LooseFile>> {
    let told = out(git(folder).args(["status", "--porcelain", "-z", "--no-renames", "--untracked-files=all"]))?;
    let file = |line: &[u8]| {
        let line = String::from_utf8_lossy(line);
        let (marks, path) = (line.get(..2)?, line.get(3..)?);
        let kind = match marks {
            "??" => FileChangeKind::Added,
            marks if marks.contains('D') => FileChangeKind::Removed,
            marks if marks.contains('A') => FileChangeKind::Added,
            _ => FileChangeKind::Changed,
        };
        Some(LooseFile { path: path.to_owned(), kind })
    };
    Ok(told.split(|byte| *byte == 0).filter_map(file).collect())
}

/// Commits everything not committed in `folder`, saying `message`.
pub(crate) async fn commit(folder: &Path, message: &str) -> Result<()> {
    let message = message.trim();
    if message.is_empty() {
        bail!("Say what the commit is about first.")
    }
    let staged = aside(folder, |folder| {
        if is_managed_origin(folder) {
            bail!("There is nothing to commit in this folder.")
        }
        if !word(git(folder).args(["ls-files", "--unmerged"]))?.is_empty() {
            bail!("Some files here still hold both sides of a conflict. Settle those first, or ask the agent to.")
        }
        word(git(folder).arg("write-tree"))
    })
    .await?;
    let committed = async {
        patiently(folder, &["add", "--all", "--", "."], None).await?;
        let nothing = |folder: &Path| Ok(word(git(folder).args(["diff", "--cached", "--name-only"]))?.is_empty());
        if aside(folder, nothing).await? {
            bail!("There is nothing to commit.")
        }
        patiently(folder, &["commit", "--quiet", "--file=-"], Some(message)).await
    };
    let Err(why) = committed.await else { return Ok(()) };
    // What was staged by hand is staged still, and nothing else.
    let _ = aside(folder, move |folder| out(git(folder).args(["read-tree", &staged]))).await;
    Err(why)
}

/// Where the branch checked out in `folder` is pushed: none when no branch is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    pub branch: String,
    pub remote: String,
}

/// Where `git push` would take the branch checked out in `folder`: one of a pull request from
/// someone's copy of the repository goes there, and not to `origin`.
pub(crate) fn destination(folder: &Path) -> Option<Destination> {
    let branch = on_branch(folder)?;
    let set = |key: &str| word(git(folder).args(["config", "--get", key])).ok().filter(|set| !set.is_empty());
    let remote = set(&format!("branch.{branch}.pushRemote"))
        .or_else(|| set("remote.pushDefault"))
        .or_else(|| set(&format!("branch.{branch}.remote")))
        .filter(|remote| remote != ".");
    Some(Destination { branch, remote: remote.unwrap_or_else(|| ORIGIN.to_owned()) })
}

/// Pushes the branch checked out in `folder`, never over work that is only there.
pub(crate) async fn push(folder: &Path) -> Result<()> {
    let to = aside(folder, |folder| Ok(destination(folder))).await?;
    let to = to.context("No branch is checked out here, so there is nothing to push it as.")?;
    let head = format!("HEAD:refs/heads/{}", to.branch);
    patiently(folder, &["push", "--quiet", "--set-upstream", &to.remote, &head], None).await
}

/// Takes `paths` back to the last commit, and removes those it does not have. How they were is kept
/// at `name` first.
pub(crate) fn discard(scratch: &Path, folder: &Path, paths: &[String], name: &str) -> Result<()> {
    let head = word(git(folder).args(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]))
        .context("Nothing is committed here yet, so there is nothing to go back to.")?;
    let only: HashSet<String> = loose(folder)?.into_iter().map(|file| file.path).collect();
    let only: HashSet<String> = paths.iter().filter(|path| only.contains(*path)).cloned().collect();
    if only.is_empty() {
        bail!("There is nothing left to discard there.")
    }
    let now = record(scratch, folder, name)?;
    take_to(scratch, folder, &now, &head, &only)?;
    for some in only.into_iter().collect::<Vec<_>>().chunks(200) {
        out(git(folder).args(["reset", "--quiet", "HEAD", "--"]).args(some))?;
    }
    Ok(())
}

/// The words a stash of the session `mark` goes by: all worktrees of a repository share one list.
fn stash_name(mark: &str) -> String {
    format!("Icebow {mark}")
}

/// The changes put aside for `mark` in `folder`, the latest first: where each is in the list, and
/// its commit.
fn stashes(folder: &Path, mark: &str) -> Vec<(String, String)> {
    let said = format!(": {}", stash_name(mark));
    let told = out(git(folder).args(["stash", "list", "--format=%gd%x00%H%x00%gs"])).unwrap_or_default();
    let told = String::from_utf8_lossy(&told);
    let entry = |line: &str| {
        let mut parts = line.splitn(3, '\0');
        let (at, commit, words) = (parts.next()?, parts.next()?, parts.next()?);
        words.ends_with(&said).then(|| (at.to_owned(), commit.to_owned()))
    };
    told.lines().filter_map(entry).collect()
}

pub(crate) fn stashed(folder: &Path, mark: &str) -> u32 {
    stashes(folder, mark).len() as u32
}

/// Puts all that is not committed in `folder` aside, for `mark`.
pub(crate) fn stash(folder: &Path, mark: &str) -> Result<()> {
    if loose(folder)?.is_empty() {
        bail!("There is nothing to put aside.")
    }
    let _one_at_a_time = STASHING.lock().unwrap_or_else(PoisonError::into_inner);
    // Told to take paths literally, as all else here is, git stashes new files but leaves them there.
    let mut asked = git_bare();
    asked.arg("-C").arg(folder).args(["stash", "push", "--quiet", "--include-untracked", "-m", &stash_name(mark)]);
    out(&mut asked).map(drop)
}

/// Brings back what was put aside for `mark` last. It stays put aside when it does not fit.
pub(crate) fn unstash(folder: &Path, mark: &str) -> Result<()> {
    if !loose(folder)?.is_empty() {
        bail!("Commit or discard the changes here first, so that the ones put aside can come back.")
    }
    let _one_at_a_time = STASHING.lock().unwrap_or_else(PoisonError::into_inner);
    let (_, commit) = stashes(folder, mark).into_iter().next().context("Nothing is put aside here.")?;
    if let Err(why) = out(git(folder).args(["stash", "apply", "--quiet", &commit])) {
        // It was clean before, so what a failed attempt left is only its own.
        let _ = out(git(folder).args(["reset", "--quiet", "--hard", "HEAD"]));
        return Err(why.context("What was put aside no longer fits here. It is still kept"));
    }
    let at = stashes(folder, mark).into_iter().find(|(_, one)| *one == commit).map(|(at, _)| at);
    at.map_or(Ok(()), |at| out(git(folder).args(["stash", "drop", "--quiet", &at])).map(drop))
}

/// Runs git with a repository's own hooks, which may take their time, and gives up in the end.
async fn patiently(folder: &Path, args: &[&str], input: Option<&str>) -> Result<()> {
    let mut asked = git(folder);
    asked.args(args).env("GIT_EDITOR", "true").stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(input) = piped(input)? {
        asked.stdin(input);
    }
    let mut asked = tokio::process::Command::from(asked);
    let done = tokio::time::timeout(TAKES_AT_MOST, asked.kill_on_drop(true).output())
        .await
        .context("Git took too long, so it was stopped.")?
        .context("git could not be run")?;
    if !done.status.success() {
        let (told, else_told) = (String::from_utf8_lossy(&done.stderr), String::from_utf8_lossy(&done.stdout));
        let why = if told.trim().is_empty() { else_told } else { told };
        bail!("git said: {}", why.trim());
    }
    Ok(())
}

/// `input` as something git reads: a pipe, holding all of it.
fn piped(input: Option<&str>) -> Result<Option<Stdio>> {
    let Some(input) = input else { return Ok(None) };
    let (reader, mut writer) = std::io::pipe()?;
    let input = input.to_owned();
    std::thread::spawn(move || writer.write_all(input.as_bytes()));
    Ok(Some(reader.into()))
}

#[cfg(test)]
mod tests {
    use super::{super::tests::*, *};

    fn paths(repo: &Path) -> Vec<(String, FileChangeKind)> {
        loose(repo).unwrap().into_iter().map(|file| (file.path, file.kind)).collect()
    }

    fn named(repo: &Path) {
        run(repo, &["config", "user.name", "Ada"]);
        run(repo, &["config", "user.email", "ada@example.com"]);
        run(repo, &["config", "core.autocrlf", "false"]);
    }

    #[tokio::test]
    async fn all_that_is_loose_is_committed_and_pushed_but_never_over_what_is_only_there() {
        let (home, repo) = repository("ship");
        named(&repo);
        assert!(commit(&repo, "Nothing").await.is_err());
        std::fs::write(repo.join("tides.csv"), "changed\n").unwrap();
        std::fs::write(repo.join("two words.txt"), "new\n").unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        run(&repo, &["add", "tides.csv"]);
        let kinds = [FileChangeKind::Removed, FileChangeKind::Changed, FileChangeKind::Added];
        let names = ["README.md", "tides.csv", "two words.txt"].map(str::to_owned);
        let mut found = paths(&repo);
        found.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(found, names.into_iter().zip(kinds).collect::<Vec<_>>());
        assert!(commit(&repo, "  ").await.is_err());
        commit(&repo, "Fix the tides\n\n\"Quoted\" and $HOME").await.unwrap();
        assert!(paths(&repo).is_empty());
        assert_eq!(run(&repo, &["log", "-1", "--format=%B"]), "Fix the tides\n\n\"Quoted\" and $HOME");

        let there = home.join("there.git");
        run(&home, &["init", "--quiet", "--bare", there.to_str().unwrap()]);
        run(&repo, &["remote", "add", "origin", there.to_str().unwrap()]);
        run(&repo, &["checkout", "--quiet", "-b", "tides"]);
        push(&repo).await.unwrap();
        assert_eq!(run(&there, &["rev-parse", "tides"]), run(&repo, &["rev-parse", "HEAD"]));
        let pushed = run(&there, &["rev-parse", "tides"]);
        run(&repo, &["commit", "--quiet", "--amend", "-m", "Another"]);
        assert!(push(&repo).await.is_err(), "a push that would lose a commit there is refused");
        assert_eq!(run(&there, &["rev-parse", "tides"]), pushed);

        let theirs = home.join("theirs.git");
        run(&home, &["init", "--quiet", "--bare", theirs.to_str().unwrap()]);
        run(&repo, &["remote", "add", "theirs", theirs.to_str().unwrap()]);
        run(&repo, &["config", "branch.tides.remote", "theirs"]);
        push(&repo).await.unwrap();
        assert_eq!(run(&theirs, &["rev-parse", "tides"]), run(&repo, &["rev-parse", "HEAD"]));
        assert_eq!(run(&there, &["rev-parse", "tides"]), pushed, "it goes where the branch came from");
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn a_conflict_is_not_committed_and_a_refused_commit_leaves_what_was_staged() {
        let (home, repo) = repository("refused");
        named(&repo);
        std::fs::write(repo.join("tides.csv"), "staged\n").unwrap();
        run(&repo, &["add", "tides.csv"]);
        std::fs::write(repo.join("new.txt"), "new\n").unwrap();
        run(&repo, &["config", "core.hooksPath", "hooks"]);
        std::fs::create_dir_all(repo.join("hooks")).unwrap();
        std::fs::write(repo.join("hooks/commit-msg"), "#!/bin/sh\necho not like this >&2\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(repo.join("hooks/commit-msg"), runs).unwrap();
        }
        assert!(format!("{:#}", commit(&repo, "Mine").await.unwrap_err()).contains("not like this"));
        assert_eq!(run(&repo, &["diff", "--cached", "--name-only"]), "tides.csv");

        std::fs::remove_dir_all(repo.join("hooks")).unwrap();
        commit(&repo, "Mine").await.unwrap();
        run(&repo, &["checkout", "--quiet", "-b", "other", "HEAD~1"]);
        std::fs::write(repo.join("tides.csv"), "another\n").unwrap();
        commit(&repo, "Another").await.unwrap();
        assert!(!git(&repo).args(["merge", "--quiet", "main"]).output().unwrap().status.success());
        let why = commit(&repo, "Merge").await.unwrap_err();
        assert!(format!("{why:#}").contains("both sides"), "{why:#}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn only_the_files_named_go_back_to_the_last_commit_and_a_copy_is_kept() {
        let (home, repo) = repository("discard");
        std::fs::write(repo.join("tides.csv"), "changed\n").unwrap();
        std::fs::write(repo.join("README.md"), "kept\n").unwrap();
        std::fs::write(repo.join("new.txt"), "made\n").unwrap();
        run(&repo, &["add", "--all"]);
        let name = "refs/icebow/turns/w1/discarded/1";
        discard(&home.join("tmp"), &repo, &["tides.csv".into(), "new.txt".into()], name).unwrap();
        assert_eq!(paths(&repo), [("README.md".to_owned(), FileChangeKind::Changed)]);
        assert!(!repo.join("new.txt").exists());
        assert_eq!(run(&repo, &["show", &format!("{name}:new.txt")]), "made");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn changes_put_aside_come_back_to_the_session_they_are_of() {
        let (home, repo) = repository("stash");
        named(&repo);
        let put = |name: &str| std::fs::write(repo.join(name), "x\n").unwrap();
        put("one.txt");
        stash(&repo, "w1").unwrap();
        put("two.txt");
        stash(&repo, "w12").unwrap();
        assert!(stash(&repo, "w1").is_err());
        assert_eq!((stashed(&repo, "w1"), stashed(&repo, "w12"), stashed(&repo, "w2")), (1, 1, 0));
        put("three.txt");
        assert!(unstash(&repo, "w1").is_err(), "not over changes that are here");
        std::fs::remove_file(repo.join("three.txt")).unwrap();
        unstash(&repo, "w1").unwrap();
        assert_eq!(paths(&repo), [("one.txt".to_owned(), FileChangeKind::Added)]);
        assert_eq!((stashed(&repo, "w1"), stashed(&repo, "w12")), (0, 1));
        let _ = std::fs::remove_dir_all(home);
    }
}
