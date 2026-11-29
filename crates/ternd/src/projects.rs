//! Projects: folders that already exist on the host (`docs/projects.md`). Adding one remembers
//! where it is and nothing more.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

/// A folder a person asked to add, checked.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Folder {
    /// Where it really is, with links followed: one folder is one project however it is reached.
    pub path: PathBuf,
    pub repository: bool,
}

/// Looks at `path` on this host. It must be a folder that is there.
pub(crate) fn look(path: &str) -> Result<Folder> {
    let asked = path.trim();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let asked = match (asked.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(asked),
    };
    if !asked.is_absolute() {
        bail!("A project is a folder on the host, named from its root: {path} is not.")
    }
    let Ok(path) = asked.canonicalize() else { bail!("There is no folder at {}.", asked.display()) };
    if !path.is_dir() {
        bail!("{} is a file. A project is a folder.", path.display())
    }
    // A checkout's `.git` is a folder; a worktree's or a submodule's is a file.
    let repository = path.join(".git").exists();
    Ok(Folder { path, repository })
}

/// A name for the project at `path` that no other project on the host has: the folder's name,
/// then with its parent's, then with a number.
pub(crate) fn name(path: &Path, taken: &[String]) -> String {
    let own = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
    let free = |name: &String| !taken.contains(name);
    if free(&own) {
        return own;
    }
    let parent = path.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned());
    let with_parent = parent.map_or_else(|| own.clone(), |parent| format!("{own} ({parent})"));
    if free(&with_parent) {
        return with_parent;
    }
    (2..).map(|n| format!("{with_parent} {n}")).find(free).unwrap_or(with_parent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_folder_of_the_same_name_is_told_apart_by_its_parent() {
        let taken = vec!["web".to_owned()];
        assert_eq!(name(Path::new("/code/acme/web"), &[]), "web");
        assert_eq!(name(Path::new("/code/clients/web"), &taken), "web (clients)");
        let taken = vec!["web".to_owned(), "web (clients)".to_owned()];
        assert_eq!(name(Path::new("/other/clients/web"), &taken), "web (clients) 2");
    }

    #[test]
    fn only_a_folder_that_is_there_can_be_a_project() {
        let here = std::env::temp_dir().join(format!("mf-look-{}", std::process::id()));
        std::fs::create_dir_all(here.join("repo/.git")).unwrap();
        std::fs::write(here.join("note.txt"), "x").unwrap();
        let repo = look(here.join("repo").to_str().unwrap()).unwrap();
        assert!(repo.repository);
        assert_eq!(repo.path, here.join("repo").canonicalize().unwrap());
        assert!(!look(here.to_str().unwrap()).unwrap().repository);
        assert!(look(here.join("note.txt").to_str().unwrap()).unwrap_err().to_string().contains("is a file"));
        assert!(look(here.join("gone").to_str().unwrap()).unwrap_err().to_string().starts_with("There is no folder"));
        assert!(look("relative/path").is_err());
        std::fs::remove_dir_all(&here).unwrap();
    }
}
