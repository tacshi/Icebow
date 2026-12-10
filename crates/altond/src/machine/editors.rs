use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    pub id: String,
    pub name: String,
    pub command: Vec<String>,
    pub at_line: Option<String>,
}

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
    pub fn found() -> Vec<Editor> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let endings: &[&str] = if cfg!(windows) { &[".cmd", ".exe", ".bat"] } else { &[""] };
        KNOWN
            .iter()
            .filter_map(|known| {
                let on_path = std::env::split_paths(&path).flat_map(|folder| {
                    endings.iter().map(move |ending| folder.join(format!("{}{ending}", known.command)))
                });
                let app = cfg!(target_os = "macos").then(|| PathBuf::from(known.in_app));
                let command = on_path.chain(app).find(|command| runnable_file(command))?;
                Some(Editor {
                    id: known.id.to_owned(),
                    name: known.name.to_owned(),
                    command: vec![command.to_string_lossy().into_owned()],
                    at_line: known.at_line.map(str::to_owned),
                })
            })
            .collect()
    }

    fn asked(&self, folder: &Path, files: &[(PathBuf, Option<u32>)]) -> Vec<String> {
        let safe_arg = |raw: String| {
            if raw.starts_with('-') { format!("./{raw}") } else { raw }
        };
        let mut asked = self.command.clone();
        asked.push(safe_arg(folder.to_string_lossy().into_owned()));
        if !files.is_empty() {
            asked.extend(self.at_line.clone());
        }
        asked.extend(files.iter().map(|(file, line)| {
            let arg = match line {
                Some(line) => format!("{}:{line}", file.display()),
                None => file.to_string_lossy().into_owned(),
            };
            safe_arg(arg)
        }));
        asked
    }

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
        std::thread::spawn(move || drop(started.wait()));
        Ok(())
    }
}

fn runnable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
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
        assert_eq!(
            editor(Some("--goto")).asked(Path::new("/code/tides"), &[]),
            ["/usr/bin/e", "--reuse", "/code/tides"]
        );
        assert_eq!(
            editor(Some("--goto"))
                .asked(Path::new("--evil-dir"), &[(PathBuf::from("--inspect-extensions=9999"), Some(1))]),
            ["/usr/bin/e", "--reuse", "./--evil-dir", "--goto", "./--inspect-extensions=9999:1"]
        );
    }
}
