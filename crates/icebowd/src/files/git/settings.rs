//! How a repository is set up: its remotes, and what its branches follow. Git is asked for all of it
//! at once, and asked again when a file it came from has changed.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use anyhow::Result;

use super::{git, out, refs::Kept};
use crate::files::home_dir;

/// The place a repository is pushed to unless it says otherwise, and whose pull requests Icebow shows.
pub(crate) const ORIGIN: &str = "origin";

/// How long settings are gone by unasked, for what no file seen here would tell of.
const GOOD_FOR: Duration = Duration::from_secs(300);
/// How many repositories' settings are kept at once.
const MOST: usize = 256;

/// What a repository is set to, with what the person has set for all of them.
#[derive(Debug, Default)]
pub(in crate::files) struct Settings {
    /// By name, as git lists them: the later of two goes before the earlier.
    all: Vec<Setting>,
}

#[derive(Debug)]
struct Setting {
    name: String,
    value: String,
    /// The file it is in, as git names it.
    from: String,
}

impl Setting {
    /// The file it is in, for settings that were asked for in `folder`.
    fn file(&self, folder: &Path) -> Option<PathBuf> {
        self.from.strip_prefix("file:").map(|from| folder.join(from))
    }

    /// Whether it names a file that settings come from too, always or in some case.
    fn includes(&self) -> bool {
        self.name == "include.path" || (self.name.starts_with("includeif.") && self.name.ends_with(".path"))
    }

    /// The file it names, which need not be there: none where only git knows which it means.
    fn included(&self, folder: &Path) -> Option<PathBuf> {
        if let Some(at_home) = self.value.strip_prefix("~/") {
            return Some(home_dir()?.join(at_home));
        }
        let plain = !self.value.starts_with(['~', '%']) && !self.value.is_empty();
        plain.then(|| Some(self.file(folder)?.parent()?.join(&self.value)))?
    }
}

/// A file that settings come from, as it was when they were read.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    file: PathBuf,
    state: Option<(SystemTime, u64, u64)>,
}

impl Seen {
    fn now(file: PathBuf) -> Self {
        let state = fs::metadata(&file).ok().and_then(|about| Some((about.modified().ok()?, about.len(), own(&about))));
        Self { file, state }
    }

    fn still(&self) -> bool {
        Self::now(self.file.clone()) == *self
    }
}

/// What tells a file from one put in its place, as git puts one there for each change.
#[cfg(unix)]
fn own(about: &fs::Metadata) -> u64 {
    std::os::unix::fs::MetadataExt::ino(about)
}

#[cfg(not(unix))]
fn own(_: &fs::Metadata) -> u64 {
    0
}

struct Cached {
    settings: Arc<Settings>,
    files: Vec<Seen>,
    read: Instant,
}

static CACHED: LazyLock<Mutex<HashMap<PathBuf, Cached>>> = LazyLock::new(Mutex::default);

impl Settings {
    /// What the repository at `folder` is set to: nothing where that cannot be read.
    pub(in crate::files) fn of(folder: &Path) -> Arc<Self> {
        Self::read(folder).unwrap_or_default()
    }

    fn read(folder: &Path) -> Result<Arc<Self>> {
        let Some(kept) = Kept::of(folder) else { return Self::ask(folder).map(Arc::new) };
        let cached = || CACHED.lock().unwrap_or_else(PoisonError::into_inner);
        let good = |cached: &Cached| cached.read.elapsed() < GOOD_FOR && cached.files.iter().all(Seen::still);
        let shared = kept.common.join("config");
        if let Some(cached) = cached().get(folder)
            && cached.files.first().is_some_and(|first| first.file == shared)
            && good(cached)
        {
            return Ok(cached.settings.clone());
        }
        // Seen before they are read: what changes meanwhile then counts as changed since.
        let always: Vec<Seen> =
            [shared, kept.own.join("config.worktree")].into_iter().chain(own_files()).map(Seen::now).collect();
        let settings = Arc::new(Self::ask(folder)?);
        let mut cached = cached();
        cached.remove(folder);
        if let Some(files) = settings.files(folder, always) {
            if cached.len() >= MOST {
                cached.clear();
            }
            cached.insert(folder.to_path_buf(), Cached { settings: settings.clone(), files, read: Instant::now() });
        }
        Ok(settings)
    }

