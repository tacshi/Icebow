use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use icebow_proto::{FileChangeKind, FileStatus, FoundFile};

use super::{
    git::{git, out, status::Status},
    is_repository,
};

const KEPT_FOR: Duration = Duration::from_secs(20);
const MOST_LISTED: usize = 60_000;
const DEEPEST: usize = 8;
const PASSED_BY: [&str; 6] = ["node_modules", "target", "build", "dist", "Pods", "DerivedData"];

struct Listed {
    at: Instant,
    files: Vec<Listing>,
    /// Which of `files` are changed, in the order Git tells them.
    changed: Vec<usize>,
}

struct Listing {
    path: String,
    /// The path as it is compared with what was asked for, and where the file's name begins in it.
    lower: String,
    name_at: usize,
    changed: bool,
}

impl Listing {
    fn of(path: String) -> Self {
        let lower = path.to_lowercase();
        let name_at = lower.rfind('/').map_or(0, |slash| slash + 1);
        Self { path, lower, name_at, changed: false }
    }
}

impl Listed {
    fn of(folder: &Path) -> Self {
        let (files, changed) = if is_repository(folder) {
            // Git is asked both at once: each answer takes as long as the whole repository is large.
            std::thread::scope(|apart| {
                let changed = apart.spawn(|| changed(folder));
                (tracked(folder), changed.join().unwrap_or_default())
            })
        } else {
            (walked(folder), Vec::new())
        };
        let mut files: Vec<Listing> = files.into_iter().map(Listing::of).collect();
        let places: HashMap<String, usize> =
            files.iter().enumerate().map(|(place, file)| (file.path.clone(), place)).collect();
        let changed = changed.into_iter().map(|path| {
            let place = places.get(&path).copied().unwrap_or_else(|| {
                files.push(Listing::of(path));
                files.len() - 1
            });
            files[place].changed = true;
            place
        });
        let changed = changed.collect();
        Self { at: Instant::now(), files, changed }
    }
}

fn kept() -> &'static Mutex<HashMap<PathBuf, Arc<Listed>>> {
    static KEPT: OnceLock<Mutex<HashMap<PathBuf, Arc<Listed>>>> = OnceLock::new();
    KEPT.get_or_init(Mutex::default)
}

fn listing(folder: &Path) -> Arc<Listed> {
    {
        let all = kept().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(listed) = all.get(folder).filter(|listed| listed.at.elapsed() < KEPT_FOR) {
            return listed.clone();
        }
    }
    let listed = Arc::new(Listed::of(folder));
    let mut all = kept().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    all.retain(|_, kept| kept.at.elapsed() < KEPT_FOR);
    all.insert(folder.to_path_buf(), listed.clone());
    listed
}

fn paths(bytes: &[u8]) -> impl Iterator<Item = String> + '_ {
    bytes
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
}

fn tracked(folder: &Path) -> Vec<String> {
    let listed = out(git(folder).args(["ls-files", "--cached", "--others", "--exclude-standard", "-z"]));
    let mut files: Vec<String> = listed.map(|bytes| paths(&bytes).take(MOST_LISTED).collect()).unwrap_or_default();
    files.dedup();
    files
}

/// The files in `folder` that are not as its last commit has them, but those removed.
fn changed(folder: &Path) -> Vec<String> {
    let files = Status::of(folder).map(Status::into_files).unwrap_or_default();
    let there = files.into_iter().filter(|file| file.kind != FileChangeKind::Removed && !file.path.ends_with('/'));
    there.map(|file| file.path).collect()
}

/// What git says changed under `folder`, by the name of each entry directly inside it: `Added` for
/// a file git does not track yet, `Changed` for any other change, and `Changed` for a folder that
/// holds a change of any kind (even a removed file). Empty outside a repository.
pub(crate) fn changed_within(folder: &Path) -> HashMap<String, FileStatus> {
    let mut within = HashMap::new();
    let Some(top) = folder.ancestors().find(|above| above.join(".git").exists()) else { return within };
    let Ok(here) = folder.strip_prefix(top) else { return within };
    let prefix: String = here.iter().map(|part| format!("{}/", part.to_string_lossy())).collect();
    let Ok(said) = out(git(folder).args(["status", "--porcelain", "-z", "--untracked-files=all", "--", "."])) else {
        return within;
    };
    let mut entries = paths(&said);
    while let Some(entry) = entries.next() {
        let (kind, path) = entry.split_at(entry.floor_char_boundary(entry.len().min(3)));
        if kind.starts_with('R') || kind.starts_with('C') {
            entries.next();
        }
        let Some(inside) = path.strip_prefix(prefix.as_str()) else { continue };
        let inside = inside.trim_end_matches('/');
        let (name, deeper) = match inside.split_once('/') {
            Some((name, _)) => (name, true),
            None => (inside, false),
        };
        if name.is_empty() {
            continue;
        }
        let status = if !deeper && kind.starts_with("??") { FileStatus::Added } else { FileStatus::Changed };
        let removed = !deeper && (kind.starts_with('D') || kind.ends_with("D "));
        if !removed {
            within.entry(name.to_owned()).or_insert(status);
        }
    }
    within
}

fn walked(folder: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut ahead = vec![(folder.to_path_buf(), 0)];
    while let Some((at, deep)) = ahead.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || PASSED_BY.contains(&name.as_str()) {
                continue;
            }
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() && deep < DEEPEST {
                ahead.push((entry.path(), deep + 1));
            } else if kind.is_file()
                && let Ok(inside) = entry.path().strip_prefix(folder)
            {
                files.push(inside.to_string_lossy().replace('\\', "/"));
                if files.len() >= MOST_LISTED {
                    return files;
                }
            }
        }
    }
    files
}

