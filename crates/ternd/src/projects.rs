//! Projects: folders that already exist on the host (`docs/projects.md`). Adding one remembers
//! where it is and nothing more. A device that is not the host's own screen picks one from the
//! host's folders as the host lists them (`folders.list`), since its own picker shows its own.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use tern_proto::{FolderEntry, FolderListing};

/// The most folders listed in one.
const MOST_LISTED: usize = 500;
/// Folders a person does not keep things in, by name: the system's own, in a home.
const NOT_KEPT: [&str; 2] = ["Library", "AppData"];
/// Folders of a home that are often where code is kept, offered among the places to begin.
const KEPT_IN: [&str; 11] =
    ["Code", "Projects", "Developer", "dev", "src", "repos", "git", "workspace", "work", "Sites", "source"];

/// The person's home folder on this host: `HOME`, or on Windows `USERPROFILE`.
pub(crate) fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    home.or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty())).map(PathBuf::from)
}

/// A path as a person writes it. On Windows, where a folder really is comes back with `\\?\` in
/// front (`\\?\C:\src`, `\\?\UNC\server\share`), which no one types and other programs read
/// badly: it is left off. No other system writes it.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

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
    let rest = asked.strip_prefix("~/").or_else(|| asked.strip_prefix("~\\"));
    let asked = match (rest, home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ if asked == "~" => home_dir().unwrap_or_else(|| PathBuf::from(asked)),
        _ => PathBuf::from(asked),
    };
    if !asked.is_absolute() {
        bail!("A project is a folder on the host, named from its root: {path} is not.")
    }
    let Ok(path) = asked.canonicalize().map(plain) else { bail!("There is no folder at {}.", asked.display()) };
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

/// One folder as a device lists it, called `name`. `projects` are the paths of the host's.
fn entry(name: String, path: &Path, projects: &[String]) -> FolderEntry {
    let at = path.to_string_lossy().into_owned();
    FolderEntry { name, repository: path.join(".git").exists(), project: projects.contains(&at), path: at }
}

/// Whether a folder called `name` is one a person keeps things in: not hidden, not the system's.
fn kept(name: &str) -> bool {
    !(name.starts_with('.') || name.starts_with('$') || NOT_KEPT.contains(&name) || name == "System Volume Information")
}

/// The folders in the folder at `path`, by name, each with whether it is a repository and
/// whether it is a project already (`projects`, the paths of the host's). It waits on the disk,
/// and on a Mac on its owner, who may be asked on its own screen whether Tern may look in a
/// folder of theirs (Documents, Desktop, Downloads, a disk plugged in): it is called off the
/// threads that answer, and given up on after a while.
pub(crate) fn listed(path: &str, projects: &[String]) -> Result<FolderListing> {
    let folder = look(path)?;
    let at = Some(folder.path.to_string_lossy().into_owned());
    let up = folder.path.parent().map(|up| up.to_string_lossy().into_owned());
    let read = match std::fs::read_dir(&folder.path) {
        Ok(read) => read,
        Err(why) if why.kind() == std::io::ErrorKind::PermissionDenied => {
            let unreadable = if cfg!(target_os = "macos") {
                "This Mac does not let Tern look in this folder. Its owner can allow it on the Mac, in System \
                 Settings, under Privacy & Security, Files & Folders."
            } else {
                "This computer does not let Tern look in this folder."
            };
            return Ok(FolderListing { at, up, folders: Vec::new(), unreadable: Some(unreadable.to_owned()) });
        }
        Err(why) => bail!("Tern could not look in {}: {why}", folder.path.display()),
    };
    let mut folders: Vec<FolderEntry> = read
        .filter_map(|found| {
            let found = found.ok()?;
            let name = found.file_name().to_string_lossy().into_owned();
            let path = found.path();
            // A link to a folder is a folder to the person too.
            (kept(&name) && path.is_dir()).then(|| entry(name, &path, projects))
        })
        .collect();
    folders.sort_by_key(|folder| folder.name.to_lowercase());
    folders.truncate(MOST_LISTED);
    Ok(FolderListing { at, up, folders, unreadable: None })
}

