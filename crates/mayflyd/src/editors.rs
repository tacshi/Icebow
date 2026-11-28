//! A person's own editors on this host, and handing one of them files to open. Mayfly has no
//! editor and wants none: it shows what changed, and where a person wants to change something
//! themselves it opens the file where they already work.
//!
//! An editor is started by its own command, the one a person would type. Nothing is installed,
//! and nothing of the editor's is read or written.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

/// One editor a host can open files in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// What devices know it by: `code`, `zed`.
    pub id: String,
    /// What a person calls it.
    pub name: String,
    /// What starts it, before the things to open.
    pub command: Vec<String>,
    /// What it wants said before a `file:line`, if anything (`--goto`).
    pub at_line: Option<String>,
}

/// An editor Mayfly knows how to start: its command, where its app keeps that command on a Mac
/// when it is not on the path, and what it wants before a `file:line`.
struct Known {
    id: &'static str,
    name: &'static str,
    command: &'static str,
    in_app: &'static str,
    at_line: Option<&'static str>,
}

const KNOWN: [Known; 3] = [
    Known {
        id: "code",
        name: "VS Code",
        command: "code",
        in_app: "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
        at_line: Some("--goto"),
    },
    Known {
        id: "cursor",
        name: "Cursor",
        command: "cursor",
        in_app: "/Applications/Cursor.app/Contents/Resources/app/bin/cursor",
        at_line: Some("--goto"),
    },
    Known { id: "zed", name: "Zed", command: "zed", in_app: "/Applications/Zed.app/Contents/MacOS/cli", at_line: None },
];

impl Editor {
    /// The editors found on this host: each known one whose command is on the path, or in its
    /// app where a Mac keeps it.
    pub fn found() -> Vec<Editor> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        KNOWN
            .iter()
            .filter_map(|known| {
                let on_path = std::env::split_paths(&path).map(|folder| folder.join(known.command));
                let command = on_path.chain([PathBuf::from(known.in_app)]).find(|command| command.is_file())?;
                Some(Editor {
                    id: known.id.to_owned(),
                    name: known.name.to_owned(),
                    command: vec![command.to_string_lossy().into_owned()],
                    at_line: known.at_line.map(str::to_owned),
                })
            })
            .collect()
    }

    /// What is run to open `folder` with `files` in it, each at a line where one is given.
    fn asked(&self, folder: &Path, files: &[(PathBuf, Option<u32>)]) -> Vec<String> {
        let mut asked = self.command.clone();
        asked.push(folder.to_string_lossy().into_owned());
        if !files.is_empty() {
            asked.extend(self.at_line.clone());
        }
        asked.extend(files.iter().map(|(file, line)| match line {
            Some(line) => format!("{}:{line}", file.display()),
            None => file.to_string_lossy().into_owned(),
        }));
        asked
    }

    /// Opens `folder` in the editor with `files` in it, and returns at once: the editor is the
    /// person's from there.
    pub(crate) fn open(&self, folder: &Path, files: &[(PathBuf, Option<u32>)]) -> Result<()> {
        let asked = self.asked(folder, files);
        let (program, rest) = asked.split_first().context("an editor has a command")?;
        let mut started = Command::new(program)
            .args(rest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("{} could not be started", self.name))?;
        // Its command hands over to the editor and ends: that end is waited for, off to one side.
        std::thread::spawn(move || drop(started.wait()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_editor_is_asked_for_a_folder_and_its_files_at_their_lines() {
        let editor = |at_line: Option<&str>| Editor {
            id: "e".into(),
            name: "E".into(),
            command: vec!["/usr/bin/e".into(), "--reuse".into()],
            at_line: at_line.map(str::to_owned),
        };
        let files = [(PathBuf::from("/code/tides/tides.csv"), Some(4)), (PathBuf::from("/code/tides/notes.txt"), None)];
        assert_eq!(
            editor(Some("--goto")).asked(Path::new("/code/tides"), &files),
            ["/usr/bin/e", "--reuse", "/code/tides", "--goto", "/code/tides/tides.csv:4", "/code/tides/notes.txt"]
        );
        assert_eq!(
            editor(None).asked(Path::new("/code/tides"), &files[..1]),
            ["/usr/bin/e", "--reuse", "/code/tides", "/code/tides/tides.csv:4"]
        );
        // A folder alone is asked for with nothing after it.
        assert_eq!(
            editor(Some("--goto")).asked(Path::new("/code/tides"), &[]),
            ["/usr/bin/e", "--reuse", "/code/tides"]
        );
    }
}
