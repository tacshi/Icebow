use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::{Result, bail};
use icebow_proto::{BrowseSort, FileEntry, FileListing, FolderEntry, FolderListing};

use crate::files;

const MOST_LISTED: usize = 500;
const NOT_KEPT: [&str; 2] = ["Library", "AppData"];
const KEPT_IN: [&str; 11] =
    ["Code", "Projects", "Developer", "dev", "src", "repos", "git", "workspace", "work", "Sites", "source"];

pub(crate) fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    home.or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty())).map(PathBuf::from)
}

pub(crate) fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

pub(crate) fn canonical_home() -> Option<PathBuf> {
    home_dir().and_then(|home| home.canonicalize().ok()).map(plain)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Folder {
    pub path: PathBuf,
    pub repository: bool,
    pub branch: Option<String>,
    pub slug: Option<String>,
}

/// A worktree path can retain the host's spelling of a symlinked home (e.g. /var on macOS).
pub(crate) fn matches_checkout(stored: &Path, canonical: &Path) -> bool {
    stored == canonical || stored.canonicalize().map(plain).is_ok_and(|path| path == canonical)
}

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
    let repository = path.join(".git").exists();
    let branch = if repository { files::checked_out(&path) } else { None };
    let slug = repository.then(|| files::repo_slug(&path)).flatten();
    Ok(Folder { path, repository, branch, slug })
}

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

fn entry(name: String, path: &Path, projects: &[String]) -> FolderEntry {
    let at = path.to_string_lossy().into_owned();
    FolderEntry { name, repository: path.join(".git").exists(), project: projects.contains(&at), path: at }
}

fn kept(name: &str) -> bool {
    !(name.starts_with('.') || name.starts_with('$') || NOT_KEPT.contains(&name) || name == "System Volume Information")
}

pub(crate) fn listed(path: &str, projects: &[String]) -> Result<FolderListing> {
    let folder = look(path)?;
    let at = Some(folder.path.to_string_lossy().into_owned());
    let up = folder.path.parent().map(|up| up.to_string_lossy().into_owned());
    let read = match std::fs::read_dir(&folder.path) {
        Ok(read) => read,
        Err(why) if why.kind() == std::io::ErrorKind::PermissionDenied => {
            let unreadable = if cfg!(target_os = "macos") {
                "This Mac does not let Icebow look in this folder. Its owner can allow it on the Mac, in System \
                 Settings, under Privacy & Security, Files & Folders."
            } else {
                "This computer does not let Icebow look in this folder."
            };
            return Ok(FolderListing { at, up, folders: Vec::new(), unreadable: Some(unreadable.to_owned()) });
        }
        Err(why) => bail!("Icebow could not look in {}: {why}", folder.path.display()),
    };
    let mut folders: Vec<FolderEntry> = read
        .filter_map(|found| {
            let found = found.ok()?;
            let name = found.file_name().to_string_lossy().into_owned();
            let path = found.path();
            (kept(&name) && path.is_dir()).then(|| entry(name, &path, projects))
        })
        .collect();
    folders.sort_by_key(|folder| folder.name.to_lowercase());
    folders.truncate(MOST_LISTED);
    Ok(FolderListing { at, up, folders, unreadable: None })
}

pub(crate) fn places(projects: &[String]) -> FolderListing {
    let mut places: Vec<FolderEntry> = Vec::new();
    let mut add = |name: String, path: &Path| {
        let at = path.to_string_lossy();
        if path.is_dir() && !places.iter().any(|place| place.path == at) {
            places.push(entry(name, path, projects));
        }
    };
    if let Some(home) = canonical_home() {
        add("Home".to_owned(), &home);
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

fn modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |dur| dur.as_millis().min(u64::MAX as u128) as u64)
}