fn in_order(path: &str, asked: &str) -> bool {
    let mut letters = path.chars();
    asked.chars().all(|wanted| letters.any(|letter| letter == wanted))
}

/// How well `file` is what was `asked` for, in lower case: 0 is best, `None` is not at all.
fn ranked(file: &Listing, asked: &str) -> Option<u8> {
    let name = &file.lower[file.name_at..];
    if name.starts_with(asked) {
        Some(0)
    } else if name.contains(asked) {
        Some(1)
    } else if file.lower.contains(asked) {
        Some(2)
    } else {
        (!asked.contains(' ') && in_order(&file.lower, asked)).then_some(3)
    }
}

/// The files of `folders` that are most what was `asked` for, `most` of them: the best by rank,
/// then those changed, then those of the shortest path. What changed, when nothing is asked for.
pub(crate) fn find(folders: &[PathBuf], asked: &str, most: usize) -> Vec<FoundFile> {
    let asked = asked.trim().to_lowercase();
    let listed: Vec<Arc<Listed>> = folders.iter().map(|folder| listing(folder)).collect();
    // By rank, unchanged, length, and then the order they are listed in.
    let mut found: Vec<(u8, bool, usize, usize, usize)> = Vec::new();
    for (place, listed) in listed.iter().enumerate() {
        if asked.is_empty() {
            let changed = listed.changed.iter().enumerate();
            found.extend(changed.map(|(told, &at)| (0, false, listed.files[at].path.len(), place, told)));
        } else {
            let fitting = listed
                .files
                .iter()
                .enumerate()
                .filter_map(|(at, file)| Some((ranked(file, &asked)?, !file.changed, file.path.len(), place, at)));
            found.extend(fitting);
        }
    }
    if most < found.len() {
        found.select_nth_unstable(most);
        found.truncate(most);
    }
    found.sort_unstable();
    let shown = |(rank, _, _, place, at): (u8, bool, usize, usize, usize)| {
        let (folder, listed) = (&folders[place], &listed[place]);
        let at = if asked.is_empty() { listed.changed[at] } else { at };
        let path = &listed.files[at].path;
        let (under, name) = path.rsplit_once('/').unwrap_or(("", path));
        let under = if folders.len() > 1 {
            let called = folder.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
            if under.is_empty() { called.into_owned() } else { format!("{called} \u{00b7} {under}") }
        } else {
            under.to_owned()
        };
        let shown = if place == 0 { path.clone() } else { folder.join(path).to_string_lossy().into_owned() };
        FoundFile { path: shown, name: name.to_owned(), under, rank }
    };
    found.into_iter().map(shown).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_found_by_how_its_name_begins_then_by_its_name_then_its_path_then_its_letters() {
        let layout = |asked: &str| ranked(&Listing::of("src/ui/Layout.rs".to_owned()), asked);
        assert_eq!(layout("lay"), Some(0));
        assert_eq!(layout("out"), Some(1));
        assert_eq!(layout("ui/l"), Some(2));
        assert_eq!(layout("sul"), Some(3));
        assert_eq!(layout("zebra"), None);
    }

    #[test]
    fn a_folder_offers_what_changed_first_and_finds_the_rest_by_name() {
        let home = std::env::temp_dir().join(format!("mf-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let repo = home.join("tides");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let run = |args: &[&str]| {
            let done = git(&repo)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}");
        };
        run(&["init", "--quiet"]);
        std::fs::write(repo.join("README.md"), "# tides\n").unwrap();
        std::fs::write(repo.join("src/tides.rs"), "fn main() {}\n").unwrap();
        std::fs::write(repo.join("src/moon.rs"), "fn moon() {}\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(repo.join("target")).unwrap();
        std::fs::write(repo.join("target/tides"), "built").unwrap();
        run(&["add", "--all"]);
        run(&["commit", "--quiet", "-m", "first"]);
        std::fs::write(repo.join("src/moon.rs"), "fn moon() { phases() }\n").unwrap();
        let folders = [repo.clone()];
        let changed: Vec<String> = find(&folders, "", 6).into_iter().map(|file| file.path).collect();
        assert_eq!(changed, ["src/moon.rs"]);
        let named: Vec<String> = find(&folders, "tid", 6).into_iter().map(|file| file.path).collect();
        assert_eq!(named, ["src/tides.rs"], "what git ignores is not offered");
        let several: Vec<String> = find(&folders, "r", 2).into_iter().map(|file| file.path).collect();
        assert_eq!(several, ["README.md", "src/moon.rs"], "the best of all that fit, what changed before the rest");
        let first = &find(&folders, "moon", 6)[0];
        assert_eq!((first.name.as_str(), first.under.as_str()), ("moon.rs", "src"));
        std::fs::write(repo.join("src/tide_chart.rs"), "fn chart() {}\n").unwrap();
        let at_root = changed_within(&repo);
        assert_eq!(at_root.get("src"), Some(&FileStatus::Changed), "a folder holding changes is changed");
        assert_eq!(at_root.get("README.md"), None);
        let asked = super::super::git::spawned();
        let in_src = changed_within(&repo.join("src"));
        assert_eq!(super::super::git::spawned() - asked, 1);
        assert_eq!(in_src.get("moon.rs"), Some(&FileStatus::Changed));
        assert_eq!(in_src.get("tide_chart.rs"), Some(&FileStatus::Added));
        assert_eq!(in_src.get("tides.rs"), None);
        assert!(changed_within(&home).is_empty(), "outside a repository nothing is said");
        let _ = std::fs::remove_dir_all(home);
    }
}