    fn ask(folder: &Path) -> Result<Self> {
        let told = out(git(folder).args(["config", "--list", "--show-origin", "-z"]))?;
        let mut told = told.split(|byte| *byte == 0).map(String::from_utf8_lossy);
        let mut all = Vec::new();
        while let (Some(from), Some(setting)) = (told.next(), told.next()) {
            // One named without a value is a yes.
            let (name, value) = setting.split_once('\n').unwrap_or((&setting, "true"));
            all.push(Setting { name: name.to_owned(), value: value.to_owned(), from: from.into_owned() });
        }
        Ok(Self { all })
    }

    /// The files these settings are from: none when something else has a say in them too.
    fn files(&self, folder: &Path, always: Vec<Seen>) -> Option<Vec<Seen>> {
        if self.all.iter().any(|one| one.name.starts_with("includeif.onbranch:")) {
            return None;
        }
        let mut named: BTreeSet<PathBuf> = self.all.iter().filter_map(|one| one.file(folder)).collect();
        for one in self.all.iter().filter(|one| one.includes()) {
            named.insert(one.included(folder)?);
        }
        let mut files = always;
        for file in named {
            if !files.iter().any(|seen| seen.file == file) {
                files.push(Seen::now(file));
            }
        }
        files.iter().skip(1).all(|seen| seen.state.is_some() || !self.comes_from(folder, &seen.file)).then_some(files)
    }

    fn comes_from(&self, folder: &Path, file: &Path) -> bool {
        self.all.iter().filter_map(|one| one.file(folder)).any(|from| from == file)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.all.iter().rfind(|one| one.name == name).map(|one| one.value.as_str()).filter(|value| !value.is_empty())
    }

    /// Whether the repository has its files nowhere.
    pub(in crate::files) fn is_bare(&self) -> bool {
        self.get("core.bare").is_some_and(says_yes)
    }

    /// Whether `name` is set to yes in the repository at `folder` itself.
    pub(in crate::files) fn is_set_here(&self, folder: &Path, name: &str) -> bool {
        let Some(shared) = Kept::of(folder).map(|kept| kept.common.join("config")) else { return false };
        let here = |one: &&Setting| one.name == name && one.file(folder).is_some_and(|from| same_file(&from, &shared));
        self.all.iter().rfind(here).is_some_and(|one| says_yes(&one.value))
    }

    pub(in crate::files) fn has_remote(&self) -> bool {
        self.all.iter().any(|one| one.name.starts_with("remote.") && one.name.ends_with(".url"))
    }

    /// Where the remote called `name` is fetched from, as `git remote get-url` says it.
    fn address(&self, name: &str) -> Option<String> {
        let name = format!("remote.{name}.url");
        let url = self.all.iter().filter(|one| one.name == name).map(|one| one.value.as_str());
        let url = url.into_iter().find(|url| !url.is_empty())?;
        let instead = self.all.iter().filter_map(|one| {
            let base = one.name.strip_prefix("url.")?.strip_suffix(".insteadof")?;
            url.strip_prefix(one.value.as_str()).filter(|_| !one.value.is_empty()).map(|rest| (base, rest))
        });
        // The longest beginning counts.
        let instead = instead.min_by_key(|(_, rest)| rest.len());
        Some(instead.map_or_else(|| url.to_owned(), |(base, rest)| format!("{base}{rest}")))
    }

    /// The remote `git push` takes `branch` to, if it is set.
    pub(in crate::files) fn pushes_to(&self, branch: &str) -> Option<&str> {
        self.get(&format!("branch.{branch}.pushremote"))
            .or_else(|| self.get("remote.pushdefault"))
            .or_else(|| self.get(&format!("branch.{branch}.remote")))
            .filter(|remote| *remote != ".")
    }
}

/// Where `origin` of the repository in `folder` is fetched from.
pub(crate) fn origin_address(folder: &Path) -> Option<String> {
    Settings::of(folder).address(ORIGIN)
}

