use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use icebow_proto::{FolderEntry, FolderListing};

use crate::files;

const MOST_LISTED: usize = 500;
const NOT_KEPT: [&str; 7] =
    ["Library", "AppData", "node_modules", "bower_components", "jspm_packages", "__pycache__", "DerivedData"];
const KEPT_IN: [&str; 11] =
    ["Code", "Projects", "Developer", "dev", "src", "repos", "git", "workspace", "work", "Sites", "source"];

/// Version-control internal metadata directories that are never working-tree projects.
const VCS_METADATA_DIRS: [&str; 5] = [".git", ".hg", ".svn", ".jj", ".bzr"];

/// Sensitive credential stores that should never be added as an agent project.
const CREDENTIAL_DIRS: [&str; 3] = [".ssh", ".gnupg", ".aws"];

/// OS trash and volume metadata directories that are never projects.
const VOLUME_METADATA_DIRS: [&str; 7] = [
    "$recycle.bin",
    "system volume information",
    ".trash",
    ".trashes",
    ".spotlight-v100",
    ".fseventsd",
    ".temporaryitems",
];

/// Unambiguous dependency, virtual-environment, build-cache, and IDE metadata directories.
const TOOL_AND_DEP_DIRS: [&str; 33] = [
    "node_modules",
    "bower_components",
    "jspm_packages",
    "__pycache__",
    "deriveddata",
    ".venv",
    ".tox",
    ".nox",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".hypothesis",
    ".cache",
    ".npm",
    ".pnpm-store",
    ".yarn",
    ".parcel-cache",
    ".turbo",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".angular",
    ".vite",
    ".gradle",
    ".m2",
    ".cargo",
    ".rustup",
    ".dart_tool",
    ".pub-cache",
    ".terraform",
    ".terragrunt-cache",
    ".vscode",
    ".idea",
];

/// Additional IDE metadata directories checked alongside [`TOOL_AND_DEP_DIRS`].
const EXTRA_IDE_DIRS: [&str; 2] = [".vs", ".fleet"];

/// Unix top-level OS directories (the directory itself and everything inside it).
const UNIX_SYSTEM_PREFIXES: [&str; 13] =
    ["system", "library", "dev", "proc", "sys", "bin", "sbin", "usr", "etc", "boot", "cores", "lost+found", "run"];

/// Unix top-level container directories that cannot themselves be projects, though subdirectories
/// inside them (e.g. `/Volumes/SSD/my-repo` or `/tmp/repro`) can be.
const UNIX_CONTAINER_EXACT: [&str; 9] =
    ["volumes", "applications", "users", "home", "var", "private", "tmp", "opt", "mnt"];

/// Windows drive-root OS directories (the directory itself and everything inside it).
const WINDOWS_SYSTEM_PREFIXES: [&str; 6] =
    ["windows", "program files", "program files (x86)", "programdata", "recovery", "perflogs"];

/// Windows drive-root container directories that cannot themselves be projects.
const WINDOWS_CONTAINER_EXACT: [&str; 1] = ["users"];

/// User-home OS app-data directories (`~/Library`, `~/AppData`) and anything inside them.
const HOME_APPDATA_DIRS: [&str; 2] = ["library", "appdata"];

/// Icebow internal subdirectories under `~/.icebow` that are never user projects
/// (while allowing `~/.icebow/plugins/<name>` for plugin authoring).
const ICEBOW_INTERNAL_SUBDIRS: [&str; 6] = ["worktrees", "attached", "handed", "received", "agents", "logs"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathRoot {
    Unix,
    WindowsDrive(char),
    Unc,
    Relative,
}

fn split_segments(path: &Path) -> (PathRoot, Vec<String>) {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned));
    let text = stripped.as_deref().unwrap_or(raw.as_ref());

    if let Some(rest) = text.strip_prefix(r"\\") {
        let mut parts = rest.split(['\\', '/']).filter(|s| !s.is_empty());
        // Skip \\server\share prefix so `segments` are relative to the share root.
        let _server = parts.next();
        let _share = parts.next();
        return (PathRoot::Unc, parts.map(str::to_owned).collect());
    }

    let bytes = text.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = &text[2..];
        let parts = rest.split(['\\', '/']).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        return (PathRoot::WindowsDrive(drive), parts);
    }

    if text.starts_with('/') {
        let parts = text.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
        return (PathRoot::Unix, parts);
    }

    let parts = text.split(['/', '\\']).filter(|s| !s.is_empty()).map(str::to_owned).collect();
    (PathRoot::Relative, parts)
}

