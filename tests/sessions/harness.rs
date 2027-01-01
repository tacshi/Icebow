//! Isolated headless integration test harness for `tests/sessions`.
//!
//! Every [`Bench`] runs against its own temporary `home` and `downloads` directories via
//! [`icebow::StartOptions`] and [`icebowd::HostOverrides`], so all integration tests execute in
//! parallel without mutating process-wide environment variables or global proxy/locale statics.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use icebowd::{Config, HostOverrides, Running};
use nsh_engine::{EngineConfig, Points, Size};

pub(crate) const GONE: Duration = Duration::from_secs(3);
pub(crate) const WAIT: Duration = Duration::from_secs(20);

pub(crate) const PHONE: f32 = 390.0;
pub(crate) const COLUMN: f32 = 700.0;
pub(crate) const PANES: f32 = 1100.0;

pub(crate) const ON_MAIN: &str = "label:Branch: main, in the folder itself";
pub(crate) const NEW_FROM_MAIN: &str = "label:Branch: a new one from main, in a folder of its own";
pub(crate) const LINE: &str = "label:Say what you want";
pub(crate) const PLUS: &str = "label:/^Attach$/";
pub(crate) const STOP: &str = "label:/^Stop$/";
pub(crate) const LIVE: &str = "id:live-work";
pub(crate) const FOLDED: &str = "text:/^Worked for /";
pub(crate) const SETTLE: &str = "id:inbox >> label:Settle";
pub(crate) const WORKING: &str = "id:inbox >> text:/^Working$/";
pub(crate) const DONE: &str = "id:done-choosing";
pub(crate) const CLOSE_SETTINGS: &str = "id:close-settings";
pub(crate) const RESULTS: &str = "id:open-results";

static NEXT_BENCH: AtomicU64 = AtomicU64::new(1);

/// Wraps [`nsh_testing::Headless`] with a 20s default `wait_for` timeout so git/worktree-heavy
/// flows don't time out prematurely on slower Windows subprocess launches.
pub(crate) struct Headless(pub(crate) nsh_testing::Headless);

impl Headless {
    pub(crate) fn start(config: EngineConfig) -> std::io::Result<Self> {
        nsh_testing::Headless::start(config).map(Self)
    }

    #[track_caller]
    pub(crate) fn wait_for(&mut self, selector: &str) -> Result<(), String> {
        placed(self.0.wait_for_within(selector, WAIT))
    }

    #[track_caller]
    pub(crate) fn wait_for_gone(&mut self, selector: &str, within: Duration) -> Result<(), String> {
        placed(self.0.wait_for_gone(selector, within))
    }

    #[track_caller]
    pub(crate) fn press(&mut self, selector: &str) -> Result<(), String> {
        placed(self.0.press(selector))
    }
}

/// Adds the line of the step that failed: a test often takes the same one more than once.
#[track_caller]
fn placed(step: Result<(), String>) -> Result<(), String> {
    let at = std::panic::Location::caller();
    step.map_err(|why| format!("{at}: {why}"))
}

