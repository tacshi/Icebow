//! How git is asked, and what is read of a repository without asking it: on Windows git takes far
//! longer to start than to answer.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
    time::Duration,
};

use anyhow::{Context, Result, bail};

pub(super) mod history;
pub(super) mod moves;
pub(super) mod refs;
pub(super) mod settings;
pub(super) mod status;
pub(super) mod within;

/// How long a remote may take to hand over what was asked of it, where somebody waits for all of it.
pub(super) const HANDS_OVER_WITHIN: Duration = Duration::from_secs(120);

/// Where git is. Once found it is not looked for again, for as long as it is there.
fn git_program() -> OsString {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    if let Some(found) = FOUND.get().filter(|found| found.is_file()) {
        return found.into();
    }
    match installed() {
        Some(found) => {
            let _ = FOUND.set(found.clone());
            found.into_os_string()
        }
        None => "git".into(),
    }
}

#[cfg(windows)]
fn installed() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path).map(|folder| folder.join("git.exe"));
    let kept = |within: &str, folder: &str| {
        std::env::var_os(within).map(|at| PathBuf::from(at).join(folder).join("cmd").join("git.exe"))
    };
    on_path
        .chain(kept("ProgramFiles", "Git"))
        .chain(kept("LOCALAPPDATA", "Programs/Git"))
        .find(|program| program.is_file())
}

#[cfg(not(windows))]
fn installed() -> Option<PathBuf> {
    None
}

#[cfg(test)]
thread_local! {
    static SPAWNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times git was started from this thread.
#[cfg(test)]
pub(crate) fn spawned() -> usize {
    SPAWNED.get()
}

fn git_bare() -> Command {
    #[cfg(test)]
    SPAWNED.set(SPAWNED.get() + 1);
    let mut git = Command::new(git_program());
    icebow_link::active_subprocess_env().apply_std(&mut git);
    for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY"] {
        git.env_remove(inherited);
    }
    git.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null());
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        git.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut git, 0x0800_0000);
    git
}

/// Git told to work in `folder`. New files are never left out of what it says, whatever the
/// repository is set to: it would remove them with a worktree, and not say so.
pub(super) fn git(folder: &Path) -> Command {
    let mut git = git_bare();
    git.arg("-C").arg(folder).args(["-c", "core.quotePath=false", "-c", "status.showUntrackedFiles=normal"]);
    git.arg("--literal-pathspecs");
    git
}

pub(super) fn out(git: &mut Command) -> Result<Vec<u8>> {
    let done = git.output().context("git could not be run")?;
    if !done.status.success() {
        bail!("git said: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(done.stdout)
}

pub(super) fn word(git: &mut Command) -> Result<String> {
    Ok(String::from_utf8_lossy(&out(git)?).trim().to_owned())
}

/// Makes `into` a checkout of the repository at `from`, which may be a bundle.
pub(super) fn clone(from: &Path, into: &Path) -> Result<()> {
    out(git_bare().args(["clone", "--quiet", "--"]).args([from, into])).map(drop)
}

/// Has git do what a remote is needed for, and gives up on one that does not answer within `limit`.
pub(super) fn from_afar(git: &mut Command, limit: Duration) -> Result<()> {
    let ended = within::run(git, limit).context("git could not be run")?;
    match ended.status {
        Some(_) if ended.success() => Ok(()),
        Some(_) => bail!("git said: {}", ended.stderr.trim()),
        None => bail!("The remote did not answer in {} seconds.", limit.as_secs()),
    }
}

/// What `git <args>` prints in `dir`, without the line breaks it ends in: none when it fails or
/// prints nothing.
pub(crate) fn git_output(dir: &Path, args: &[&str]) -> Option<String> {
    let printed = out(git(dir).args(args)).ok()?;
    let text = String::from_utf8_lossy(&printed).trim_end_matches(['\n', '\r']).to_owned();
    (!text.trim().is_empty()).then_some(text)
}

/// What git prints when it is told `input`.
pub(super) fn fed(git: &mut Command, input: &[u8]) -> Result<Vec<u8>> {
    let git = git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = git.spawn().context("git could not be run")?;
    let mut stdin = child.stdin.take().context("git takes what it is told")?;
    let done = std::thread::scope(|beside| {
        // Told from beside: git may answer before it has heard it all. That it stopped early shows in how
        // it ends.
        beside.spawn(move || std::io::Write::write_all(&mut stdin, input));
        child.wait_with_output()
    });
    let done = done.context("git could not be run")?;
    if !done.status.success() {
        bail!("git said: {}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(done.stdout)
}

/// Whether `text` is the whole id of an object.
pub(super) fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The object each of `names` stands for in `folder`, if it is there. They are asked for together: on
/// Windows it takes git far longer to start than to answer.
pub(super) fn objects(folder: &Path, names: &[String]) -> Result<Vec<Option<String>>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    // A name is a line of its own, and none that git knows holds a space.
    let asked = |name: &String| if name.contains(char::is_whitespace) { "\n".to_owned() } else { format!("{name}\n") };
    let asked: String = names.iter().map(asked).collect();
    let told = fed(git(folder).args(["cat-file", "--batch-check=%(objectname)"]), asked.as_bytes())?;
    let told = String::from_utf8_lossy(&told).into_owned();
    let found: Vec<_> = told.lines().map(|line| is_object_id(line).then(|| line.to_owned())).collect();
    if found.len() != names.len() {
        bail!("git did not say what each name is in {}", folder.display());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{repository, run};

    #[test]
    fn what_git_prints_keeps_the_spaces_its_first_line_starts_with() {
        let (home, repo) = repository("leading-space");
        std::fs::write(repo.join("README.md"), "changed\n").unwrap();
        assert_eq!(git_output(&repo, &["status", "--short"]).as_deref(), Some(" M README.md"));
        assert_eq!(git_output(&repo, &["diff", "--cached"]), None, "nothing printed is nothing");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn names_are_looked_up_together_and_each_that_is_not_there_is_known_as_such() {
        let (home, repo) = repository("objects");
        let head = word(git(&repo).args(["rev-parse", "HEAD"])).unwrap();
        let tree = word(git(&repo).args(["rev-parse", "HEAD^{tree}"])).unwrap();
        let none = "0123456789abcdef0123456789abcdef01234567";
        let asked = ["HEAD^{commit}", "refs/heads/none", "", "HEAD\nHEAD", none, "HEAD^{tree}"].map(str::to_owned);
        let found = objects(&repo, &asked).unwrap();
        assert_eq!(found, [Some(head), None, None, None, None, Some(tree)]);
        assert_eq!(objects(&repo, &[]).unwrap(), []);

        let empty = home.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        run(&empty, &["init", "--quiet"]);
        assert_eq!(objects(&empty, &asked[..1]).unwrap(), [None], "nothing is committed yet");
        let _ = std::fs::remove_dir_all(home);
    }
}