/// As [`origin_address`], and fails where that there is none cannot be said for sure.
pub(crate) fn origin_as_kept(folder: &Path) -> Result<Option<String>> {
    Ok(Settings::read(folder)?.address(ORIGIN))
}

/// The files a person keeps settings for all their repositories in, whether they are there or not.
fn own_files() -> Vec<PathBuf> {
    let beside = std::env::var_os("XDG_CONFIG_HOME").filter(|at| !at.is_empty()).map(PathBuf::from);
    let beside = beside.or_else(|| home_dir().map(|home| home.join(".config")));
    let own = home_dir().map(|home| home.join(".gitconfig"));
    own.into_iter().chain(beside.map(|at| at.join("git").join("config"))).collect()
}

fn same_file(one: &Path, other: &Path) -> bool {
    one == other || fs::canonicalize(one).ok().zip(fs::canonicalize(other).ok()).is_some_and(|(a, b)| a == b)
}

fn says_yes(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "true" | "yes" | "on") || value.parse().is_ok_and(|n: i64| n != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{
        git::spawned,
        tests::{repository, run},
    };

    #[test]
    fn settings_are_asked_for_once_and_again_when_they_change() {
        let (home, repo) = repository("settings");
        run(&repo, &["config", "url.https://example.com/.insteadOf", "ex:"]);
        run(&repo, &["config", "url.https://example.com/tides/.insteadOf", "ex:t/"]);
        assert!(!Settings::of(&repo).has_remote());
        run(&repo, &["remote", "add", "origin", "ex:t/app.git"]);
        let apart = home.join("apart");
        run(&repo, &["worktree", "add", "--quiet", "-b", "Tides/Ebb", &apart.to_string_lossy()]);
        let started = spawned();
        for folder in [&repo, &repo, &apart, &apart] {
            let settings = Settings::of(folder);
            assert!(settings.has_remote() && !settings.is_bare());
            assert_eq!(settings.address("origin").as_deref(), Some("https://example.com/tides/app.git"));
            assert_eq!(settings.pushes_to("Tides/Ebb"), None);
        }
        assert_eq!(spawned(), started + 2, "once for each folder");

        run(&repo, &["config", "branch.Tides/Ebb.pushRemote", "fork"]);
        run(&repo, &["config", "--bool", "icebow.managed", "true"]);
        for folder in [&repo, &apart] {
            let settings = Settings::of(folder);
            assert_eq!(settings.pushes_to("Tides/Ebb"), Some("fork"));
            assert!(settings.is_set_here(folder, "icebow.managed"));
            assert_eq!(run(folder, &["remote", "get-url", "origin"]), settings.address("origin").unwrap());
        }
        let _ = fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_that_settings_are_told_to_come_from_too_counts_once_it_is_there() {
        let (home, repo) = repository("settings-included");
        let absolute = home.join("absolute.cfg");
        std::fs::write(home.join("empty.cfg"), "").unwrap();
        run(&repo, &["config", "--add", "include.path", "../../absent.cfg"]);
        run(&repo, &["config", "--add", "include.path", "../../empty.cfg"]);
        // As git knows it: a folder for what is temporary may be reached through a link.
        let inner = run(&repo, &["rev-parse", "--absolute-git-dir"]);
        run(&repo, &["config", &format!("includeIf.gitdir/i:{inner}.path"), &absolute.to_string_lossy()]);
        for (nth, file) in ["absent.cfg", "empty.cfg", "absolute.cfg"].into_iter().enumerate() {
            let named = format!("branch.tides{nth}.remote");
            assert_eq!(Settings::of(&repo).pushes_to(&format!("tides{nth}")), None, "{file}");
            std::fs::write(home.join(file), format!("[branch \"tides{nth}\"]\n\tremote = fork\n")).unwrap();
            assert_eq!(run(&repo, &["config", &named]), "fork");
            assert_eq!(Settings::of(&repo).pushes_to(&format!("tides{nth}")), Some("fork"), "{file}");
        }
        let _ = fs::remove_dir_all(home);
    }
}