fn has_ascii_ci(list: &[&str], value: &str) -> bool {
    list.iter().any(|item| item.eq_ignore_ascii_case(value))
}

fn home_relative<'a>(root: PathRoot, segments: &'a [String], home: &Path) -> Option<&'a [String]> {
    let (home_root, home_segments) = split_segments(home);
    if root != home_root || home_segments.is_empty() || segments.len() < home_segments.len() {
        return None;
    }
    let case_insensitive = matches!(root, PathRoot::WindowsDrive(_) | PathRoot::Unc) || cfg!(target_os = "macos");
    let matches = home_segments
        .iter()
        .zip(segments.iter())
        .all(|(a, b)| if case_insensitive { a.eq_ignore_ascii_case(b) } else { a == b });
    matches.then(|| &segments[home_segments.len()..])
}

/// Returns a human-readable reason if `path` must not be selected as an Icebow project.
pub(crate) fn project_rejection(path: &Path) -> Option<String> {
    let mut homes = Vec::new();
    if let Some(home) = home_dir() {
        homes.push(plain(home));
    }
    if let Some(canon) = canonical_home()
        && !homes.contains(&canon)
    {
        homes.push(canon);
    }
    project_rejection_with_homes(path, &homes)
}

fn project_rejection_with_homes(path: &Path, homes: &[PathBuf]) -> Option<String> {
    let (root, segments) = split_segments(path);
    if segments.is_empty() {
        return Some(format!("{} is a drive or filesystem root and cannot be added as a project.", path.display()));
    }

    for seg in &segments {
        if has_ascii_ci(&VCS_METADATA_DIRS, seg) {
            return Some(format!(
                "{} is version-control metadata ({seg}) and cannot be added as a project.",
                path.display()
            ));
        }
        if has_ascii_ci(&CREDENTIAL_DIRS, seg) {
            return Some(format!(
                "{} is a credentials folder ({seg}) and cannot be added as a project.",
                path.display()
            ));
        }
        if has_ascii_ci(&VOLUME_METADATA_DIRS, seg) {
            return Some(format!("{} is a system folder ({seg}) and cannot be added as a project.", path.display()));
        }
        if has_ascii_ci(&TOOL_AND_DEP_DIRS, seg)
            || has_ascii_ci(&EXTRA_IDE_DIRS, seg)
            || seg.to_ascii_lowercase().ends_with(".egg-info")
        {
            return Some(format!(
                "{} is a tool or dependency folder ({seg}) and cannot be added as a project.",
                path.display()
            ));
        }
    }

    match root {
        PathRoot::Unix => {
            let first = segments[0].as_str();
            if has_ascii_ci(&UNIX_SYSTEM_PREFIXES, first)
                || (first.eq_ignore_ascii_case("private")
                    && segments.get(1).is_some_and(|second| second.eq_ignore_ascii_case("etc")))
            {
                return Some(format!("{} is a system folder and cannot be added as a project.", path.display()));
            }
            if (segments.len() == 1 && has_ascii_ci(&UNIX_CONTAINER_EXACT, first))
                || (segments.len() == 2
                    && first.eq_ignore_ascii_case("private")
                    && (segments[1].eq_ignore_ascii_case("var") || segments[1].eq_ignore_ascii_case("tmp")))
            {
                return Some(format!(
                    "{} is a system folder. Choose a project folder inside it instead.",
                    path.display()
                ));
            }
        }
        PathRoot::WindowsDrive(_) => {
            let first = segments[0].as_str();
            if has_ascii_ci(&WINDOWS_SYSTEM_PREFIXES, first) {
                return Some(format!("{} is a system folder and cannot be added as a project.", path.display()));
            }
            if segments.len() == 1 && has_ascii_ci(&WINDOWS_CONTAINER_EXACT, first) {
                return Some(format!(
                    "{} is a system folder. Choose a project folder inside it instead.",
                    path.display()
                ));
            }
        }
        PathRoot::Unc | PathRoot::Relative => {}
    }

    for home in homes {
        let Some(rel) = home_relative(root, &segments, home) else {
            continue;
        };
        if rel.is_empty() {
            return Some(format!("{} is your home folder. Choose a project folder inside it instead.", path.display()));
        }
        if has_ascii_ci(&HOME_APPDATA_DIRS, &rel[0]) {
            return Some(format!(
                "{} is a system app-data folder ({}) and cannot be added as a project.",
                path.display(),
                rel[0]
            ));
        }
        if rel[0].eq_ignore_ascii_case(".icebow") && (rel.len() == 1 || has_ascii_ci(&ICEBOW_INTERNAL_SUBDIRS, &rel[1]))
        {
            return Some(format!("{} is an Icebow internal folder and cannot be added as a project.", path.display()));
        }
    }

    None
}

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