/// The places to begin looking for a folder: home, the folders in it where code is often kept,
/// the folders the host's projects are in (a new one is often beside them), and on Windows
/// each disk.
pub(crate) fn places(projects: &[String]) -> FolderListing {
    let mut places: Vec<FolderEntry> = Vec::new();
    let mut add = |name: String, path: &Path| {
        let at = path.to_string_lossy();
        if path.is_dir() && !places.iter().any(|place| place.path == at) {
            places.push(entry(name, path, projects));
        }
    };
    if let Some(home) = home_dir().and_then(|home| home.canonicalize().ok()).map(plain) {
        add("Home".to_owned(), &home);
        // By their names on the disk, however they are capitalised there.
        let mut in_home: Vec<String> = std::fs::read_dir(&home)
            .into_iter()
            .flatten()
            .filter_map(|found| Some(found.ok()?.file_name().to_string_lossy().into_owned()))
            .filter(|name| KEPT_IN.iter().any(|kept| kept.eq_ignore_ascii_case(name)))
            .collect();
        in_home.sort_by_key(|name| name.to_lowercase());
        for name in in_home {
            add(name.clone(), &home.join(&name));
        }
    }
    for project in projects {
        if let Some(parent) = Path::new(project).parent().filter(|parent| parent.parent().is_some()) {
            let name = parent
                .file_name()
                .map_or_else(|| parent.display().to_string(), |name| name.to_string_lossy().into_owned());
            add(name, parent);
        }
    }
    if cfg!(windows) {
        for letter in 'A'..='Z' {
            add(format!("{letter}:"), Path::new(&format!("{letter}:\\")));
        }
    }
    FolderListing { at: None, up: None, folders: places, unreadable: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_path_is_written_as_a_person_writes_it() {
        assert_eq!(plain(PathBuf::from(r"\\?\C:\src\web")), PathBuf::from(r"C:\src\web"));
        assert_eq!(plain(PathBuf::from(r"\\?\UNC\server\share\web")), PathBuf::from(r"\\server\share\web"));
        assert_eq!(plain(PathBuf::from("/Users/me/web")), PathBuf::from("/Users/me/web"));
    }

    #[test]
    fn a_folder_lists_the_folders_a_person_keeps_each_said_to_be_a_repository_or_a_project() {
        let here = std::env::temp_dir().join(format!("tern-listed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&here);
        for folder in ["web/.git", "api", ".hidden", "Library", "notes"] {
            std::fs::create_dir_all(here.join(folder)).unwrap();
        }
        std::fs::write(here.join("readme.txt"), "a file is no folder").unwrap();
        // Where it really is, as a person writes it: on Windows without `\\?\` in front.
        let root = plain(here.canonicalize().unwrap());
        let api = root.join("api").to_string_lossy().into_owned();
        let listing = listed(here.to_str().unwrap(), std::slice::from_ref(&api)).unwrap();
        assert_eq!(listing.at.as_deref(), Some(root.to_str().unwrap()));
        assert_eq!(listing.up, root.parent().map(|up| up.to_string_lossy().into_owned()));
        let seen: Vec<(&str, bool, bool)> =
            listing.folders.iter().map(|folder| (folder.name.as_str(), folder.repository, folder.project)).collect();
        assert_eq!(seen, [("api", false, true), ("notes", false, false), ("web", true, false)]);
        assert!(listed(here.join("readme.txt").to_str().unwrap(), &[]).is_err());
        // The places to begin from include where the projects are.
        let places = places(&[api]);
        assert!(places.folders.iter().any(|place| place.path == root.to_string_lossy()), "{places:?}");
        assert!(places.at.is_none() && places.up.is_none());
        std::fs::remove_dir_all(&here).unwrap();
    }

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
        assert_eq!(repo.path, plain(here.join("repo").canonicalize().unwrap()));
        assert!(!look(here.to_str().unwrap()).unwrap().repository);
        assert!(look(here.join("note.txt").to_str().unwrap()).unwrap_err().to_string().contains("is a file"));
        assert!(look(here.join("gone").to_str().unwrap()).unwrap_err().to_string().starts_with("There is no folder"));
        assert!(look("relative/path").is_err());
        std::fs::remove_dir_all(&here).unwrap();
    }
}
