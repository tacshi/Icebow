//! The Node.js that plugins run on. A plugin whose command is a plain `node` gets Icebow's own
//! copy, so it needs none on the computer and runs on a version Icebow was made for.
//!
//! The copy is downloaded once a plugin that needs it is enabled, never within a call to one. Until
//! it is there, and where Icebow has none for the computer, the `node` on `PATH` is used.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tokio::sync::watch;

use super::super::sandbox::RUNTIMES;
use crate::machine::{
    disk::{
        download::{Checksum, Download, in_place},
        folders,
    },
    program::{on_path, runs_musl},
};

/// Names the Node.js to use instead, as the full path of its program.
const NODE_ENV: &str = "ICEBOW_NODE";

/// The release Icebow uses, of a line with long-term support. Its hashes are those of its
/// `SHASUMS256.txt`, which is signed: check the signature when changing them.
const VERSION: &str = "24.24.0";

/// Where Node.js's program is in its folder.
const PROGRAM: &str = if cfg!(windows) { "node.exe" } else { "bin/node" };

/// How long after a failed download a plugin that needs it has it tried again.
const RETRY: Duration = Duration::from_secs(60);

/// A release of Node.js for this computer.
struct Release {
    version: String,
    /// The folder its archive holds it in.
    packed: String,
    download: Download,
}

