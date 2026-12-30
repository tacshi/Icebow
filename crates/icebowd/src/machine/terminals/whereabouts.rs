//! Which folder a shell the person types in is in, as `cd` moves it.
//!
//! macOS and Linux tell it of any process. PowerShell keeps its place to itself (`Set-Location`
//! leaves the process where it started), so on Windows its prompt says it, as Windows Terminal has
//! shells do: `OSC 9 ; 9 ; folder`.

use std::path::{Path, PathBuf};

use super::only;
#[cfg(unix)]
use crate::machine::processes::Process;

/// What PowerShell runs once the person's profile is read, to have its prompt say its folder. Their
/// own prompt runs first, so that it finds `$?` as their last command left it.
const PROMPT_SAYS_FOLDER: &str = r#"
$global:IcebowPrompt = $function:prompt
function global:prompt {
    & $global:IcebowPrompt
    if ($PWD.Provider.Name -eq 'FileSystem') {
        Write-Host -NoNewline "$([char]27)]9;9;$($PWD.ProviderPath)$([char]7)"
    }
}
"#;

/// What a shell the person types in is started with besides, for it to say where it is.
pub(super) fn arguments() -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    std::iter::once("-NoExit".to_owned()).chain(only(PROMPT_SAYS_FOLDER)).collect()
}

/// The longest path Windows takes.
const MOST_SAID: usize = 32 * 1024;

/// The folder `OSC 9 ; 9` says its shell is in, in quotes or not: `None` of any other sequence.
pub(super) fn folder_said(params: &[&[u8]]) -> Option<PathBuf> {
    let [b"9", b"9", path @ ..] = params else { return None };
    // A folder's name may hold the `;` that parts the sequence.
    let path = String::from_utf8(path.join(&b';')).ok()?;
    let path = path.trim_matches('"');
    (!path.is_empty() && path.len() <= MOST_SAID && !path.contains(char::is_control)).then(|| path.into())
}

pub(super) struct Whereabouts {
    #[cfg(unix)]
    shell: Option<Process>,
    /// The folder it started in, as it was given, and by the real path the system tells of it by.
    #[cfg(unix)]
    start: (PathBuf, PathBuf),
    last: PathBuf,
}

impl Whereabouts {
    /// Of the shell `process`, started in `folder`.
    pub(super) fn new(process: Option<u32>, folder: &Path) -> Self {
        #[cfg(not(unix))]
        let _ = process;
        Self {
            #[cfg(unix)]
            shell: process.and_then(|id| Process::of(i32::try_from(id).ok()?)),
            #[cfg(unix)]
            start: (folder.to_owned(), folder.canonicalize().unwrap_or_else(|_| folder.to_owned())),
            last: folder.to_owned(),
        }
    }

    /// The folder the shell went to since this was last asked, after it printed something that said
    /// it is in `said`.
    pub(super) fn moved(&mut self, said: Option<PathBuf>) -> Option<PathBuf> {
        let now = self.now(said)?;
        if now == self.last {
            return None;
        }
        self.last.clone_from(&now);
        Some(now)
    }

    /// What a program prints here may come from another computer, as over `ssh`: the system knows.
    /// A folder opened by a link keeps the link's name, and so do those in it.
    #[cfg(unix)]
    fn now(&self, _said: Option<PathBuf>) -> Option<PathBuf> {
        let now = self.shell.as_ref()?.folder()?;
        let (given, real) = &self.start;
        Some(match now.strip_prefix(real) {
            Ok(within) => given.components().chain(within.components()).collect(),
            Err(_) => now,
        })
    }

    #[cfg(not(unix))]
    fn now(&self, said: Option<PathBuf>) -> Option<PathBuf> {
        said
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_said_whole_in_quotes_or_not_and_other_sequences_say_none() {
        let said = |sequence: &str| folder_said(&sequence.split(';').map(str::as_bytes).collect::<Vec<_>>());
        assert_eq!(said(r"9;9;E:\projects\Icebow"), Some(r"E:\projects\Icebow".into()));
        assert_eq!(said(r#"9;9;"C:\Users\Ada Lovelace""#), Some(r"C:\Users\Ada Lovelace".into()));
        assert_eq!(said(r"9;9;D:\a;b\项目"), Some(r"D:\a;b\项目".into()));
        for other in ["9;9;", "9;9", "9;4;1;50", "9;Build finished", "7;file:///tmp", "9;9;C:\\a\u{1}b"] {
            assert_eq!(said(other), None, "{other:?}");
        }
    }
}
