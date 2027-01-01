//! The worktrees of a repository, as git lists them.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::files::git::{git, out};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(in crate::files) struct Listed {
    pub at: PathBuf,
    pub head: Option<String>,
    /// The branch checked out in it, if one is.
    pub branch: Option<String>,
}

/// All worktrees of the repository `folder` is in, its main one too. Their paths are exact, as one
/// may end in a space or hold a line break.
pub(in crate::files) fn listed(folder: &Path) -> Result<Vec<Listed>> {
    let list = |more: &[&str]| out(git(folder).args(["worktree", "list", "--porcelain"]).args(more));
    if let Ok(raw) = list(&["-z"]) {
        return Ok(read(&raw, 0));
    }
    // Git before 2.36 cannot end the lines with a zero byte.
    let raw = list(&[]).with_context(|| format!("could not list worktrees in {}", folder.display()))?;
    Ok(read(&raw, b'\n'))
}

fn read(raw: &[u8], line_end: u8) -> Vec<Listed> {
    let mut all: Vec<Listed> = Vec::new();
    for line in raw.split(|byte| *byte == line_end) {
        if let Some(at) = line.strip_prefix(b"worktree ") {
            all.push(Listed { at: path(at), ..Listed::default() });
        } else if let Some(last) = all.last_mut() {
            let said = |what: &[u8]| line.strip_prefix(what).map(|said| String::from_utf8_lossy(said).into_owned());
            last.head = said(b"HEAD ").or(last.head.take());
            last.branch = said(b"branch refs/heads/").or(last.branch.take());
        }
    }
    all
}

#[cfg(unix)]
fn path(bytes: &[u8]) -> PathBuf {
    <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes).into()
}

#[cfg(not(unix))]
fn path(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).into_owned().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktrees_are_read_with_their_exact_paths_however_the_lines_end() {
        let lines = [
            "worktree /w/ends ",
            "HEAD a1",
            "branch refs/heads/tide/fix",
            "",
            "worktree /w/b",
            "HEAD b2",
            "detached",
            "",
        ];
        let expected = [
            Listed { at: "/w/ends ".into(), head: Some("a1".into()), branch: Some("tide/fix".into()) },
            Listed { at: "/w/b".into(), head: Some("b2".into()), branch: None },
        ];
        assert_eq!(read(lines.join("\n").as_bytes(), b'\n'), expected);
        assert_eq!(read(lines.join("\0").as_bytes(), 0), expected);
        assert_eq!(read(b"worktree /w/two\nlines\0HEAD a1\0\0", 0)[0].at, Path::new("/w/two\nlines"));
    }
}