fn file_entry(name: String, path: &Path, projects: &[String], group: &str) -> FileEntry {
    let meta = std::fs::metadata(path).ok();
    let is_dir = meta.as_ref().map_or_else(|| path.is_dir(), std::fs::Metadata::is_dir);
    let bytes = if is_dir { 0 } else { meta.as_ref().map_or(0, std::fs::Metadata::len) };
    let mtime = meta.as_ref().map_or(0, modified_ms);
    let at = path.to_string_lossy().into_owned();
    let repository = is_dir && path.join(".git").exists();
    let project = is_dir && projects.contains(&at);
    let hidden = name.starts_with('.') || name.starts_with('$');
    FileEntry {
        name,
        path: at,
        is_dir,
        bytes,
        modified_ms: mtime,
        repository,
        project,
        hidden,
        group: group.to_owned(),
    }
}

pub(crate) fn browse_files(
    path: &str,
    projects: &[String],
    show_hidden: bool,
    sort: BrowseSort,
) -> Result<FileListing> {
    let folder = look(path)?;
    let at = Some(folder.path.to_string_lossy().into_owned());
    let up = folder.path.parent().map(|up| up.to_string_lossy().into_owned());
    let read = match std::fs::read_dir(&folder.path) {
        Ok(read) => read,
        Err(why) if why.kind() == std::io::ErrorKind::PermissionDenied => {
            let unreadable = if cfg!(target_os = "macos") {
                "This Mac does not let Icebow look in this folder. Its owner can allow it on the Mac, in System \
                 Settings, under Privacy & Security, Files & Folders."
            } else {
                "This computer does not let Icebow look in this folder."
            };
            return Ok(FileListing { at, up, entries: Vec::new(), unreadable: Some(unreadable.to_owned()) });
        }
        Err(why) => bail!("Icebow could not look in {}: {why}", folder.path.display()),
    };
    let mut entries: Vec<FileEntry> = read
        .filter_map(|found| {
            let found = found.ok()?;
            let name = found.file_name().to_string_lossy().into_owned();
            if name == "System Volume Information" || (!show_hidden && !kept(&name)) {
                return None;
            }
            let path = found.path();
            let meta = std::fs::metadata(&path).ok()?;
            if !meta.is_dir() && !meta.is_file() {
                return None;
            }
            let is_dir = meta.is_dir();
            let bytes = if is_dir { 0 } else { meta.len() };
            let mtime = modified_ms(&meta);
            let at = path.to_string_lossy().into_owned();
            let repository = is_dir && path.join(".git").exists();
            let project = is_dir && projects.contains(&at);
            let hidden = name.starts_with('.') || name.starts_with('$');
            Some(FileEntry {
                name,
                path: at,
                is_dir,
                bytes,
                modified_ms: mtime,
                repository,
                project,
                hidden,
                group: String::new(),
            })
        })
        .collect();
    match sort {
        BrowseSort::Recent => {
            entries.sort_by(|a, b| {
                b.modified_ms.cmp(&a.modified_ms).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
        BrowseSort::Name => {
            entries.sort_by(|a, b| {
                (!a.is_dir).cmp(&(!b.is_dir)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
        }
    }
    entries.truncate(MOST_LISTED);
    Ok(FileListing { at, up, entries, unreadable: None })
}

pub(crate) fn file_places(session_folders: &[PathBuf], projects: &[String]) -> FileListing {
    const QUICK_PLACES: [&str; 3] = ["Desktop", "Downloads", "Documents"];
    let mut entries: Vec<FileEntry> = Vec::new();
    let mut add = |name: String, path: &Path, group: &str| {
        let canonical = path.canonicalize().map(plain).unwrap_or_else(|_| path.to_path_buf());
        let at = canonical.to_string_lossy();
        if canonical.is_dir() && !entries.iter().any(|entry| entry.path == at) {
            entries.push(file_entry(name, &canonical, projects, group));
        }
    };
    for folder in session_folders {
        let name =
            folder.file_name().map_or_else(|| folder.display().to_string(), |name| name.to_string_lossy().into_owned());
        add(name, folder, "session");
    }
    if let Some(home) = canonical_home() {
        for name in QUICK_PLACES {
            let candidate = home.join(name);
            if candidate.is_dir() {
                add(name.to_owned(), &candidate, "place");
            }
        }
        add("Home".to_owned(), &home, "place");
    }
    for project in projects {
        let path = Path::new(project);
        let name = path.file_name().map_or_else(|| project.clone(), |name| name.to_string_lossy().into_owned());
        add(name, path, "project");
    }
    if cfg!(windows) {
        for letter in 'A'..='Z' {
            add(format!("{letter}:"), Path::new(&format!("{letter}:\\")), "drive");
        }
    }
    FileListing { at: None, up: None, entries, unreadable: None }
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
        let here = std::env::temp_dir().join(format!("icebow-listed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&here);
        for folder in ["web/.git", "api", ".hidden", "Library", "notes"] {
            std::fs::create_dir_all(here.join(folder)).unwrap();
        }
        std::fs::write(here.join("readme.txt"), "a file is no folder").unwrap();
        let root = plain(here.canonicalize().unwrap());
        let api = root.join("api").to_string_lossy().into_owned();
        let listing = listed(here.to_str().unwrap(), std::slice::from_ref(&api)).unwrap();
        assert_eq!(listing.at.as_deref(), Some(root.to_str().unwrap()));
        assert_eq!(listing.up, root.parent().map(|up| up.to_string_lossy().into_owned()));
        let seen: Vec<(&str, bool, bool)> =
            listing.folders.iter().map(|folder| (folder.name.as_str(), folder.repository, folder.project)).collect();
        assert_eq!(seen, [("api", false, true), ("notes", false, false), ("web", true, false)]);
        assert!(listed(here.join("readme.txt").to_str().unwrap(), &[]).is_err());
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

    #[test]
    fn browse_files_lists_folders_and_files_with_hidden_toggle_and_sort() {
        let here = std::env::temp_dir().join(format!("icebow-browse-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&here);
        std::fs::create_dir_all(here.join("repo/.git")).unwrap();
        std::fs::create_dir_all(here.join("docs")).unwrap();
        std::fs::write(here.join("zeta.txt"), b"hello world").unwrap();
        std::fs::write(here.join("alpha.png"), b"png").unwrap();
        std::fs::write(here.join(".env"), b"SECRET=1").unwrap();

        let root = plain(here.canonicalize().unwrap());
        let repo_path = root.join("repo").to_string_lossy().into_owned();

        // Name sort without hidden: folders first (alpha), then files (alpha), dotfiles omitted.
        let by_name =
            browse_files(root.to_str().unwrap(), std::slice::from_ref(&repo_path), false, BrowseSort::Name).unwrap();
        let names: Vec<(&str, bool, u64)> =
            by_name.entries.iter().map(|e| (e.name.as_str(), e.is_dir, e.bytes)).collect();
        assert_eq!(names, [("docs", true, 0), ("repo", true, 0), ("alpha.png", false, 3), ("zeta.txt", false, 11)]);
        assert!(by_name.entries[1].repository && by_name.entries[1].project);

        // Hidden toggle reveals `.env`.
        let with_hidden = browse_files(root.to_str().unwrap(), &[], true, BrowseSort::Name).unwrap();
        assert!(with_hidden.entries.iter().any(|e| e.name == ".env" && e.hidden && !e.is_dir));

        // Quick places puts session folders first, then places, then non-duplicate projects.
        let quick = file_places(&[root.join("repo")], &[repo_path.clone(), root.join("docs").to_string_lossy().into()]);
        assert!(quick.at.is_none());
        assert_eq!(quick.entries[0].group, "session");
        assert_eq!(quick.entries[0].path, repo_path);
        assert!(quick.entries.iter().any(|e| e.group == "project" && e.name == "docs"));
        assert_eq!(quick.entries.iter().filter(|e| e.path == repo_path).count(), 1);

        std::fs::remove_dir_all(&here).unwrap();
    }
}