impl std::ops::Deref for Headless {
    type Target = nsh_testing::Headless;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Headless {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

pub(crate) struct Bench {
    pub(crate) home: PathBuf,
    daemon: icebow::LocalDaemon,
    overrides: HostOverrides,
}

impl Drop for Bench {
    fn drop(&mut self) {
        icebowd::clear_host_overrides(&self.home);
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

impl Bench {
    /// Starts an isolated test bench that runs safely in parallel with all other tests.
    pub(crate) fn new(name: &str) -> Self {
        let seq = NEXT_BENCH.fetch_add(1, Ordering::Relaxed);
        let home = std::env::temp_dir().join(format!("mf-{name}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("prefs"), "local_host=on\nwelcomed=role,agents,history,permissions,phone\n").unwrap();

        let mut overrides = HostOverrides::new();
        overrides.isolate_process_proxy = true;
        overrides.no_node_download = true;
        overrides.gh = Some(home.join("no-such-gh"));
        icebowd::set_host_overrides(&home, overrides.clone());

        Self { home, daemon: icebow::LocalDaemon::Disabled, overrides }
    }

    pub(crate) fn downloads_dir(&self) -> PathBuf {
        self.home.join("downloads")
    }

    pub(crate) fn use_daemon(&mut self, daemon: icebow::LocalDaemon) {
        self.daemon = daemon;
    }

    pub(crate) fn use_fake_gh(&mut self) {
        self.overrides.gh = Some(built("examples/fake_gh"));
        icebowd::set_host_overrides(&self.home, self.overrides.clone());
    }

    pub(crate) fn use_fake_ci(&mut self, outcome: &str) {
        self.overrides.fake_ci = Some(outcome.to_owned());
        icebowd::set_host_overrides(&self.home, self.overrides.clone());
    }

    pub(crate) fn use_agent_history(&mut self, apps: &Path) {
        self.overrides.agent_history = Some(apps.to_path_buf());
        icebowd::set_host_overrides(&self.home, self.overrides.clone());
    }

    pub(crate) fn use_adb_port(&mut self, port: u16) {
        self.overrides.adb_server_port = Some(port);
        icebowd::set_host_overrides(&self.home, self.overrides.clone());
    }

    pub(crate) fn root(&self) -> nsh_engine::Root {
        let options = icebow::StartOptions::new()
            .with_home(&self.home)
            .with_daemon(self.daemon.clone())
            .with_downloads(self.downloads_dir());
        icebow::app_root(options).links_json(include_str!("../../nsh.json"))
    }

    pub(crate) fn host(&self, pace_ms: u64) -> Running {
        icebowd::start(Config {
            home: self.home.clone(),
            pace: Duration::from_millis(pace_ms),
            agent: None,
            agents: Vec::new(),
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: Some(icebow_link::Relays::Off),
        })
        .unwrap()
    }

    /// Adds `code/<name>` as another device would, and waits for the host's answer: a device that
    /// hangs up as soon as it has asked can be gone before the host reads what it asked.
    pub(crate) fn project(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        let path = folder.to_string_lossy().into_owned();
        let added = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            icebow_client::ask_once(&self.home, icebow_proto::Call::AddProject { path: path.clone() }).is_ok()
        });
        assert!(added, "the host never added {name}");
    }

    pub(crate) fn repository(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "--quiet"]);
        git(&folder, &["config", "user.name", "Ada"]);
        git(&folder, &["config", "user.email", "ada@example.com"]);
        git(&folder, &["config", "commit.gpgsign", "false"]);
        std::fs::write(folder.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
        git(&folder, &["add", "--all"]);
        git(&folder, &["commit", "--quiet", "-m", "first"]);
        self.project(name);
    }

    pub(crate) fn pushed_repository(&self, name: &str) {
        let remote = self.home.join(format!("{name}.git"));
        git(&self.home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        self.repository(name);
        let folder = self.home.join("code").join(name);
        git(&folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&folder, &["push", "--quiet", "-u", "origin", "main"]);
    }

    pub(crate) fn host_with_agent(&self) -> Running {
        let agent = Some(vec![built("examples/scripted_agent").to_string_lossy().into_owned()]);
        std::fs::create_dir_all(&self.home).unwrap();
        let command = if cfg!(windows) {
            let script = self.home.join("editor.cmd");
            let lines = [
                "@echo off",
                "set \"kept=%~dp0opened.txt\"",
                ":next",
                "if \"%~1\"==\"\" exit /b 0",
                ">>\"%kept%\" echo(%~1",
                "shift",
                "goto next",
            ];
            std::fs::write(&script, lines.join("\r\n") + "\r\n").unwrap();
            vec![script.to_string_lossy().into_owned()]
        } else {
            let script = self.home.join("editor.sh");
            std::fs::write(&script, "printf '%s\\n' \"$@\" >> \"$(dirname \"$0\")/opened.txt\"\n").unwrap();
            vec!["/bin/sh".into(), script.to_string_lossy().into_owned()]
        };
        let quill =
            icebowd::Editor { id: "quill".into(), name: "Quill".into(), command, at_line: Some("--goto".into()) };
        icebowd::start(Config {
            home: self.home.clone(),
            pace: Duration::ZERO,
            agent,
            agents: Vec::new(),
            editors: vec![quill],
            tool: None,
            link: false,
            relays: Some(icebow_link::Relays::Off),
        })
        .unwrap()
    }

    /// A host whose one agent can also be asked beside a session.
    pub(crate) fn host_to_ask_beside(&self) -> Running {
        icebowd::start(Config {
            home: self.home.clone(),
            pace: Duration::ZERO,
            agent: None,
            agents: vec![icebowd::KnownAgent {
                id: "agy".into(),
                name: "agy".into(),
                command: vec![built("examples/scripted_agent").to_string_lossy().into_owned()],
                found: true,
                listed: None,
            }],
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: Some(icebow_link::Relays::Off),
        })
        .unwrap()
    }

    pub(crate) fn app(&self, width: f32) -> Headless {
        Headless::start(EngineConfig {
            viewport: Size::new(Points(width), Points(800.0)),
            ..EngineConfig::new(self.root())
        })
        .unwrap()
    }

    pub(crate) fn mac(&self, width: f32) -> Headless {
        self.on(nsh_core::platform::Os::MacOs, width)
    }

    pub(crate) fn touch(&self, width: f32) -> Headless {
        self.on(nsh_core::platform::Os::Ios, width)
    }

    pub(crate) fn on(&self, os: nsh_core::platform::Os, width: f32) -> Headless {
        let mut config = EngineConfig::new(self.root());
        config.viewport = Size::new(Points(width), Points(800.0));
        config.environment.os = os;
        Headless::start(config).unwrap()
    }

    /// Waits for at least `n` sessions (`1`-indexed) to exist on this host and returns the `n`-th
    /// session's ID in creation order.
    pub(crate) fn session_id(&self, n: usize) -> icebow_proto::SessionId {
        let deadline = std::time::Instant::now() + WAIT;
        let host = icebow_client::Host::Here(self.home.clone());
        loop {
            if let Ok(mut list) = icebow_client::list_sessions(&host, true)
                && list.len() >= n
            {
                list.sort_by_key(|s| (s.created_ms, s.id.0.clone()));
                return list[n - 1].id.clone();
            }
            assert!(std::time::Instant::now() < deadline, "session #{n} never appeared in {}", self.home.display());
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Waits for a session whose title matches `title` and returns its ID.
    pub(crate) fn session_id_by_title(&self, title: &str) -> icebow_proto::SessionId {
        let deadline = std::time::Instant::now() + WAIT;
        let host = icebow_client::Host::Here(self.home.clone());
        loop {
            if let Ok(list) = icebow_client::list_sessions(&host, true)
                && let Some(found) = list.into_iter().find(|s| s.title == title)
            {
                return found.id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "session titled {title:?} never appeared in {}",
                self.home.display()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

pub(crate) fn git(folder: &Path, args: &[&str]) -> String {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().to_owned()
}

/// Says the next session's work goes in the folder itself, on main.
pub(crate) fn on_main(app: &mut Headless) -> Result<(), String> {
    app.press("label:/^Branch: /")?;
    app.wait_for("label:Here, on main")?;
    app.press("label:Here, on main")?;
    app.wait_for(ON_MAIN)
}

/// On a phone or a tablet, where to work is chosen on a sheet, closed when done.
pub(crate) fn done_choosing(app: &mut Headless) -> Result<(), String> {
    app.press(DONE)?;
    app.wait_for_gone(DONE, GONE)
}

/// Back from a part of Settings to its first page, and Settings closed.
pub(crate) fn close_settings(app: &mut Headless) -> Result<(), String> {
    if app.screen().count(CLOSE_SETTINGS)? == 0 {
        app.back()?;
    }
    app.press(CLOSE_SETTINGS)?;
    app.wait_for_gone(CLOSE_SETTINGS, GONE)
}

/// Opens the composer on a narrow touch screen, where it sits behind the bottom-right button while
/// the list shows; on wider or desktop screens the Line is already there.
pub(crate) fn compose(app: &mut Headless) -> Result<(), String> {
    if app.screen().count(LINE)? == 0 {
        app.wait_for("id:new-session")?;
        app.press("id:new-session")?;
        app.wait_for(LINE)?;
    }
    Ok(())
}

pub(crate) fn say(app: &mut Headless, words: &str) -> Result<(), String> {
    compose(app)?;
    app.type_text(LINE, words)?;
    app.press("label:Send")
}

/// Opens the list of what the open session made, runs and was given, from its button at the top
/// right.
pub(crate) fn results(app: &mut Headless) -> Result<(), String> {
    app.wait_for(RESULTS)?;
    app.press(RESULTS)?;
    app.wait_for("id:results")
}

/// An Android emulator served by `examples/fake_adb` on a random loopback TCP port, wired into
/// `bench` via [`Bench::use_adb_port`] without mutating process-wide environment variables.
pub(crate) struct Emulator {
    serving: std::process::Child,
    told: PathBuf,
}

impl Emulator {
    pub(crate) fn start(bench: &mut Bench) -> Self {
        let told = bench.home.join("emulator-was-told");
        let mut serving = std::process::Command::new(built("examples/fake_adb"))
            .arg("0")
            .arg(&told)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (mut port, said) = (String::new(), serving.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut std::io::BufReader::new(said), &mut port).unwrap();
        bench.use_adb_port(port.trim().parse().expect("fake_adb prints a TCP port"));
        Self { serving, told }
    }

    /// Whether one of its shell's commands so far has `words`.
    pub(crate) fn was_told(&self, words: &str) -> bool {
        std::fs::read_to_string(&self.told).is_ok_and(|told| told.contains(words))
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        let _ = self.serving.kill();
        let _ = self.serving.wait();
    }
}

pub(crate) fn built(name: &str) -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    // This checkout's own build first: with a build folder shared between checkouts, the one
    // beside the tests may be another checkout's.
    let own = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug").join(&name);
    let found =
        std::iter::once(own).chain(tests.ancestors().map(|above| above.join(&name))).find(|program| program.is_file());
    found.unwrap_or_else(|| panic!("{name} is built: cargo build --workspace --examples"))
}

pub(crate) struct Started(PathBuf);

impl Started {
    pub(crate) fn expected_path(bench: &Bench) -> PathBuf {
        bench.home.join(if cfg!(windows) { "host.cmd" } else { "host.sh" })
    }

    pub(crate) fn write(bench: &Bench) -> (Self, PathBuf) {
        std::fs::create_dir_all(&bench.home).unwrap();
        let process = bench.home.join("host.pid");
        let (icebowd, agent, written) = (built("icebowd"), built("examples/scripted_agent"), process.display());
        let script = Self::expected_path(bench);
        #[cfg(unix)]
        {
            let runs = format!(
                "#!/bin/sh\ntold=$(ICEBOW_RELAY=off ICEBOW_AGENT='{}' '{}' \"$@\") || exit $?\n\
                 echo \"$told\" | sed -n 's/.*(process \\([0-9]*\\)).*/\\1/p' > '{written}'\necho \"$told\"\n",
                agent.display(),
                icebowd.display(),
            );
            std::fs::write(&script, runs).unwrap();
            std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            let runs = [
                "@echo off".to_owned(),
                "set \"ICEBOW_RELAY=off\"".to_owned(),
                format!("set \"ICEBOW_AGENT={}\"", agent.display()),
                format!("\"{}\" %* > \"%~dp0host.told\"", icebowd.display()),
                "if errorlevel 1 exit /b 1".to_owned(),
                "set /p told=<\"%~dp0host.told\"".to_owned(),
                "set \"process=%told:*(process =%\"".to_owned(),
                "if \"%process%\"==\"%told%\" goto said".to_owned(),
                format!(">\"{written}\" echo %process:).=%"),
                ":said".to_owned(),
                "echo %told%".to_owned(),
            ];
            std::fs::write(&script, runs.join("\r\n") + "\r\n").unwrap();
        }
        (Self(process), script)
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Ok(process) = std::fs::read_to_string(&self.0) {
            let ends: &[&str] = if cfg!(windows) { &["taskkill", "/F", "/T", "/PID"] } else { &["kill", "-TERM"] };
            let quiet = std::process::Stdio::null;
            let _ = std::process::Command::new(ends[0])
                .args(&ends[1..])
                .arg(process.trim())
                .stdout(quiet())
                .stderr(quiet())
                .status();
        }
    }
}