/// Resolves `path` and validates that it is allowed to be registered as an Icebow project.
pub(crate) fn look_project(path: &str) -> Result<Folder> {
    let folder = look(path)?;
    if let Some(reason) = project_rejection(&folder.path) {
        bail!("{reason}");
    }
    Ok(folder)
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

fn kept(name: &str, at_root: bool) -> bool {
    if name.starts_with('.')
        || name.starts_with('$')
        || has_ascii_ci(&NOT_KEPT, name)
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.to_ascii_lowercase().ends_with(".egg-info")
    {
        return false;
    }
    if at_root && (has_ascii_ci(&UNIX_SYSTEM_PREFIXES, name) || has_ascii_ci(&WINDOWS_SYSTEM_PREFIXES, name)) {
        return false;
    }
    true
}

pub(crate) fn listed(path: &str, projects: &[String]) -> Result<FolderListing> {
    let folder = look(path)?;
    let at_root = folder.path.parent().is_none();
    let not_project = project_rejection(&folder.path).is_some();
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
            return Ok(FolderListing {
                at,
                up,
                folders: Vec::new(),
                unreadable: Some(unreadable.to_owned()),
                not_project,
            });
        }
        Err(why) => bail!("Icebow could not look in {}: {why}", folder.path.display()),
    };
    let mut folders: Vec<FolderEntry> = read
        .filter_map(|found| {
            let found = found.ok()?;
            let name = found.file_name().to_string_lossy().into_owned();
            let path = found.path();
            (kept(&name, at_root) && path.is_dir()).then(|| entry(name, &path, projects))
        })
        .collect();
    folders.sort_by_key(|folder| folder.name.to_lowercase());
    folders.truncate(MOST_LISTED);
    Ok(FolderListing { at, up, folders, unreadable: None, not_project })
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
    FolderListing { at: None, up: None, folders: places, unreadable: None, not_project: false }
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
        for folder in ["web/.git", "api", ".hidden", "Library", "node_modules", "__pycache__", "notes"] {
            std::fs::create_dir_all(here.join(folder)).unwrap();
        }
        std::fs::write(here.join("readme.txt"), "a file is no folder").unwrap();
        let root = plain(here.canonicalize().unwrap());
        let api = root.join("api").to_string_lossy().into_owned();
        let listing = listed(here.to_str().unwrap(), std::slice::from_ref(&api)).unwrap();
        assert_eq!(listing.at.as_deref(), Some(root.to_str().unwrap()));
        assert_eq!(listing.up, root.parent().map(|up| up.to_string_lossy().into_owned()));
        assert!(!listing.not_project);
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
        let _ = std::fs::remove_dir_all(&here);
        std::fs::create_dir_all(here.join("repo/.git/hooks")).unwrap();
        std::fs::create_dir_all(here.join("repo/node_modules/pkg")).unwrap();
        std::fs::write(here.join("note.txt"), "x").unwrap();
        let repo = look_project(here.join("repo").to_str().unwrap()).unwrap();
        assert!(repo.repository);
        assert_eq!(repo.path, plain(here.join("repo").canonicalize().unwrap()));
        assert!(!look_project(here.to_str().unwrap()).unwrap().repository);
        assert!(look_project(here.join("note.txt").to_str().unwrap()).unwrap_err().to_string().contains("is a file"));
        assert!(
            look_project(here.join("gone").to_str().unwrap())
                .unwrap_err()
                .to_string()
                .starts_with("There is no folder")
        );
        assert!(look_project("relative/path").is_err());
        assert!(
            look_project(here.join("repo/.git").to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("version-control metadata")
        );
        assert!(
            look_project(here.join("repo/.git/hooks").to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("version-control metadata")
        );
        assert!(
            look_project(here.join("repo/node_modules/pkg").to_str().unwrap())
                .unwrap_err()
                .to_string()
                .contains("tool or dependency folder")
        );
        std::fs::remove_dir_all(&here).unwrap();
    }

    #[test]
    fn non_project_directories_are_rejected_across_platforms() {
        let unix_homes = vec![PathBuf::from("/Users/alice")];
        let win_homes = vec![PathBuf::from(r"C:\Users\alice")];

        for bad in [
            "/",
            "/Users/alice",
            "/Users/alice/Projects/Icebow/.git",
            "/Users/alice/Projects/Icebow/.git/objects",
            "/Users/alice/Projects/app/.hg",
            "/Users/alice/Projects/app/.svn",
            "/Users/alice/Projects/app/.jj",
            "/Users/alice/Projects/app/.bzr",
            "/Users/alice/.ssh",
            "/Users/alice/.gnupg",
            "/Users/alice/.aws",
            "/Users/alice/Projects/app/node_modules",
            "/Users/alice/Projects/app/node_modules/lodash",
            "/Users/alice/Projects/app/__pycache__",
            "/Users/alice/Projects/app/.venv",
            "/Users/alice/Projects/app/.next",
            "/Users/alice/Projects/app/.vscode",
            "/Users/alice/Projects/app/.idea",
            "/Users/alice/Projects/app/pkg.egg-info",
            "/Users/alice/Library",
            "/Users/alice/Library/Caches",
            "/Users/alice/.Trash",
            "/Users/alice/.icebow",
            "/Users/alice/.icebow/worktrees/w5/Icebow",
            "/System",
            "/System/Library",
            "/etc",
            "/private/etc",
            "/usr/local",
            "/Users",
            "/Volumes",
            "/tmp",
            "/private/tmp",
        ] {
            assert!(
                project_rejection_with_homes(Path::new(bad), &unix_homes).is_some(),
                "expected Unix path to be rejected: {bad}"
            );
        }

        for good in [
            "/Users/alice/Projects/Icebow",
            "/Users/alice/Projects/target",
            "/Users/alice/Projects/windows",
            "/Users/alice/Projects/library",
            "/Users/alice/.config/nvim",
            "/Users/alice/.dotfiles",
            "/Users/alice/.icebow/plugins/my-plugin",
            "/Volumes/ExternalSSD/Icebow",
            "/tmp/scratch-repro",
            "/private/var/folders/ab/mf-test/repo",
        ] {
            assert_eq!(
                project_rejection_with_homes(Path::new(good), &unix_homes),
                None,
                "expected Unix path to be allowed: {good}"
            );
        }

        for bad in [
            r"E:\",
            r"\\server\share",
            r"E:\projects\Icebow\.git",
            r"E:\projects\Icebow\.git\refs",
            r"E:\projects\Icebow\.GIT",
            r"C:\Users\alice",
            r"C:\Users\alice\AppData",
            r"C:\Users\alice\AppData\Local\Temp",
            r"C:\Users",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Program Files\Git",
            r"C:\ProgramData",
            r"C:\$Recycle.Bin",
            r"E:\System Volume Information",
            r"E:\projects\web\node_modules",
        ] {
            assert!(
                project_rejection_with_homes(Path::new(bad), &win_homes).is_some(),
                "expected Windows path to be rejected: {bad}"
            );
        }

        for good in [
            r"E:\projects\Icebow",
            r"E:\projects\windows",
            r"C:\Users\alice\src\app",
            r"\\server\share\projects\Icebow",
        ] {
            assert_eq!(
                project_rejection_with_homes(Path::new(good), &win_homes),
                None,
                "expected Windows path to be allowed: {good}"
            );
        }
    }
}