impl Release {
    fn for_this_computer() -> Option<Self> {
        let (platform, ending, sha256) = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("macos", "aarch64") => {
                ("darwin-arm64", "tar.gz", "a729e07b7a04780eaf657544ab0a6d6c25a64a06f835cbc4caf50d9fe4126e14")
            }
            ("macos", "x86_64") => {
                ("darwin-x64", "tar.gz", "584e8ea7a28ae61bd74d550c23883026b6febf7c0def35588a0ff62128875272")
            }
            ("linux", "aarch64") if !runs_musl() => {
                ("linux-arm64", "tar.gz", "b6f6681e3560e4d61ffbcd6686e25640624276f4b6b28015647bbeee0fb9a5a8")
            }
            ("linux", "x86_64") if !runs_musl() => {
                ("linux-x64", "tar.gz", "dde10a3a9dc4b3a942ecd0aef322dd9ed3ad869eebe7988cfba8101efd6ea937")
            }
            ("windows", "aarch64") => {
                ("win-arm64", "zip", "e182bd1026a6811c5ef22d8380dcc0bbb78006f752ee911f830f9b418e0da22f")
            }
            ("windows", "x86_64") => {
                ("win-x64", "zip", "97cde0e6f2bfc44422cdb37ea507ca06f257b8bd70852ee532d44684e46561fc")
            }
            _ => return None,
        };
        let packed = format!("node-v{VERSION}-{platform}");
        Some(Self {
            version: VERSION.to_owned(),
            download: Download {
                address: format!("https://nodejs.org/dist/v{VERSION}/{packed}.{ending}"),
                checksum: Checksum::Sha256(sha256.to_owned()),
                local: false,
            },
            packed,
        })
    }

    /// Downloads it into a folder of its version within `folder`, and removes the ones before it.
    async fn install(&self, folder: &Path) -> Result<()> {
        let partial = folder.join(format!(".{}.partial", self.version));
        folders::remove_folder(&partial).await.context("Icebow could not make room for Node.js")?;
        let placed = self.unpack(&partial, &folder.join(&self.version)).await;
        let _ = folders::remove_folder(&partial).await;
        placed?;
        for entry in std::fs::read_dir(folder)?.flatten() {
            if entry.file_name() != *self.version {
                // One a plugin still runs on may stay behind on Windows, until the next release.
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }

    async fn unpack(&self, partial: &Path, place: &Path) -> Result<()> {
        tokio::fs::create_dir_all(partial).await.context("Icebow could not make a folder for Node.js")?;
        self.download.unpack_into(partial, "Node.js", &|_| {}).await?;
        in_place(partial, &Path::new(&self.packed).join(PROGRAM), "Node.js")?;
        folders::remove_folder(place).await.context("Icebow could not replace Node.js")?;
        folders::move_folder(&partial.join(&self.packed), place).await.context("Icebow could not put Node.js in place")
    }
}

enum Fetch {
    /// Not begun, or done.
    Idle,
    Coming,
    Failed {
        why: String,
        at: Instant,
    },
}

/// The Node.js of one host.
pub(in crate::host::plugins) struct NodeRuntime {
    /// Holds a folder for each release that is installed.
    folder: PathBuf,
    /// The program `ICEBOW_NODE` names.
    chosen: Option<PathBuf>,
    /// What to download, or `None` to run plugins on the computer's own Node.js only.
    release: Option<Release>,
    /// Whether the computer has a Node.js of its own.
    has_system: fn() -> bool,
    /// Reads the `(major, minor, patch)` version of a `node` executable.
    version_of: fn(&str) -> Option<(u32, u32, u32)>,
    fetch: watch::Sender<Fetch>,
}

impl NodeRuntime {
    pub(in crate::host::plugins) fn open(icebow_home: &Path) -> Arc<Self> {
        let stays_offline = cfg!(test) || crate::current_host_overrides().is_some_and(|o| o.no_node_download);
        let release = if stays_offline { None } else { Release::for_this_computer() };
        let chosen = std::env::var_os(NODE_ENV).filter(|named| !named.is_empty()).map(PathBuf::from);
        Self::with_version_probe(icebow_home, chosen, release, || on_path("node").is_some(), detect_node_version)
    }

    #[cfg(test)]
    fn with(
        icebow_home: &Path,
        chosen: Option<PathBuf>,
        release: Option<Release>,
        has_system: fn() -> bool,
    ) -> Arc<Self> {
        Self::with_version_probe(icebow_home, chosen, release, has_system, detect_node_version)
    }

    fn with_version_probe(
        icebow_home: &Path,
        chosen: Option<PathBuf>,
        release: Option<Release>,
        has_system: fn() -> bool,
        version_of: fn(&str) -> Option<(u32, u32, u32)>,
    ) -> Arc<Self> {
        let folder = icebow_home.join(RUNTIMES).join("node");
        Arc::new(Self { folder, chosen, release, has_system, version_of, fetch: watch::Sender::new(Fetch::Idle) })
    }

    /// `command` with the program to start in place of a plain `node`, or why there is none to
    /// start yet. Begins the download of a copy that is missing.
    #[cfg(test)]
    pub(in crate::host::plugins) fn command(self: &Arc<Self>, command: &[String]) -> Result<Vec<String>, String> {
        self.command_for(command, false, None)
    }

    /// Like [`Self::command`], additionally enforcing Node.js >= 24.5.0 (or >= 22.21.0 on v22 LTS)
    /// when `needs_env_proxy` is true (named-server plugins) so an older system `node` is refused
    /// or waited out rather than silently ignoring `NODE_USE_ENV_PROXY=1`.
    pub(in crate::host::plugins) fn command_for(
        self: &Arc<Self>,
        command: &[String],
        needs_env_proxy: bool,
        plugin_dir: Option<&Path>,
    ) -> Result<Vec<String>, String> {
        if !names_node(command) {
            if needs_env_proxy
                && let Some(program) = command.first()
                && looks_like_node_path(program)
                && !is_inside_plugin_dir(program, plugin_dir)
            {
                self.require_env_proxy_version(program, program)?;
            }
            return Ok(command.to_vec());
        }
        self.fetch_missing();
        let program = if needs_env_proxy {
            self.program_for_env_proxy()?
        } else {
            self.program().ok_or_else(|| self.why_none())?
        };
        Ok(std::iter::once(program).chain(command.iter().skip(1).cloned()).collect())
    }

    /// Whether the download under way brings what `command` is to run on.
    pub(in crate::host::plugins) fn is_coming_for(&self, command: &[String]) -> bool {
        names_node(command) && matches!(*self.fetch.borrow(), Fetch::Coming)
    }

    /// Whether `command` can start only once the download under way is done.
    #[cfg(test)]
    pub(in crate::host::plugins) fn is_awaited_by(&self, command: &[String]) -> bool {
        self.is_awaited_by_for(command, false)
    }

    pub(in crate::host::plugins) fn is_awaited_by_for(&self, command: &[String], needs_env_proxy: bool) -> bool {
        if !self.is_coming_for(command) {
            return false;
        }
        if needs_env_proxy {
            self.chosen.is_none() && self.usable_program_for_env_proxy().is_none()
        } else {
            self.program().is_none()
        }
    }

    /// Returns once no download is under way.
    pub(in crate::host::plugins) async fn settled(&self) {
        let _ = self.fetch.subscribe().wait_for(|fetch| !matches!(fetch, Fetch::Coming)).await;
    }

    fn own(&self) -> Option<PathBuf> {
        let current = self.release.as_ref().map(|release| self.folder.join(&release.version).join(PROGRAM));
        current.filter(|program| program.is_file()).or_else(|| self.before())
    }

    fn program(&self) -> Option<String> {
        if let Some(program) = self.chosen.clone().or_else(|| self.own()) {
            return Some(program.to_string_lossy().into_owned());
        }
        // The sandbox finds it again, on the `PATH` it gives the plugin.
        (self.has_system)().then(|| "node".to_owned())
    }

    fn usable_program_for_env_proxy(&self) -> Option<String> {
        if let Some(own) = self.own() {
            let s = own.to_string_lossy().into_owned();
            if (self.version_of)(&s).is_some_and(supports_env_proxy) {
                return Some(s);
            }
        }
        if (self.has_system)() && (self.version_of)("node").is_some_and(supports_env_proxy) {
            return Some("node".to_owned());
        }
        None
    }

    fn program_for_env_proxy(&self) -> Result<String, String> {
        if let Some(chosen) = &self.chosen {
            let s = chosen.to_string_lossy().into_owned();
            self.require_env_proxy_version(&s, &format!("{NODE_ENV} (`{s}`)"))?;
            return Ok(s);
        }
        if let Some(usable) = self.usable_program_for_env_proxy() {
            return Ok(usable);
        }
        if self.release.is_some() && matches!(*self.fetch.borrow(), Fetch::Coming) {
            return Err(
                "Icebow is downloading Node.js, which this plugin needs for named-server network access. Try again in a minute."
                    .to_owned(),
            );
        }
        if (self.has_system)() {
            let found = match (self.version_of)("node") {
                Some((maj, min, pat)) => format!("v{maj}.{min}.{pat}"),
                None => "too old or did not report its version".to_owned(),
            };
            let suffix = match &*self.fetch.borrow() {
                Fetch::Failed { why, .. } => format!(" Icebow's own Node.js could not be downloaded: {why}."),
                _ => String::new(),
            };
            return Err(format!(
                "This plugin lists named servers and needs Node.js 24.5 or 22.21 or later to use the proxy, but the computer's Node.js is {found}.{suffix} Update Node.js, then reload the plugin."
            ));
        }
        Err(self.why_none())
    }

    fn require_env_proxy_version(&self, program: &str, label: &str) -> Result<(), String> {
        match (self.version_of)(program) {
            Some(ver) if supports_env_proxy(ver) => Ok(()),
            Some((maj, min, pat)) => Err(format!(
                "This plugin lists named servers and needs Node.js 24.5 or 22.21 or later to use the proxy, but {label} is v{maj}.{min}.{pat}. Update Node.js, then reload the plugin."
            )),
            None => Err(format!(
                "This plugin lists named servers and needs Node.js 24.5 or 22.21 or later to use the proxy, but {label} did not report its version. Update Node.js, then reload the plugin."
            )),
        }
    }

    /// The copy an earlier Icebow installed, to go on with while its successor is downloaded.
    fn before(&self) -> Option<PathBuf> {
        let kept = std::fs::read_dir(&self.folder).ok()?.flatten();
        kept.filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
            .map(|entry| entry.path().join(PROGRAM))
            .find(|program| program.is_file())
    }

    fn fetch_missing(self: &Arc<Self>) {
        let Some(release) = &self.release else { return };
        if self.chosen.is_some() || self.folder.join(&release.version).join(PROGRAM).is_file() {
            return;
        }
        let begins = self.fetch.send_if_modified(|fetch| {
            let may = match fetch {
                Fetch::Idle => true,
                Fetch::Coming => false,
                Fetch::Failed { at, .. } => at.elapsed() >= RETRY,
            };
            if may {
                *fetch = Fetch::Coming;
            }
            may
        });
        if !begins {
            return;
        }
        let runtime = self.clone();
        tokio::spawn(async move {
            let Some(release) = &runtime.release else { return };
            let done = match release.install(&runtime.folder).await {
                Ok(()) => Fetch::Idle,
                Err(why) => {
                    crate::host_log!("could not install Node.js {} for plugins: {why:#}", release.version);
                    Fetch::Failed { why: format!("{why:#}"), at: Instant::now() }
                }
            };
            runtime.fetch.send_replace(done);
        });
    }

    fn why_none(&self) -> String {
        match &*self.fetch.borrow() {
            Fetch::Failed { why, .. } => {
                format!(
                    "This plugin runs on Node.js, which could not be downloaded: {why}. Install Node.js on this computer, or try again in a minute."
                )
            }
            _ if self.release.is_some() => {
                "Icebow is downloading Node.js, which this plugin runs on. Try again in a minute.".to_owned()
            }
            Fetch::Idle | Fetch::Coming => {
                "This plugin runs on Node.js, which is not on this computer. Install it, then reload the plugin."
                    .to_owned()
            }
        }
    }
}

/// Whether `command` starts a plain `node`, leaving which one to the host.
fn names_node(command: &[String]) -> bool {
    command.first().is_some_and(|program| {
        program == "node"
            || cfg!(windows) && (program.eq_ignore_ascii_case("node") || program.eq_ignore_ascii_case("node.exe"))
    })
}

fn looks_like_node_path(program: &str) -> bool {
    let p = Path::new(program);
    p.file_stem().and_then(|s| s.to_str()).is_some_and(|stem| stem.eq_ignore_ascii_case("node"))
}

fn is_inside_plugin_dir(program: &str, plugin_dir: Option<&Path>) -> bool {
    let Some(dir) = plugin_dir else { return false };
    let candidate = Path::new(program);
    let abs = if candidate.is_absolute() { candidate.to_path_buf() } else { dir.join(candidate) };
    match (std::fs::canonicalize(dir), std::fs::canonicalize(&abs)) {
        (Ok(base), Ok(target)) => target.starts_with(&base),
        _ => false,
    }
}

/// Parses `node --version` output (e.g. `v24.24.0\n`) into `(major, minor, patch)`.
pub(in crate::host::plugins) fn parse_node_version(stdout: &str) -> Option<(u32, u32, u32)> {
    let trimmed = stdout.trim().strip_prefix('v')?;
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    let patch: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some((major, minor, patch))
}

/// Whether a Node.js release supports `NODE_USE_ENV_PROXY=1` across `fetch`, `node:http`,
/// `node:https`, and `WebSocket` (added in v24.5.0 and backported to v22.21.0).
pub(in crate::host::plugins) fn supports_env_proxy((major, minor, _): (u32, u32, u32)) -> bool {
    major >= 25 || (major == 24 && minor >= 5) || (major == 22 && minor >= 21)
}

fn detect_node_version(program: &str) -> Option<(u32, u32, u32)> {
    type VersionCache = Mutex<HashMap<PathBuf, (u32, u32, u32)>>;
    static CACHE: OnceLock<VersionCache> = OnceLock::new();
    let resolved = if program == "node" || (cfg!(windows) && program.eq_ignore_ascii_case("node.exe")) {
        on_path("node")?
    } else {
        PathBuf::from(program)
    };
    let key = std::fs::canonicalize(&resolved).unwrap_or_else(|_| resolved.clone());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&cached) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(cached);
    }
    let mut cmd = std::process::Command::new(&resolved);
    cmd.arg("--version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let ver = cmd
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| parse_node_version(&String::from_utf8_lossy(&o.stdout)))?;
    // Cache only versions usable with `NODE_USE_ENV_PROXY` so upgrading Node.js takes effect immediately.
    if supports_env_proxy(ver) {
        cache.lock().unwrap_or_else(|e| e.into_inner()).insert(key, ver);
    }
    Some(ver)
}

#[cfg(test)]
impl NodeRuntime {
    /// One of a computer without Node.js, which downloads the release Icebow uses.
    pub(in crate::host::plugins) fn downloading(icebow_home: &Path) -> Arc<Self> {
        Self::with(icebow_home, None, Release::for_this_computer(), || false)
    }

    /// One that downloads release `version` from `archive`, a file on this computer that holds it
    /// in the folder `packed` and hashes to `sha256`.
    pub(in crate::host::plugins) fn downloading_from(
        archive: &Path,
        sha256: &str,
        icebow_home: &Path,
        version: &str,
        has_system: fn() -> bool,
    ) -> Arc<Self> {
        let at = archive.to_string_lossy().replace('\\', "/");
        let release = Release {
            version: version.to_owned(),
            packed: "packed".to_owned(),
            download: Download {
                address: format!("file://{}{at}", if at.starts_with('/') { "" } else { "/" }),
                checksum: Checksum::Sha256(sha256.to_owned()),
                local: true,
            },
        };
        Self::with(icebow_home, None, Some(release), has_system)
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    /// An empty folder, and in it an archive of a Node.js that says `says`, with its hash.
    fn scratch(name: &str, says: &str) -> (PathBuf, PathBuf, String) {
        let home = std::env::temp_dir().join(format!("icebow-node-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let program = home.join("packed").join(PROGRAM);
        std::fs::create_dir_all(program.parent().unwrap()).unwrap();
        std::fs::write(&program, says).unwrap();
        let archive = home.join("node.tar.gz");
        let tar = |args: &[&str]| std::process::Command::new("tar").current_dir(&home).args(args).status().unwrap();
        assert!(tar(&["-czf", "node.tar.gz", "packed"]).success());
        std::fs::remove_dir_all(home.join("packed")).unwrap();
        let sha256 = Sha256::digest(std::fs::read(&archive).unwrap()).iter().map(|b| format!("{b:02x}")).collect();
        (home, archive, sha256)
    }

    fn plain_node() -> Vec<String> {
        vec!["node".into(), "server.mjs".into()]
    }

    fn installed(home: &Path, version: &str) -> PathBuf {
        home.join(RUNTIMES).join("node").join(version).join(PROGRAM)
    }

    #[tokio::test]
    async fn a_plain_node_becomes_the_downloaded_copy_and_other_programs_stay() {
        let (home, archive, sha256) = scratch("fetched", "new");
        let node = NodeRuntime::downloading_from(&archive, &sha256, &home, "2.0.0", || false);
        for other in [vec!["uvx".to_owned(), "server".into()], vec!["/opt/node".into()], Vec::new()] {
            assert_eq!(node.command(&other), Ok(other.clone()));
        }
        assert!(!home.join(RUNTIMES).exists(), "nothing is downloaded for other programs");

        assert!(node.command(&plain_node()).unwrap_err().contains("is downloading Node.js"));
        assert!(node.is_awaited_by(&plain_node()));
        node.settled().await;
        let program = installed(&home, "2.0.0");
        assert_eq!(node.command(&plain_node()).unwrap(), [program.to_str().unwrap(), "server.mjs"]);
        assert!(!node.is_awaited_by(&plain_node()));
        assert_eq!(std::fs::read_to_string(&program).unwrap(), "new");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn the_copy_of_an_earlier_icebow_is_used_until_its_successor_is_there() {
        let (home, archive, sha256) = scratch("successor", "new");
        let before = installed(&home, "1.0.0");
        std::fs::create_dir_all(before.parent().unwrap()).unwrap();
        std::fs::write(&before, "old").unwrap();
        let node = NodeRuntime::downloading_from(&archive, &sha256, &home, "2.0.0", || false);
        assert_eq!(node.command(&plain_node()).unwrap()[0], before.to_str().unwrap());
        node.settled().await;
        assert_eq!(node.command(&plain_node()).unwrap()[0], installed(&home, "2.0.0").to_str().unwrap());
        assert!(!before.exists(), "the earlier copy is removed");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn the_computers_own_node_serves_while_and_after_a_download_fails() {
        let (home, archive, _) = scratch("tampered", "new");
        let wrong = "0".repeat(64);
        let node = NodeRuntime::downloading_from(&archive, &wrong, &home, "2.0.0", || true);
        assert_eq!(node.command(&plain_node()).unwrap()[0], "node");
        node.settled().await;
        assert_eq!(node.command(&plain_node()).unwrap()[0], "node");
        assert!(!home.join(RUNTIMES).join("node").join("2.0.0").exists(), "a tampered copy is not installed");

        let alone = NodeRuntime::downloading_from(&archive, &wrong, &home, "2.0.0", || false);
        let _ = alone.command(&plain_node());
        alone.settled().await;
        let why = alone.command(&plain_node()).unwrap_err();
        assert!(why.contains("could not be downloaded") && why.contains("Install Node.js"), "{why}");
        assert!(!alone.is_awaited_by(&plain_node()), "it is not tried again at once");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_chosen_node_goes_before_every_other() {
        let home = std::env::temp_dir().join("icebow-node-chosen");
        let node = NodeRuntime::with(&home, Some("/opt/node/bin/node".into()), Release::for_this_computer(), || true);
        assert_eq!(node.command(&plain_node()).unwrap()[0], "/opt/node/bin/node");
    }

    #[test]
    fn a_computer_icebow_has_no_node_for_is_told_to_install_it() {
        let node = NodeRuntime::with(&std::env::temp_dir().join("icebow-node-none"), None, None, || false);
        assert!(node.command(&plain_node()).unwrap_err().contains("Install it"));
        assert!(!node.is_awaited_by(&plain_node()));
    }

    #[test]
    fn env_proxy_version_threshold_matches_node_24_5_and_22_21() {
        assert_eq!(parse_node_version("v24.24.0\n"), Some((24, 24, 0)));
        assert_eq!(parse_node_version("v22.21.0-rc.1\r\n"), Some((22, 21, 0)));
        assert_eq!(parse_node_version("not-a-version"), None);

        assert!(!supports_env_proxy((20, 19, 0)));
        assert!(!supports_env_proxy((22, 20, 9)));
        assert!(supports_env_proxy((22, 21, 0)));
        assert!(!supports_env_proxy((23, 11, 1)));
        assert!(!supports_env_proxy((24, 4, 9)));
        assert!(supports_env_proxy((24, 5, 0)));
        assert!(supports_env_proxy((24, 24, 0)));
        assert!(supports_env_proxy((26, 15, 1)));
    }

    #[cfg(unix)]
    #[test]
    fn named_servers_refuses_explicit_node_too_old_for_env_proxy_and_accepts_new_enough() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("icebow-node-ver-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let plugin_dir = dir.join("plugin");
        std::fs::create_dir_all(&plugin_dir).unwrap();
        let make_fake_node = |subdir: &str, ver: &str| -> PathBuf {
            let folder = dir.join(subdir);
            std::fs::create_dir_all(&folder).unwrap();
            let p = folder.join("node");
            std::fs::write(&p, format!("#!/bin/sh\necho '{ver}'\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        let old_node = make_fake_node("old-bin", "v20.18.0");
        let new_node = make_fake_node("new-bin", "v24.5.0");

        let runtime_old = NodeRuntime::with(&dir, Some(old_node.clone()), None, || false);
        let err = runtime_old.command_for(&plain_node(), true, Some(&plugin_dir)).unwrap_err();
        assert!(err.contains("24.5") && err.contains("22.21") && err.contains("v20.18.0"), "{err}");

        // Without named servers, the old override is still allowed by command_for.
        assert!(runtime_old.command_for(&plain_node(), false, Some(&plugin_dir)).is_ok());

        // Explicit command path pointing at an old node binary outside plugin_dir is also refused for named servers.
        let explicit_old = vec![old_node.to_string_lossy().into_owned(), "server.mjs".into()];
        let err_explicit = runtime_old.command_for(&explicit_old, true, Some(&plugin_dir)).unwrap_err();
        assert!(err_explicit.contains("24.5") && err_explicit.contains("v20.18.0"), "{err_explicit}");

        // A node >= 24.5.0 succeeds for named servers.
        let runtime_new = NodeRuntime::with(&dir, Some(new_node.clone()), None, || false);
        assert_eq!(
            runtime_new.command_for(&plain_node(), true, Some(&plugin_dir)).unwrap()[0],
            new_node.to_string_lossy()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
