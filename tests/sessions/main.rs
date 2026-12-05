use std::{
    path::PathBuf,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use gannetd::{Config, Program, Running};
use nsh_engine::{Bounds, EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

mod accessible;
mod asking;
mod background;
mod github;
mod glance;
mod pairing;
mod pictures;
mod pointing;
mod projects;
mod push;
mod settings;
mod settling;
mod simulator;
mod terminal;
mod welcome;

const GONE: Duration = Duration::from_secs(3);
const HERE: &str = if cfg!(target_os = "macos") {
    "This Mac"
} else if cfg!(windows) {
    "This PC"
} else {
    "This computer"
};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Bench {
    home: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Drop for Bench {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

impl Bench {
    fn new(name: &str) -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let home = std::env::temp_dir().join(format!("mf-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("prefs"), "welcomed=role,agents,history,permissions,phone\n").unwrap();
        unsafe { std::env::set_var("GANNET_HOME", &home) };
        unsafe { std::env::set_var("GANNET_DAEMON", home.join("no-such-program")) };
        Self { home, _turn: turn }
    }

    fn host(&self, pace_ms: u64) -> Running {
        gannetd::start(Config {
            home: self.home.clone(),
            pace: Duration::from_millis(pace_ms),
            agent: None,
            agents: Vec::new(),
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: Some(gannet_link::Relays::Off),
        })
        .unwrap()
    }

    /// Adds `code/<name>` as another device would, and waits for the host's answer: a device that
    /// hangs up as soon as it has asked can be gone before the host reads what it asked.
    fn project(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        let path = folder.to_string_lossy().into_owned();
        let added = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            gannet_client::ask_once(&self.home, gannet_proto::Call::AddProject { path: path.clone() }).is_ok()
        });
        assert!(added, "the host never added {name}");
    }

    fn repository(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        git(&folder, &["init", "--quiet"]);
        std::fs::write(folder.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
        git(&folder, &["add", "--all"]);
        git(&folder, &["commit", "--quiet", "-m", "first"]);
        self.project(name);
    }

    fn pushed_repository(&self, name: &str) {
        let remote = self.home.join(format!("{name}.git"));
        git(&self.home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
        self.repository(name);
        let folder = self.home.join("code").join(name);
        git(&folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&folder, &["push", "--quiet", "-u", "origin", "main"]);
    }

    fn host_with_agent(&self) -> Running {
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
            gannetd::Editor { id: "quill".into(), name: "Quill".into(), command, at_line: Some("--goto".into()) };
        gannetd::start(Config {
            home: self.home.clone(),
            pace: Duration::ZERO,
            agent,
            agents: Vec::new(),
            editors: vec![quill],
            tool: None,
            link: false,
            relays: Some(gannet_link::Relays::Off),
        })
        .unwrap()
    }

    fn app(&self, width: f32) -> Headless {
        Headless::start(EngineConfig {
            viewport: Size::new(Points(width), Points(800.0)),
            ..EngineConfig::new(Root::of::<gannet::App>().links_json(include_str!("../../nsh.json")))
        })
        .unwrap()
    }

    fn mac(&self, width: f32) -> Headless {
        self.on(nsh_core::platform::Os::MacOs, width)
    }

    fn touch(&self, width: f32) -> Headless {
        self.on(nsh_core::platform::Os::Ios, width)
    }

    fn on(&self, os: nsh_core::platform::Os, width: f32) -> Headless {
        let mut config = EngineConfig::new(Root::of::<gannet::App>().links_json(include_str!("../../nsh.json")));
        config.viewport = Size::new(Points(width), Points(800.0));
        config.environment.os = os;
        Headless::start(config).unwrap()
    }
}

fn git(folder: &std::path::Path, args: &[&str]) -> String {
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

const ON_MAIN: &str = "label:Branch: main, in the folder itself";
const NEW_FROM_MAIN: &str = "label:Branch: a new one from main, in a folder of its own";

/// Says the next session’s work goes in the folder itself, on main.
fn on_main(app: &mut Headless) -> Result<(), String> {
    app.press("label:/^Branch: /")?;
    app.wait_for("label:Here, on main")?;
    app.press("label:Here, on main")?;
    app.wait_for(ON_MAIN)
}

const PHONE: f32 = 390.0;
const COLUMN: f32 = 700.0;
const PANES: f32 = 1100.0;

const LINE: &str = "label:Say what you want";

const PLUS: &str = "label:/^Attach$/";

const STOP: &str = "label:/^Stop$/";

const LIVE: &str = "id:live-work";

const FOLDED: &str = "text:/^Worked for /";

const SETTLE: &str = "id:inbox >> label:Settle";

const WORKING: &str = "id:inbox >> text:/^Working$/";

/// On a phone or a tablet, where to work is chosen on a sheet, closed when done.
fn done_choosing(app: &mut Headless) -> Result<(), String> {
    app.press(DONE)?;
    app.wait_for_gone(DONE, GONE)
}

const DONE: &str = "id:done-choosing";

/// Settings on a phone or a tablet is a sheet, closed from its first page.
const CLOSE_SETTINGS: &str = "id:close-settings";

/// Back from a part of Settings to its first page, and Settings closed.
fn close_settings(app: &mut Headless) -> Result<(), String> {
    if app.screen().count(CLOSE_SETTINGS)? == 0 {
        app.back()?;
    }
    app.press(CLOSE_SETTINGS)?;
    app.wait_for_gone(CLOSE_SETTINGS, GONE)
}

/// Opens the composer on a narrow touch screen, where it sits behind the bottom-right button while
/// the list shows; on wider or desktop screens the Line is already there.
fn compose(app: &mut Headless) -> Result<(), String> {
    if app.screen().count(LINE)? == 0 {
        app.wait_for("id:new-session")?;
        app.press("id:new-session")?;
        app.wait_for(LINE)?;
    }
    Ok(())
}

fn say(app: &mut Headless, words: &str) -> Result<(), String> {
    compose(app)?;
    app.type_text(LINE, words)?;
    app.press("label:Send")
}

const RESULTS: &str = "id:open-results";

/// Opens the list of what the open session made, runs and was given, from its button at the top
/// right.
fn results(app: &mut Headless) -> Result<(), String> {
    app.wait_for(RESULTS)?;
    app.press(RESULTS)?;
    app.wait_for("id:results")
}

struct Told(Vec<&'static str>);

impl Told {
    fn that(words: &[(&'static str, &std::ffi::OsStr)]) -> Self {
        for (name, value) in words {
            unsafe { std::env::set_var(name, value) };
        }
        Self(words.iter().map(|(name, _)| *name).collect())
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        for name in &self.0 {
            unsafe { std::env::remove_var(name) };
        }
    }
}

/// An Android emulator for a host started after it to find, as `examples/fake_adb` serves one, until
/// it is dropped.
struct Emulator {
    serving: std::process::Child,
    _told: Told,
}

impl Emulator {
    fn start() -> Self {
        let mut serving = std::process::Command::new(built("examples/fake_adb"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (mut port, said) = (String::new(), serving.stdout.take().unwrap());
        std::io::BufRead::read_line(&mut std::io::BufReader::new(said), &mut port).unwrap();
        let _told = Told::that(&[("ANDROID_ADB_SERVER_PORT", std::ffi::OsStr::new(port.trim()))]);
        Self { serving, _told }
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        let _ = self.serving.kill();
        let _ = self.serving.wait();
    }
}

fn built(name: &str) -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    // This checkout's own build first: with a build folder shared between checkouts, the one
    // beside the tests may be another checkout's.
    let own = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug").join(&name);
    let found =
        std::iter::once(own).chain(tests.ancestors().map(|above| above.join(&name))).find(|program| program.is_file());
    found.unwrap_or_else(|| panic!("{name} is built: cargo build --workspace --examples"))
}

struct Started(PathBuf);

impl Started {
    fn program(bench: &Bench) -> (Self, PathBuf, Told) {
        std::fs::create_dir_all(&bench.home).unwrap();
        let process = bench.home.join("host.pid");
        let (gannetd, written) = (built("gannetd"), process.display());
        #[cfg(unix)]
        let script = {
            let script = bench.home.join("host.sh");
            let runs = format!(
                "#!/bin/sh\ntold=$('{}' \"$@\") || exit $?\n\
                 echo \"$told\" | sed -n 's/.*(process \\([0-9]*\\)).*/\\1/p' > '{written}'\necho \"$told\"\n",
                gannetd.display(),
            );
            std::fs::write(&script, runs).unwrap();
            std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            script
        };
        #[cfg(windows)]
        let script = {
            let script = bench.home.join("host.cmd");
            let runs = [
                "@echo off".to_owned(),
                format!("\"{}\" %* > \"%~dp0host.told\"", gannetd.display()),
                "if errorlevel 1 exit /b 1".to_owned(),
                "set /p told=<\"%~dp0host.told\"".to_owned(),
                "set \"process=%told:*(process =%\"".to_owned(),
                "if \"%process%\"==\"%told%\" goto said".to_owned(),
                format!(">\"{written}\" echo %process:).=%"),
                ":said".to_owned(),
                "echo %told%".to_owned(),
            ];
            std::fs::write(&script, runs.join("\r\n") + "\r\n").unwrap();
            script
        };
        let agent = built("examples/scripted_agent");
        let told = Told::that(&[("GANNET_RELAY", "off".as_ref()), ("GANNET_AGENT", agent.as_os_str())]);
        (Self(process), script, told)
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

#[test]
fn the_host_is_started_with_nothing_pressed_when_there_is_none() -> Result<(), String> {
    let bench = Bench::new("start");
    let (_started, program, _told) = Started::program(&bench);
    let _given = Told::that(&[("GANNET_DAEMON", program.as_os_str())]);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    app.wait_for_gone("Starting…", GONE)?;
    assert_eq!(app.screen().count("gannetd serve")?, 0);
    assert_eq!(app.screen().count("text:/^Try again$/")?, 0);
    Ok(())
}

#[test]
fn a_host_that_did_not_start_says_why_and_is_started_again_at_a_press() -> Result<(), String> {
    let bench = Bench::new("again");
    let mut app = bench.mac(COLUMN);
    app.wait_for("Gannet’s host did not start")?;
    app.wait_for("text:/^Gannet could not find its host/")?;
    app.wait_for("Not running")?;
    let (_started, program, _told) = Started::program(&bench);
    let _given = Told::that(&[("GANNET_DAEMON", program.as_os_str())]);
    app.press("text:/^Try again$/")?;
    app.wait_for("Nothing here yet")?;
    app.wait_for_gone("Not running", GONE)?;
    Ok(())
}

#[test]
fn with_no_host_the_screen_says_so_and_finds_one_when_it_starts() -> Result<(), String> {
    let bench = Bench::new("none");
    let mut app = bench.mac(COLUMN);
    app.wait_for("Gannet’s host did not start")?;
    app.wait_for("Not running")?;
    app.type_text(LINE, "Tidy the changelog")?;
    assert!(!app.screen().enabled("label:Send")?);
    let _host = bench.host(20);
    app.wait_for("Nothing here yet")?;
    app.wait_for_gone("Not running", GONE)?;
    assert!(app.screen().enabled("label:Send")?);
    app.press("label:Send")?;
    app.wait_for("Tidy the changelog")?;
    Ok(())
}

#[test]
fn what_is_said_becomes_a_session_that_runs_to_its_last_sentence() -> Result<(), String> {
    let bench = Bench::new("run");
    let _host = bench.host(400);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the changelog")?;
    app.wait_for("Tidy the changelog")?;
    app.wait_for("No folder")?;
    app.wait_for("Reading what you asked >> nth=0")?;
    app.wait_for("Finding none connected yet >> nth=0")?;
    app.wait_for("text:/^Nothing was done: no agent is connected/")?;
    app.wait_for(FOLDED)?;
    app.wait_for_gone(STOP, GONE)?;
    app.wait_for("text:/^\u{200b}?Say more/")?;
    Ok(())
}

#[test]
fn stop_ends_a_running_session() -> Result<(), String> {
    let bench = Bench::new("stop");
    let _host = bench.host(3000);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Something long")?;
    app.wait_for(LIVE)?;
    app.wait_for("text:Working…")?;
    app.press(STOP)?;
    app.wait_for("Stopped by you.")?;
    app.wait_for_gone(STOP, GONE)?;
    app.back()?;
    app.wait_for("text:/^Done$/")?;
    Ok(())
}

#[test]
fn an_earlier_session_is_a_row_that_opens_in_the_lists_place() -> Result<(), String> {
    let bench = Bench::new("earlier");
    let _host = bench.host(5);
    {
        let mut first = bench.app(COLUMN);
        first.wait_for("Nothing here yet")?;
        say(&mut first, "Asked before this window opened")?;
        first.wait_for("text:/^Nothing was done/")?;
    }
    let mut app = bench.app(COLUMN);
    app.wait_for("Asked before this window opened")?;
    assert_eq!(app.screen().count("Reading what you asked")?, 0);
    app.press("id:feed >> Asked before this window opened")?;
    app.wait_for(FOLDED)?;
    assert_eq!(app.screen().count("Reading what you asked")?, 0);
    app.press(FOLDED)?;
    app.wait_for("Reading what you asked")?;
    app.wait_for("Finding none connected yet")?;
    assert_eq!(app.screen().count("text:/^Done$/")?, 0, "the session covers the list");
    app.back()?;
    app.wait_for_gone("Reading what you asked", GONE)?;
    app.wait_for("text:/^Done$/")?;
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0, "a session looked at stays done until its work lands");
    Ok(())
}

#[test]
fn when_the_host_goes_its_sessions_stay_and_the_line_waits() -> Result<(), String> {
    let bench = Bench::new("gone");
    let host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Before the host stopped")?;
    app.wait_for("text:/^Nothing was done/")?;
    drop(host);
    app.wait_for("text:/^(Disconnected|Not running)$/")?;
    app.wait_for("Before the host stopped")?;
    app.type_text(LINE, "Said while it was away")?;
    assert!(!app.screen().enabled("label:Send")?);
    let _host = bench.host(5);
    app.wait_for_gone("text:/^(Disconnected|Not running)$/", GONE)?;
    app.wait_until("Send to be ready", GONE, |screen| screen.enabled("label:Send").unwrap_or(false))?;
    app.wait_for("Before the host stopped")?;
    Ok(())
}

#[test]
fn a_narrow_window_sends_and_does_not_offer_to_talk() -> Result<(), String> {
    let bench = Bench::new("narrow");
    let _host = bench.host(5);
    let mut app = bench.app(390.0);
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    app.wait_for("label:Send")?;
    assert_eq!(app.screen().count("label:Talk")?, 0);
    say(&mut app, "From a narrow window")?;
    app.wait_for("text:/^Nothing was done/")?;
    Ok(())
}

#[test]
fn on_a_phone_the_composer_sits_at_the_bottom_right_as_a_button() -> Result<(), String> {
    let bench = Bench::new("phone-compose");
    let _host = bench.host(5);
    let mut phone = bench.touch(PHONE);
    phone.wait_for("Nothing here yet")?;
    phone.wait_for("id:new-session")?;
    assert_eq!(phone.screen().count(LINE)?, 0, "the composer stays behind the bottom-right button on the list");
    let settings = phone.screen().layout("id:open-settings")?.ok_or("Settings button not laid out")?.bounds;
    let new_btn = phone.screen().layout("id:new-session")?.ok_or("New session button not laid out")?.bounds;
    assert!(new_btn.origin.x.0 > settings.origin.x.0, "New session sits on the trailing side beside the capsule");
    assert!(new_btn.origin.x.0 + new_btn.size.width.0 > PHONE - 40.0, "New session sits at the bottom-right");
    assert!(new_btn.origin.y.0 > 600.0, "New session sits at the bottom of the screen");
    phone.press("id:new-session")?;
    phone.wait_for(LINE)?;
    assert_eq!(phone.screen().count("id:open-settings")?, 0, "the bottom dock hides while composing");
    phone.back()?;
    phone.wait_for_gone(LINE, GONE)?;
    phone.wait_for("id:new-session")?;
    phone.press("text:What can you do for me here?")?;
    phone.wait_for(LINE)?;
    phone.press("label:Send")?;
    phone.wait_for("text:/^Nothing was done/")?;
    phone.wait_for(LINE)?;
    phone.back()?;
    phone.wait_for("text:/^Done$/")?;
    phone.wait_for_gone(LINE, GONE)?;
    phone.wait_for("id:new-session")?;
    assert_eq!(phone.screen().count("id:quota-strip")?, 0, "the quota strip does not sit above the phone list");
    Ok(())
}

#[test]
fn a_sessions_bar_starts_a_new_one_and_back_goes_to_the_list() -> Result<(), String> {
    let bench = Bench::new("bar");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for("text:/^\u{200b}?Say more/")?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Gannet heard: “The second thing”/")?;
    app.back()?;
    app.wait_for("text:/^Done$/")?;
    assert_eq!(app.screen().count(LINE)?, 0);
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0);
    assert_eq!(app.screen().count("The first thing")?, 1);
    Ok(())
}

#[test]
fn saying_more_continues_the_open_session() -> Result<(), String> {
    let bench = Bench::new("more");
    let _host = bench.host(1200);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    app.wait_for(LIVE)?;
    app.wait_for(STOP)?;
    say(&mut app, "Shorter, please")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.wait_for_gone("text:/^Next, once this turn ends$/", Duration::from_secs(10))?;
    app.wait_for("text:/Gannet heard: “Shorter, please”/")?;
    app.wait_for("text:/Gannet heard: “Draft the notes”/")?;
    assert_eq!(app.screen().count("Shorter, please")?, 1);
    assert_eq!(app.screen().count("Draft the notes")?, 1);
    assert_eq!(app.screen().count(FOLDED)?, 2, "each turn keeps its work, folded");
    Ok(())
}

#[test]
fn a_wide_window_has_the_inbox_beside_the_open_session() -> Result<(), String> {
    let bench = Bench::new("panes");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    assert_eq!(app.screen().count("The first thing")?, 3, "the inbox, the session bar, and the turn");
    app.wait_for("id:inbox >> text:/^Done$/")?;
    assert_eq!(app.screen().count(BACK)?, 0, "going back and forward is a computer's");
    app.wait_for("label:Settings")?;
    app.press("label:Hide the list of sessions")?;
    app.wait_for("label:Show the list of sessions")?;
    app.wait_for_gone("id:inbox", GONE)?;
    app.wait_for("label:Settings")?;
    app.wait_for("label:New session")?;
    app.press("label:Show the list of sessions")?;
    app.wait_for("label:Hide the list of sessions")?;
    app.wait_for("label:Settings")?;
    app.press("label:New session")?;
    app.wait_for("Say what you want")?;
    app.wait_for("text:/^Done$/")?;
    assert_eq!(app.screen().count("The first thing")?, 1, "the inbox alone lists it");
    app.press("id:inbox >> The first thing")?;
    app.wait_for(FOLDED)?;
    assert_eq!(app.screen().count("The first thing")?, 3);
    Ok(())
}

const SEARCH: &str = "label:Search sessions";
const SEARCHED: &str = "id:search";

#[test]
fn search_narrows_the_list_to_the_sessions_with_every_word_typed_until_it_is_stopped() -> Result<(), String> {
    let bench = Bench::new("search");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for(SEARCHED)?;
    assert_eq!(app.screen().count("id:search-sessions")?, 0, "the search field is always at the top, no button below");
    assert_eq!(app.screen().count("label:Stop searching")?, 0, "nothing typed, nothing to clear");
    say(&mut app, "Check the tide table")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("label:New session")?;
    say(&mut app, "Plan the harbour walk")?;
    app.wait_for("text:/Gannet heard: “Plan the harbour walk”/")?;
    app.type_text(SEARCHED, "TIDE")?;
    app.wait_for("id:inbox >> text:/^Found$/")?;
    app.wait_for("id:inbox >> Check the tide table")?;
    app.wait_for_gone("id:inbox >> Plan the harbour walk", GONE)?;
    app.type_text(SEARCHED, " harbour")?;
    app.wait_for("No session matches")?;
    app.press("label:Stop searching")?;
    app.wait_for_gone("label:Stop searching", GONE)?;
    app.wait_for("id:inbox >> Check the tide table")?;
    app.wait_for("id:inbox >> Plan the harbour walk")?;
    app.wait_for(SEARCHED)?;
    assert_eq!(app.screen().count("text:/^Found$/")?, 0, "stopping clears the search and restores the whole list");
    Ok(())
}

#[test]
fn on_a_computer_command_f_searches_the_sessions() -> Result<(), String> {
    let bench = Bench::new("search-key");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Check the tide table")?;
    app.wait_for(FOLDED)?;
    app.press_key("mod+f")?;
    app.wait_for(SEARCHED)?;
    app.wait_for_gone(FOLDED, GONE)?;
    app.type_text(SEARCHED, "tide")?;
    app.wait_for("text:/^Found$/")?;
    Ok(())
}

const NEW: &str = "label:New session";

/// The height of the window's own bar, on a computer.
const BAR: f32 = 44.0;

fn in_the_bar(screen: &nsh_testing::Screen, selector: &str) -> bool {
    let laid = screen.layout(selector).ok().flatten();
    laid.is_some_and(|laid| laid.bounds.origin.y.0 < BAR)
}

/// Types `text` into what has the keyboard, a key at a time (a line break the return key).
fn type_keys(app: &mut Headless, text: &str) -> Result<(), String> {
    let keys: Vec<String> = text
        .chars()
        .map(|c| match c {
            ' ' => "space".to_owned(),
            '\n' => "enter".to_owned(),
            c => c.to_string(),
        })
        .collect();
    app.press_keys(&keys.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn on_a_computer_the_list_beside_the_session_has_its_search_field_and_new_session_at_its_top() -> Result<(), String> {
    let bench = Bench::new("side-head");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for("id:inbox")?;
    assert!(
        !in_the_bar(app.screen(), SEARCHED) && in_the_bar(app.screen(), NEW),
        "search tops the list while New session sits in the bar"
    );
    assert_eq!(app.screen().count(SEARCH)?, 1, "the bar leaves searching to the list's field");
    assert_eq!(app.screen().count(NEW)?, 1, "and New session");
    say(&mut app, "Check the tide table")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press(NEW)?;
    say(&mut app, "Plan the harbour walk")?;
    app.wait_for("text:/Gannet heard: “Plan the harbour walk”/")?;
    assert_eq!(app.screen().count("label:Stop searching")?, 0, "nothing typed, nothing to clear");
    app.type_text(SEARCHED, "tide")?;
    app.wait_for("id:inbox >> text:/^Found$/")?;
    app.wait_for_gone("id:inbox >> Plan the harbour walk", GONE)?;
    app.press("label:Stop searching")?;
    app.wait_for_gone("id:inbox >> text:/^Found$/", GONE)?;
    app.wait_for("id:inbox >> Plan the harbour walk")?;
    app.wait_for(SEARCHED)?;
    app.press_key("mod+f")?;
    type_keys(&mut app, "harbour")?;
    app.wait_for("id:inbox >> text:/^Found$/")?;
    app.wait_for_gone("id:inbox >> Check the tide table", GONE)?;
    app.press("label:Stop searching")?;
    app.wait_for_gone("id:inbox >> text:/^Found$/", GONE)?;
    app.press("label:Hide the list of sessions")?;
    app.wait_for_gone("id:inbox", GONE)?;
    assert!(in_the_bar(app.screen(), NEW), "New session stays in the bar when the list hides");
    assert_eq!(app.screen().count(SEARCH)?, 0, "search is hidden with the list, the bar does not take it");
    app.press_key("mod+f")?;
    app.wait_for("id:inbox")?;
    type_keys(&mut app, "tide")?;
    app.wait_for("id:inbox >> text:/^Found$/")?;
    assert!(in_the_bar(app.screen(), NEW), "Command-F brings the list back while New session stays in the bar");
    Ok(())
}

#[test]
fn on_a_phone_the_lists_top_searches_it_and_back_ends_the_search() -> Result<(), String> {
    let bench = Bench::new("search-phone");
    let _host = bench.host(5);
    let mut phone = bench.app(390.0);
    phone.wait_for("Nothing here yet")?;
    say(&mut phone, "Check the tide table")?;
    phone.wait_for(FOLDED)?;
    assert_eq!(phone.screen().count(SEARCH)?, 0, "a session's bar leaves searching to the list's");
    phone.back()?;
    phone.wait_for_gone(FOLDED, GONE)?;
    phone.wait_for(SEARCHED)?;
    assert_eq!(phone.screen().count("id:search-sessions")?, 0, "no search button below");
    assert_eq!(phone.screen().count("label:Stop searching")?, 0, "nothing typed, nothing to clear");
    phone.type_text(SEARCHED, "tide")?;
    phone.wait_for("text:/^Found$/")?;
    phone.back()?;
    phone.wait_for_gone("label:Stop searching", GONE)?;
    phone.wait_for("text:/^Done$/")?;
    phone.wait_for(SEARCHED)?;
    Ok(())
}

const BACK: &str = "label:Back";
const FORWARD: &str = "label:Forward";

#[test]
fn on_a_touch_screen_a_code_blocks_buttons_have_a_row_above_its_code() -> Result<(), String> {
    let bench = Bench::new("code-row");
    let _host = bench.host_with_agent();
    let mut app = bench.touch(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Please show the command")?;
    app.wait_for("label:Run")?;
    let code = app.screen().layout("text:/^git -C/")?.ok_or("the code is not shown")?;
    let run = app.screen().layout("label:Run")?.ok_or("Run is not shown")?;
    assert!(!run.bounds.intersects(&code.bounds), "Run {:?} is over the code {:?}", run.bounds, code.bounds);
    assert!(run.bounds.origin.y < code.bounds.origin.y, "Run is above the code");
    Ok(())
}

fn open_is(app: &mut Headless, title: &'static str) -> Result<(), String> {
    app.wait_until(title, GONE, |screen| screen.count(title).unwrap_or(0) == 3)
}

#[test]
fn on_a_computer_the_bar_goes_back_and_forward_through_what_was_open() -> Result<(), String> {
    let bench = Bench::new("ways");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    assert!(!app.screen().enabled(BACK)? && !app.screen().enabled(FORWARD)?);
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Gannet heard: “The second thing”/")?;
    open_is(&mut app, "The second thing")?;
    assert!(!app.screen().enabled(FORWARD)?);
    app.press(BACK)?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    app.press(BACK)?;
    open_is(&mut app, "The first thing")?;
    app.wait_for("text:/^\u{200b}?Say more/")?;
    app.press(FORWARD)?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    app.press_key("mod+]")?;
    open_is(&mut app, "The second thing")?;
    app.wait_until("forward to be spent", GONE, |screen| !screen.enabled(FORWARD).unwrap_or(true))?;
    app.press_key("mod+[")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    app.press("id:inbox >> The first thing")?;
    open_is(&mut app, "The first thing")?;
    app.wait_until("forward to be spent", GONE, |screen| !screen.enabled(FORWARD).unwrap_or(true))?;
    app.press("label:Settings")?;
    app.wait_for("label:Close Settings")?;
    assert!(!app.screen().enabled(FORWARD)?);
    app.press(BACK)?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    open_is(&mut app, "The first thing")?;
    Ok(())
}

fn mouse(app: &mut Headless, button: nsh_core::MouseButton) -> Result<(), String> {
    if button == nsh_core::MouseButton::Back {
        let _ = app.back();
    }
    let screen = app.screen().id("id:screen")?;
    let up = nsh_core::MouseEvent::released(Default::default(), Default::default(), Default::default(), button);
    let up = nsh_core::EventPayload::Mouse(up);
    app.engine().control().dispatch_event(screen, nsh_core::EventKind::MouseUp, up);
    app.settle();
    Ok(())
}

#[test]
fn on_a_computer_the_mouses_own_buttons_go_back_and_forward() -> Result<(), String> {
    let bench = Bench::new("mouse");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    open_is(&mut app, "The first thing")?;
    mouse(&mut app, nsh_core::MouseButton::Back)?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    mouse(&mut app, nsh_core::MouseButton::Forward)?;
    open_is(&mut app, "The first thing")?;
    app.press("label:Settings")?;
    app.wait_for("label:Close Settings")?;
    mouse(&mut app, nsh_core::MouseButton::Forward)?;
    app.wait_for("label:Close Settings")?;
    mouse(&mut app, nsh_core::MouseButton::Back)?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    open_is(&mut app, "The first thing")?;
    Ok(())
}

#[test]
fn on_a_computer_in_one_column_back_is_the_way_back_to_the_list() -> Result<(), String> {
    let bench = Bench::new("ways-column");
    let _host = bench.host(5);
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    assert_eq!(app.screen().count("label:Back to sessions")?, 0);
    app.press(BACK)?;
    app.wait_for("text:/^Done$/")?;
    app.press(FORWARD)?;
    app.wait_for("text:/^\u{200b}?Say more/")?;
    app.wait_for(FOLDED)?;
    mouse(&mut app, nsh_core::MouseButton::Back)?;
    app.wait_for("text:/^Done$/")?;
    app.wait_until("forward to be there", GONE, |screen| screen.enabled(FORWARD).unwrap_or(false))?;
    mouse(&mut app, nsh_core::MouseButton::Forward)?;
    app.wait_for(FOLDED)?;
    Ok(())
}

#[test]
fn on_a_computer_escape_leaves_the_session_for_the_list_in_one_column_only() -> Result<(), String> {
    let bench = Bench::new("escape");
    let _host = bench.host(5);
    let asked = "Asked before this window opened";
    {
        let mut first = bench.mac(COLUMN);
        first.wait_for("Nothing here yet")?;
        say(&mut first, asked)?;
        first.wait_for("text:/^Nothing was done/")?;
    }
    let mut app = bench.mac(COLUMN);
    app.wait_for(asked)?;
    let reopen = |app: &mut Headless| -> Result<(), String> {
        app.wait_for("text:/^Done$/")?;
        app.press(&format!("id:feed >> {asked}"))?;
        app.wait_for(FOLDED)
    };
    app.press(&format!("id:feed >> {asked}"))?;
    app.wait_for(FOLDED)?;
    app.press("label:Settings")?;
    app.wait_for("label:Close Settings")?;
    app.press_key("escape")?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    app.wait_for(FOLDED)?;
    app.press_key("escape")?;
    app.wait_for_gone(FOLDED, GONE)?;
    reopen(&mut app)?;
    app.set_viewport(Size::new(Points(PANES), Points(800.0)))?;
    open_is(&mut app, asked)?;
    app.press_key("escape")?;
    app.settle();
    open_is(&mut app, asked)?;
    app.set_viewport(Size::new(Points(COLUMN), Points(800.0)))?;
    app.wait_for(FOLDED)?;
    app.press_key("escape")?;
    reopen(&mut app)?;
    app.type_text(LINE, "Not yet sent")?;
    app.press_key("escape")?;
    app.settle();
    app.wait_for(FOLDED)?;
    Ok(())
}

#[test]
fn on_a_phone_or_a_tablet_back_closes_the_session_and_what_covers_the_screen() -> Result<(), String> {
    let bench = Bench::new("back-key");
    let _host = bench.host(5);
    let mut phone = bench.app(390.0);
    phone.wait_for("Nothing here yet")?;
    say(&mut phone, "The first thing")?;
    phone.wait_for(FOLDED)?;
    assert_eq!(phone.screen().count("label:Settings")?, 0, "a session's bar leaves Settings to the list's");
    phone.back()?;
    phone.wait_for("text:/^Done$/")?;
    phone.wait_for_gone(FOLDED, GONE)?;
    phone.press("label:Settings")?;
    phone.wait_for(CLOSE_SETTINGS)?;
    phone.press("text:/^Appearance$/")?;
    phone.wait_for("text:/^Light or dark$/")?;
    phone.back()?;
    phone.wait_for_gone("text:/^Light or dark$/", GONE)?;
    phone.wait_for(CLOSE_SETTINGS)?;
    phone.back()?;
    phone.wait_for_gone(CLOSE_SETTINGS, GONE)?;
    phone.wait_for("text:/^Done$/")?;
    let mut tablet = bench.app(PANES);
    tablet.wait_for("text:/^Done$/")?;
    tablet.press("id:inbox >> The first thing")?;
    tablet.wait_for(FOLDED)?;
    tablet.back()?;
    tablet.wait_for_gone(FOLDED, GONE)?;
    Ok(())
}

#[test]
fn with_no_session_open_a_wide_window_offers_its_recent_projects_and_leaves_its_sessions_to_the_inbox()
-> Result<(), String> {
    let bench = Bench::new("home");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.project("storefront");
    app.wait_for("label:Work in storefront")?;
    app.wait_for("label:Where: storefront")?;
    bench.project("harbour");
    app.wait_for("label:Work in harbour")?;
    app.wait_for("text:Recent projects")?;
    let leads = |app: &Headless, first: &str, then: &str| {
        Ok::<_, String>(
            top_of(app, &format!("label:Work in {first}"))? < top_of(app, &format!("label:Work in {then}"))?,
        )
    };
    assert!(leads(&app, "harbour", "storefront")?, "none worked in yet, the project added last leads");
    assert!(top_of(&app, LINE)? < top_of(&app, "label:Work in harbour")?, "the Line stands above the projects");
    assert_eq!(app.screen().count("label:Where: storefront")?, 1, "the one first offered stays picked");
    app.press("label:Work in harbour")?;
    app.wait_for("label:Where: harbour")?;
    app.press("label:Work in storefront")?;
    app.wait_for("label:Where: storefront")?;
    app.wait_for("text:/^Say what you want$/")?;
    assert!(leads(&app, "harbour", "storefront")?, "picking a project moves none while the page shows");
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for_gone("text:/^Say what you want$/", GONE)?;
    assert_eq!(app.screen().count("label:Work in storefront")?, 0, "a session opened clears the page");
    app.press("label:New session")?;
    app.wait_for("label:Work in storefront")?;
    app.wait_for("text:/^Done$/")?;
    assert!(leads(&app, "storefront", "harbour")?, "the project last worked in leads");
    app.wait_for("label:Where: storefront")?;
    assert_eq!(app.screen().count("Look around")?, 1, "the inbox alone lists the session");
    app.press("id:inbox >> Look around")?;
    app.wait_for("text:/^\u{200b}?Say more/")?;
    app.wait_for_gone("label:Work in storefront", GONE)?;
    Ok(())
}

#[test]
fn a_window_made_narrow_and_wide_again_keeps_what_it_says() -> Result<(), String> {
    let bench = Bench::new("resize");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    for width in [COLUMN, PANES, COLUMN] {
        app.set_viewport(Size::new(Points(width), Points(800.0)))?;
        app.wait_for("label:New session")?;
        app.wait_for("text:No folder")?;
        app.wait_for("text:/^Done$/")?;
    }
    Ok(())
}

fn top_of(app: &Headless, selector: &str) -> Result<f32, String> {
    let laid = app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?;
    Ok(laid.bounds.origin.y.0)
}

fn bottom_of(app: &Headless, selector: &str) -> Result<f32, String> {
    let laid = app.screen().layout(selector)?.ok_or_else(|| format!("{selector} is not laid out"))?;
    Ok(laid.bounds.origin.y.0 + laid.bounds.size.height.0)
}

#[test]
fn what_is_running_keeps_the_order_it_began_in() -> Result<(), String> {
    let bench = Bench::new("order");
    let _host = bench.host(700);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The older one")?;
    app.wait_for("id:inbox >> The older one")?;
    app.press("label:New session")?;
    say(&mut app, "The newer one")?;
    app.wait_for("id:inbox >> The newer one")?;
    for step in ["Reading what you asked", "Looking for an agent on this host", "Finding none connected yet"] {
        app.wait_for(&format!("text:{step} >> nth=0"))?;
        let (newer, older) = (top_of(&app, "id:inbox >> The newer one")?, top_of(&app, "id:inbox >> The older one")?);
        assert!(newer < older, "the newer session stays above the older one as each works ({step})");
    }
    Ok(())
}

#[test]
fn the_inbox_puts_what_is_running_under_working_and_says_nothing_of_it_while_nothing_runs() -> Result<(), String> {
    let bench = Bench::new("groups");
    let _host = bench.host(1500);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for("id:inbox")?;
    assert_eq!(app.screen().count(WORKING)?, 0);
    say(&mut app, "A slow one")?;
    app.wait_for("id:inbox >> A slow one")?;
    app.wait_for(WORKING)?;
    app.press(STOP)?;
    app.wait_for_gone(WORKING, GONE)?;
    app.wait_for("text:/^Done$/")?;
    Ok(())
}

#[test]
fn what_the_agent_asks_is_answered_from_its_pane() -> Result<(), String> {
    let bench = Bench::new("ask");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Please allow it")?;
    app.wait_for("text:/^Needs you$/ >> nth=0")?;
    app.wait_for("npm install lru-cache")?;
    app.wait_for("In no folder")?;
    app.wait_for("text:/^Yes, always$/")?;
    app.wait_for("Yes, always: allow npm install commands in this folder")?;
    app.press("text:/^Yes$/")?;
    app.wait_for("I was told yes.")?;
    app.wait_for_gone("npm install lru-cache", GONE)?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^You chose/")?;
    Ok(())
}

#[test]
fn in_one_column_a_request_leads_its_open_session_and_no_is_an_answer() -> Result<(), String> {
    let bench = Bench::new("askcol");
    let _host = bench.host_with_agent();
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Please allow it")?;
    app.wait_for("npm install lru-cache")?;
    app.press("text:/^No$/")?;
    app.wait_for("I was told no.")?;
    app.wait_for_gone("npm install lru-cache", GONE)?;
    Ok(())
}

#[test]
fn a_session_that_changed_files_has_changes_to_open() -> Result<(), String> {
    let bench = Bench::new("changes");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    say(&mut app, "Please note it")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.wait_for("label:Runs in tide-tables, branch main")?;
    assert_eq!(app.screen().count("label:/^(Where|Branch): /")?, 0);
    results(&mut app)?;
    app.wait_for("label:Changes, 2 files")?;
    app.wait_for("id:results >> text:/^2 files$/")?;
    app.press("label:Changes, 2 files")?;
    app.wait_for_gone("id:results", GONE)?;
    app.wait_for("label:Back to sessions")?;
    app.wait_for("2 files · tide-tables")?;
    app.wait_for("text:/^Side by side$/")?;
    app.wait_for("label:Wrap long lines")?;
    app.press("label:Wrap long lines")?;
    app.wait_for("label:Turn off line wrap")?;
    app.press("label:Turn off line wrap")?;
    app.wait_for("label:Wrap long lines")?;
    app.wait_for("text:/tides\\.csv/")?;
    app.press("text:/^Inline$/")?;
    app.wait_for("text:/tides\\.csv/")?;
    app.wait_for("text:/^Open in Quill$/")?;
    app.press("text:/^Open in Quill$/")?;
    let opened = bench.home.join("opened.txt");
    let asked = (0..300).find_map(|_| {
        std::thread::sleep(Duration::from_millis(10));
        std::fs::read_to_string(&opened).ok().filter(|asked| asked.lines().count() >= 4)
    });
    let asked = asked.ok_or("the editor was never asked to open anything")?;
    let asked: Vec<String> = asked.lines().map(|line| line.replace('\\', "/")).collect();
    assert!(asked[0].ends_with("/code/tide-tables"), "{asked:?}");
    assert_eq!(asked[1], "--goto");
    assert!(asked[2].ends_with("/code/tide-tables/notes.txt:1"), "{asked:?}");
    assert!(asked[3].ends_with("/code/tide-tables/tides.csv:3"), "{asked:?}");
    assert_eq!(app.screen().count("id:result")?, 1);
    app.press("label:Back to sessions")?;
    app.wait_for_gone("label:Back to sessions", GONE)?;
    app.wait_for("label:Send")?;
    Ok(())
}

#[test]
fn changes_supports_non_wrap_and_fullscreen_on_touch() -> Result<(), String> {
    let bench = Bench::new("changes-wrap-full");
    std::fs::create_dir_all(&bench.home).unwrap();
    std::fs::write(bench.home.join("prefs"), "local_host=on\nwelcomed=role,agents,history,permissions,phone\n")
        .unwrap();
    let _host = bench.host_with_agent();
    let mut app = bench.touch(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Please note it")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    results(&mut app)?;
    app.wait_for("label:Changes, 2 files")?;
    app.press("label:Changes, 2 files")?;
    app.wait_for_gone("id:results", GONE)?;
    app.wait_for("text:/^Side by side$/")?;
    app.wait_for("label:Wrap long lines")?;
    app.press("label:Wrap long lines")?;
    app.wait_for("label:Turn off line wrap")?;
    app.wait_for("label:Full screen")?;
    app.press("label:Full screen")?;
    app.wait_for("label:Exit full screen")?;
    // Wrap state persists across toggling full screen.
    app.wait_for("label:Turn off line wrap")?;
    app.press("label:Turn off line wrap")?;
    app.wait_for("label:Wrap long lines")?;
    app.press("label:Exit full screen")?;
    app.wait_for("label:Full screen")?;
    Ok(())
}

#[test]
fn a_link_in_what_was_said_opens_where_it_leads() -> Result<(), String> {
    let bench = Bench::new("links");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Read [the pull request](https://github.com/ada/storefront/pull/7) again")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("text:the pull request >> nth=0")?;
    let opened = app.screen().opened_urls().last().cloned().unwrap_or_default();
    assert_eq!(opened, "https://github.com/ada/storefront/pull/7");
    Ok(())
}

#[test]
fn a_file_link_in_what_was_said_displays_in_gannet() -> Result<(), String> {
    let bench = Bench::new("file-link");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let walkthrough = bench.home.join("code").join("tide-tables").join("walkthrough.md");
    std::fs::write(
        &walkthrough,
        "# Quota Walkthrough\n\nAll targeted tests passed.\n\n```rust\nlet first = 1;\nlet second = 2;\n```\n",
    )
    .unwrap();
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    let url = file_address(&walkthrough);
    say(&mut app, &format!("Full details are in [walkthrough.md]({url})."))?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("text:walkthrough.md >> nth=0")?;
    app.wait_for("id:file-view")?;
    app.wait_for("text:/Quota Walkthrough/")?;
    app.wait_for("text:/All targeted tests passed/")?;
    app.wait_for("id:file-view >> text:/^1\\n2$/")?;
    app.wait_for("id:file-view >> text:/let first = 1;/")?;
    assert!(app.screen().opened_urls().is_empty(), "file:// link must display inside Gannet");
    app.press("id:result >> label:Copy >> nth=0")?;
    app.wait_for("id:result >> label:Copied")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:file-view", GONE)?;
    Ok(())
}

#[test]
fn a_code_file_displays_with_line_numbers_in_gannet() -> Result<(), String> {
    let bench = Bench::new("code-file-lines");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let chip = bench.home.join("code").join("tide-tables").join("chip.rs");
    let source = format!("{}fn target_line() {{}}\n{}", "// before\n".repeat(199), "// after\n".repeat(100));
    std::fs::write(&chip, source).unwrap();
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    let url = format!("{}#L200", file_address(&chip));
    say(&mut app, &format!("Inspect [chip.rs]({url})."))?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    app.press("text:chip.rs >> nth=0")?;
    app.wait_for("id:file-view")?;
    let target = "id:file-view >> text:/^200$/";
    app.wait_for(target)?;
    let row = app.screen().layout(target)?.ok_or("Target line has no bounds")?;
    let page = app.screen().layout("id:file-view")?.ok_or("File viewer has no bounds")?;
    assert!(!row.clipped && page.bounds.intersects(&row.bounds), "Line 200 must be visible on open");
    app.wait_for("id:file-view >> text:/target_line/")?;
    app.press("id:result >> label:Copy")?;
    app.wait_for("id:result >> label:Copied")?;
    app.press_key("escape")?;
    app.wait_for_gone("id:file-view", GONE)?;
    Ok(())
}

#[test]
fn a_linked_shell_file_can_run_and_quote_selected_code() -> Result<(), String> {
    let bench = Bench::new("file-run-quote");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    let script = bench.home.join("code/tide-tables/example.sh");
    let marker = bench.home.join("ran.txt");
    std::fs::write(&script, format!("echo fixture > \"{}\"\necho selected\n", marker.display())).unwrap();
    app.wait_for(NEW_FROM_MAIN)?;
    on_main(&mut app)?;
    say(&mut app, &format!("Inspect [example.sh]({}).", file_address(&script)))?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    let link = "text:example.sh >> nth=0";
    app.press(link)?;
    app.press("id:result >> label:Run")?;
    app.wait_until("the script writes its marker", GONE * 5, |_| marker.is_file())?;
    app.press("label:Hide the terminal")?;
    app.press("id:file-view >> text:/selected/")?;
    app.press_keys(&["mod+left", "mod+shift+right"])?;
    app.press("label:Quote this and say something about it")?;
    app.press("label:Quote it")?;
    app.wait_for_gone("id:file-view", GONE)?;
    app.wait_for("text:/^“echo selected”$/")?;
    Ok(())
}

#[test]
fn a_result_left_open_is_served_again_when_the_host_is_back() -> Result<(), String> {
    let bench = Bench::new("back");
    let host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.wait_for("label:Where: tide-tables")?;
    app.wait_for(NEW_FROM_MAIN)?;
    say(&mut app, "Please note it")?;
    results(&mut app)?;
    app.wait_for("label:Changes, 2 files")?;
    app.press("label:Changes, 2 files")?;
    app.wait_for("text:/^Open in Quill$/")?;
    let opened = bench.home.join("opened.txt");
    app.press("text:/^Open in Quill$/")?;
    let waited = |min_lines: usize| {
        (0..300).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            std::fs::read_to_string(&opened).ok().is_some_and(|text| text.lines().count() >= min_lines)
        })
    };
    assert!(waited(4), "the editor was never asked to open changes before restart");
    drop(host);
    app.wait_for("text:/^(Disconnected|Not running)$/")?;
    let _host = bench.host_with_agent();
    app.wait_for_gone("text:/^(Disconnected|Not running)$/", GONE)?;
    app.wait_for("text:/^Open in Quill$/")?;
    app.press("text:/^Open in Quill$/")?;
    assert!(waited(8), "the open result was not re-opened after the host came back");
    Ok(())
}

fn linked_host(home: &std::path::Path) -> Running {
    let config = Config {
        home: home.to_path_buf(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    };
    gannetd::start(config).unwrap()
}

fn device(
    home: &std::path::Path,
    code: Option<String>,
) -> (gannet_client::Client, std::sync::mpsc::Receiver<gannet_client::Update>) {
    let (heard, updates) = std::sync::mpsc::channel();
    let host = match code {
        None => gannet_client::Host::Here(home.to_path_buf()),
        Some(code) => gannet_client::Host::Linked {
            home: home.to_path_buf(),
            code: Some(code),
            name: "Ada\u{2019}s phone".into(),
        },
    };
    let client = gannet_client::Client::connect(host, move |update| drop(heard.send(update)));
    (client, updates)
}

struct Elsewhere;

impl Elsewhere {
    fn new() -> Self {
        unsafe { std::env::set_var("GANNET_REMOTE", "1") };
        Self
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        unsafe { std::env::remove_var("GANNET_REMOTE") };
    }
}

fn invited(
    own: &gannet_client::Client,
    heard: &std::sync::mpsc::Receiver<gannet_client::Update>,
) -> Result<(String, String), String> {
    let asked = (0..300).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        own.ask(gannet_proto::Call::Invite {})
    });
    if !asked {
        return Err("the host never heard its own screen".into());
    }
    let code = (0..300).find_map(|_| match heard.recv_timeout(Duration::from_millis(50)) {
        Ok(gannet_client::Update::Invited(offered)) => Some((offered.code.digits().to_owned(), offered.long.to_text())),
        _ => None,
    });
    code.ok_or_else(|| "the host made no pairing code".into())
}

struct Downloads(PathBuf);

impl Downloads {
    fn in_bench(bench: &Bench) -> Self {
        let folder = bench.home.join("downloads");
        unsafe { std::env::set_var("GANNET_DOWNLOADS", &folder) };
        Self(folder)
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        unsafe { std::env::remove_var("GANNET_DOWNLOADS") };
    }
}

fn asked(own: &gannet_client::Client, call: gannet_proto::Call) -> Result<(), String> {
    let heard = (0..300).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        own.ask(call.clone())
    });
    if heard { Ok(()) } else { Err("the host never heard its own screen".into()) }
}

#[test]
fn the_next_session_goes_to_the_agent_chosen_on_the_line() -> Result<(), String> {
    let bench = Bench::new("line-agent");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str| gannetd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found: true,
        listed: None,
    };
    let _host = gannetd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("wren-acp", "Wren")],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.mac(COLUMN);
    app.wait_for("Nothing here yet")?;
    app.wait_for("label:/^Agent: Quill/")?;
    app.press("label:/^Agent: Quill/")?;
    app.wait_for("id:agent-picker")?;
    app.wait_for("label:Quill, chosen")?;
    app.press("label:Wren")?;
    app.wait_for("label:/^Agent: Wren/")?;
    app.press_key("Escape")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/Looked\\./ >> nth=0")?;
    app.wait_for("label:/^Agent: Wren/")?;
    app.press("label:/^Agent: Wren/")?;
    app.wait_for("text:/^For this session$/")?;
    app.wait_for("label:Wren, chosen")?;
    Ok(())
}

#[test]
fn the_agent_is_chosen_in_the_line_beside_its_plus_and_where_the_work_goes_is_under_it() -> Result<(), String> {
    let bench = Bench::new("line-places");
    let _host = bench.host_with_agent();
    agent_beside_the_plus(&mut bench.mac(COLUMN))?;
    agent_beside_the_plus(&mut bench.touch(PHONE))
}

/// The agent's chip on the row of the Line's `+`, after it and before Send, and the chip saying
/// where the work goes under the Line.
fn agent_beside_the_plus(app: &mut Headless) -> Result<(), String> {
    app.wait_for("Nothing here yet")?;
    compose(app)?;
    app.wait_for(AGENT)?;
    let screen = app.screen();
    let at = |selector: &str| -> Result<Bounds<Points>, String> {
        Ok(screen.layout(selector)?.ok_or_else(|| format!("{selector} is laid out nowhere"))?.bounds)
    };
    let (plus, agent, send, place) = (at(PLUS)?, at(AGENT)?, at("label:Send")?, at("label:/^Where: /")?);
    let (left, right) = (|of: &Bounds<Points>| of.origin.x.0, |of: &Bounds<Points>| of.origin.x.0 + of.size.width.0);
    let (top, bottom) = (|of: &Bounds<Points>| of.origin.y.0, |of: &Bounds<Points>| of.origin.y.0 + of.size.height.0);
    let middle = |of: &Bounds<Points>| (top(of) + bottom(of)) / 2.0;
    assert!((middle(&agent) - middle(&plus)).abs() < 1.0, "the agent {agent:?} is on the row of the + {plus:?}");
    assert!(left(&agent) >= right(&plus), "the agent {agent:?} comes after the + {plus:?}");
    assert!(right(&agent) <= left(&send), "the agent {agent:?} comes before Send {send:?}");
    assert!(top(&place) >= bottom(&send), "where the work goes {place:?} is under the Line, Send {send:?}");
    Ok(())
}

#[test]
fn a_file_a_session_hands_over_is_saved_on_this_device() -> Result<(), String> {
    let bench = Bench::new("handed");
    let downloads = Downloads::in_bench(&bench);
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Build it and deliver the build")?;
    results(&mut app)?;
    app.wait_for("label:Files, 1 file to save")?;
    app.press("label:Files, 1 file to save")?;
    app.wait_for("text:/^17 bytes$/ >> nth=0")?;
    app.wait_for("label:Save tide tables 1.txt")?;
    app.press("label:Save tide tables 1.txt")?;
    app.wait_for("label:Show in folder tide tables 1.txt")?;
    app.wait_for("text:/^Saved tide tables 1.txt to downloads\\.$/")?;
    assert_eq!(std::fs::read_to_string(downloads.0.join("tide tables 1.txt")).unwrap(), "Built in turn 1.\n");
    app.press("label:Back to sessions")?;
    say(&mut app, "Now deliver the second build")?;
    results(&mut app)?;
    app.wait_for("label:Files, 2 files to save")?;
    app.press("label:Files, 2 files to save")?;
    app.wait_for("text:/^2 files \u{00b7} 34 bytes$/")?;
    app.press("text:/^Save all$/")?;
    app.wait_for("label:Show in folder tide tables 2.txt")?;
    assert!(downloads.0.join("tide tables 2.txt").is_file());
    assert_eq!(std::fs::read_dir(&downloads.0).unwrap().count(), 2);
    Ok(())
}

#[test]
fn another_computer_is_added_in_settings_and_its_sessions_join_the_one_list() -> Result<(), String> {
    let bench = Bench::new("computers");
    let downloads = Downloads::in_bench(&bench);
    let _host = linked_host(&bench.home);
    let pc_home = std::env::temp_dir().join(format!("mf-app-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let scripted = built("examples/scripted_agent");
    let _pc = gannetd::start(Config {
        home: pc_home.clone(),
        pace: Duration::ZERO,
        agent: Some(vec![scripted.to_string_lossy().into_owned()]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap();
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let build = pc_home.join("windows-build");
    std::fs::create_dir_all(&build).unwrap();
    asked(&pc_own, gannet_proto::Call::AddProject { path: build.to_string_lossy().into_owned() })?;
    let (digits, _) = invited(&pc_own, &pc_heard)?;
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for("label:Where: No folder")?;
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^Away from home$/")?;
    app.press("text:/^Add a computer/")?;
    app.wait_for("label:Pairing code")?;
    app.type_text("label:Pairing code", &digits)?;
    app.wait_for("text:/^The studio PC and this computer now see each other\u{2019}s sessions\\.$/")?;
    app.wait_for("label:Where: No folder")?;
    assert_eq!(gannet_link::others(&pc_home).len(), 1);
    app.press("label:Where: No folder")?;
    app.press("id:where-device")?;
    app.wait_for(&format!("label:{HERE}, chosen"))?;
    app.wait_for("label:The studio PC")?;
    app.press("label:The studio PC")?;
    app.wait_for("label:windows-build, chosen")?;
    app.wait_for("label:Where: windows-build, on The studio PC")?;
    done_choosing(&mut app)?;
    say(&mut app, "Build the Windows version and deliver it")?;
    app.wait_for("label:Runs in windows-build")?;
    assert_eq!(app.screen().count("label:/^Where: /")?, 0);
    results(&mut app)?;
    app.wait_for("label:Files, 1 file to save")?;
    app.press("label:Files, 1 file to save")?;
    app.wait_for("label:Save tide tables 1.txt")?;
    app.press("label:Save tide tables 1.txt")?;
    app.wait_for("label:Show in folder tide tables 1.txt")?;
    assert_eq!(std::fs::read_to_string(downloads.0.join("tide tables 1.txt")).unwrap(), "Built in turn 1.\n");
    app.press("label:Back to sessions")?;
    app.press("label:New session")?;
    app.wait_for("label:Where: windows-build, on The studio PC")?;
    app.press("label:Where: windows-build, on The studio PC")?;
    app.press("id:where-device")?;
    app.press(&format!("label:{HERE}"))?;
    app.wait_for("label:Where: No folder")?;
    done_choosing(&mut app)?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("label:New session")?;
    app.wait_for("text:/^Done$/")?;
    app.wait_for("id:inbox >> text:/^windows-build$/")?;
    app.wait_for("id:inbox >> label:/^The studio PC, scripted_agent$/")?;
    app.wait_for(&format!("id:inbox >> label:/^{HERE}$/"))?;
    app.type_text(LINE, "And the notes for @Build")?;
    app.wait_for("label:Point at Build the Windows version and deliver it")?;
    app.press("label:Point at Build the Windows version and deliver it")?;
    let chip = "label:Session w1: Build the Windows version and deliver it";
    app.wait_for(chip)?;
    app.press("label:Send")?;
    app.wait_for("text:/Gannet heard: “And the notes for/")?;
    app.wait_for(chip)?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    app.press("id:inbox >> Build the Windows version and deliver it")?;
    app.wait_for("label:Runs in windows-build")?;
    results(&mut app)?;
    app.wait_for("label:Files, 1 file to save")?;
    app.press("label:Back to sessions")?;
    app.wait_for_gone("id:results", GONE)?;
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^Here now \u{00b7} sees this computer too$/")?;
    assert_eq!(app.screen().count("text:/^No other devices yet/")?, 1);
    app.wait_for("label:Remove The studio PC")?;
    app.press("label:Remove The studio PC")?;
    app.wait_for_gone("label:Remove The studio PC", GONE)?;
    assert!(gannet_link::others(&bench.home).is_empty());
    app.wait_for("text:/^No other devices yet/")?;
    close_settings(&mut app)?;
    app.wait_for_gone("Build the Windows version and deliver it", GONE)?;
    app.wait_for("id:inbox >> text:/^No folder$/")?;
    app.wait_for("label:Where: No folder")?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

#[test]
fn picking_a_folder_on_another_device_picks_only_that_folder() -> Result<(), String> {
    let bench = Bench::new("other-device-folder");
    let _host = linked_host(&bench.home);
    bench.project("Gannet");
    let pc_home = std::env::temp_dir().join(format!("mf-app-rockypc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "ROCKYPC".into() })?;
    let gannet = pc_home.join("Gannet");
    let scratch = pc_home.join("scratch-2026-05");
    std::fs::create_dir_all(&gannet).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    asked(&pc_own, gannet_proto::Call::AddProject { path: gannet.to_string_lossy().into_owned() })?;
    asked(&pc_own, gannet_proto::Call::AddProject { path: scratch.to_string_lossy().into_owned() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&bench.home, &long, HERE, true)?;
    let mut app = bench.app(PANES);
    app.wait_for("label:Where: Gannet")?;
    app.wait_for("label:Work in scratch-2026-05")?;
    // Search for Gannet in the folder picker and pick ROCKYPC's copy under "Other devices":
    // switching devices must not auto-pick ROCKYPC's most recent folder (scratch-2026-05) first.
    app.press("label:Where: Gannet")?;
    app.type_text("label:Search folders", "Gannet")?;
    app.wait_for("text:Other devices")?;
    app.press("label:Gannet, ROCKYPC")?;
    app.wait_for("label:Where: Gannet, on ROCKYPC")?;
    app.wait_for("label:Gannet, chosen")?;
    // Picking the other device's most recent folder directly must also keep it chosen, not toggle it off.
    app.press(&format!("label:Gannet, {HERE}"))?;
    app.wait_for("label:Where: Gannet")?;
    app.clear("label:Search folders")?;
    app.type_text("label:Search folders", "scratch")?;
    app.wait_for("label:scratch-2026-05, ROCKYPC")?;
    app.press("label:scratch-2026-05, ROCKYPC")?;
    app.wait_for("label:Where: scratch-2026-05, on ROCKYPC")?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

fn computer(home: &std::path::Path, tools: bool) -> Running {
    let agent = built("examples/scripted_agent").to_string_lossy().into_owned();
    let tool = tools.then(|| Program::At(built("gannetd")));
    gannetd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(vec![agent]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap()
}

#[test]
fn an_agent_asks_another_computer_and_the_person_says_whether_it_may() -> Result<(), String> {
    let bench = Bench::new("errand");
    let _host = computer(&bench.home, true);
    let pc_home = std::env::temp_dir().join(format!("mf-app-errand-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&bench.home, &long, "This Mac", true)?;
    let mut app = bench.app(PANES);
    app.wait_for("label:Where: No folder")?;
    say(&mut app, "delegate to The studio PC: Build it and deliver the build")?;
    app.wait_for("Ask The studio PC to do this?")?;
    app.wait_for("text:/^On this computer, in no folder$/")?;
    app.wait_for("text:/^Yes, always: let agents on this computer ask The studio PC without asking you first$/")?;
    assert_eq!(app.screen().count("text:/^Yes$/")?, 1);
    assert_eq!(app.screen().count("text:/^No$/")?, 1);
    app.press("text:/^Yes, always$/")?;
    app.wait_for("text:/^Asked\\. It is done, on The studio PC/")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Asked The studio PC: Build it and deliver the build$/")?;
    app.wait_for("text:/^Brought a file back from The studio PC$/")?;
    app.wait_for("id:inbox >> label:/^The studio PC, scripted_agent$/")?;
    app.wait_for(&format!("id:inbox >> label:/^{HERE}, scripted_agent$/"))?;
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^Agents on this computer ask it to do work without asking you first\\.$/")?;
    app.press("label:Ask me first before asking The studio PC")?;
    app.wait_for_gone("label:Ask me first before asking The studio PC", GONE)?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

#[test]
fn a_session_holding_a_claim_says_what_it_holds_in_the_list() -> Result<(), String> {
    let bench = Bench::new("claim");
    let _host = computer(&bench.home, true);
    let mut app = bench.app(PANES);
    app.wait_for("text:/^No folder$/")?;
    say(&mut app, r#"and hold on: use gannet.claim {"what":"iOS  simulator","why":"Running the UI tests"}"#)?;
    app.wait_for("id:inbox >> label:/, holds iOS simulator, scripted_agent$/")?;
    app.wait_for("id:inbox >> text:/^\u{00b7} holds iOS simulator$/")?;
    Ok(())
}

fn file_address(path: &std::path::Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/").replace(' ', "%20");
    if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") }
}

#[test]
fn files_dropped_on_the_line_go_with_what_is_said() -> Result<(), String> {
    let bench = Bench::new("attach");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for("id:inbox")?;
    app.wait_for(PLUS)?;
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    let dropped = || vec![file_address(&desk.join("tide notes.txt"))];
    app.drop_files(LINE, dropped())?;
    app.wait_for("label:Attached: tide notes.txt")?;
    app.press("label:Take off tide notes.txt")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    app.drop_files(LINE, dropped())?;
    app.drop_files(LINE, dropped())?;
    app.wait_for("label:Attached: tide notes.txt")?;
    assert_eq!(app.screen().count("label:Attached: tide notes.txt")?, 1);
    std::fs::write(desk.join("chart.png"), b"PNG, though not a real one").unwrap();
    app.drop_files(LINE, vec![file_address(&desk.join("chart.png"))])?;
    app.wait_for("label:Attached: chart.png")?;
    std::fs::create_dir_all(desk.join("photos")).unwrap();
    app.drop_files(LINE, vec![file_address(&desk.join("photos"))])?;
    app.wait_for("label:Attached: photos")?;
    say(&mut app, "Read what I attached")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Attached tide notes\\.txt, chart\\.png and photos$/")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    app.wait_for("label:Sent: tide notes.txt")?;
    app.wait_for("label:Sent: photos")?;
    assert_eq!(app.screen().count("label:Sent: chart.png")?, 0, "a picture shows as itself");
    results(&mut app)?;
    app.wait_for("label:Attached, 3 files")?;
    app.press("label:Attached, 3 files")?;
    app.wait_for("label:Save tide notes.txt")?;
    app.wait_for("label:Picture: chart.png")?;
    assert_eq!(app.screen().count("label:/^Picture: /")?, 1);
    app.wait_for("text:/desk[/\\\\]photos$/")?;
    assert_eq!(app.screen().count("label:Save photos")?, 0);
    Ok(())
}

#[test]
fn what_the_host_does_not_take_is_back_in_the_line_with_what_went_along() -> Result<(), String> {
    let bench = Bench::new("not-sent");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.wait_for(PLUS)?;
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    let notes = desk.join("tide notes.txt");
    std::fs::write(&notes, "High water at 04:12.\n").unwrap();
    app.drop_files(LINE, vec![file_address(&notes)])?;
    app.wait_for("label:Attached: tide notes.txt")?;
    std::fs::remove_file(&notes).unwrap();
    say(&mut app, "Read the tide notes")?;
    app.wait_for("text:/tide notes\\.txt is not there to attach\\. What you said is back in the line\\.$/")?;
    app.wait_for("Read the tide notes")?;
    app.wait_for("label:Attached: tide notes.txt")?;
    assert_eq!(app.screen().count("text:/^Nothing was done/")?, 0, "no session began");
    std::fs::write(&notes, "High water at 04:12.\n").unwrap();
    app.press("label:Send")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    Ok(())
}

#[test]
fn the_plus_attaches_files_and_a_folder_on_the_computer() -> Result<(), String> {
    use nsh_core::file_dialog::{FileRequest, OpenDialogKind};
    let bench = Bench::new("plus");
    let _host = bench.host_with_agent();
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(desk.join("photos")).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    std::fs::write(desk.join("tide table.csv"), "day,high\nmon,04:12\n").unwrap();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.on_pick_paths(vec![desk.join("tide notes.txt")])?;
    app.press(PLUS)?;
    app.wait_for("label:Attach a folder")?;
    assert_eq!(app.screen().count("label:Attach photos and videos")?, 0);
    app.press("label:Attach files")?;
    app.wait_for("label:Attached: tide notes.txt")?;
    app.on_pick_paths(vec![desk.join("photos")])?;
    app.press(PLUS)?;
    app.press("label:Attach a folder")?;
    app.wait_for("label:Attached: photos")?;
    let asked = |app: &Headless, kind: OpenDialogKind| {
        let of = |request: &&FileRequest| matches!(request, FileRequest::OpenDialog(dialog) if dialog.kind == kind);
        app.screen().file_requests().iter().filter(of).count()
    };
    assert_eq!((asked(&app, OpenDialogKind::Files), asked(&app, OpenDialogKind::Folders)), (1, 1));
    app.on_pick_paths(vec![desk.join("tide table.csv")])?;
    app.type_text(LINE, "Compare these")?;
    app.press_key("mod+u")?;
    app.wait_for("label:Attached: tide table.csv")?;
    Ok(())
}

#[test]
fn the_plus_attaches_photos_and_videos_from_the_gallery_on_a_phone() -> Result<(), String> {
    use nsh_core::{EventKind, EventPayload, JsonValue, MountItem, NodeId, file_dialog::FileRequest};
    use std::sync::Arc;
    let bench = Bench::new("gallery-video");
    let _host = bench.host_with_agent();
    let gallery = bench.home.join("gallery");
    std::fs::create_dir_all(&gallery).unwrap();
    let shot = gallery.join("IMG_0348.jpg");
    let clip = gallery.join("IMG_0349.MOV");
    std::fs::write(&shot, b"JPEG, though not a real one").unwrap();
    std::fs::write(&clip, b"QuickTime clip bytes").unwrap();
    let attach_menu: Arc<Mutex<Option<(NodeId, JsonValue)>>> = Arc::default();
    let seen = Arc::clone(&attach_menu);
    let mut app = bench.touch(PHONE);
    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::ComponentProps { id, props } = item {
                let is_attach = props.iter().any(|(k, v)| {
                    &**k == "accessibilityLabel" && v.as_ref().and_then(JsonValue::as_str) == Some("Attach")
                });
                if is_attach && let Some((_, Some(items))) = props.iter().find(|(k, _)| &**k == "items") {
                    *seen.lock().unwrap() = Some((*id, items.clone()));
                }
            }
        }
    });
    app.wait_for("Nothing here yet")?;
    compose(&mut app)?;
    let (attach, menu_items) = attach_menu.lock().unwrap().clone().ok_or("no Attach system menu mounted")?;
    assert!(
        menu_items.to_string().contains("Photos and videos"),
        "expected Photos and videos in system menu: {menu_items}"
    );
    app.on_pick_paths(vec![shot, clip])?;
    app.engine().control().dispatch_event(
        attach,
        EventKind::NativeEvent,
        EventPayload::Native { name: "select".into(), data: JsonValue::from("Photos and videos") },
    );
    app.wait_for("label:Attached: IMG_0348.jpg")?;
    app.wait_for("label:Attached: IMG_0349.MOV")?;
    app.wait_for("text:/^MOV \u{00b7} 20 bytes$/")?;
    let offered_video = app.screen().file_requests().iter().any(|request| match request {
        FileRequest::OpenDialog(dialog) => dialog.filters.iter().any(|filter| {
            filter.extensions.iter().any(|ext| ext == "mov") && filter.extensions.iter().any(|ext| ext == "jpg")
        }),
        _ => false,
    });
    assert!(offered_video, "the gallery picker asks for both photos and videos");
    say(&mut app, "Watch this clip")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("text:/^Attached IMG_0348\\.jpg and IMG_0349\\.MOV$/")?;
    app.wait_for("label:Sent: IMG_0349.MOV")?;
    assert_eq!(app.screen().count("label:Sent: IMG_0348.jpg")?, 0, "the photo shows as a picture");
    results(&mut app)?;
    app.wait_for("label:Attached, 2 files")?;
    app.press("label:Attached, 2 files")?;
    app.wait_for("label:Picture: IMG_0348.jpg")?;
    app.wait_for("label:Save IMG_0349.MOV")?;
    Ok(())
}

#[test]
fn the_agents_own_settings_are_listed_before_its_first_session_and_are_chosen_in_settings() -> Result<(), String> {
    let bench = Bench::new("options");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("id:settings >> text:/^Agents$/")?;
    app.wait_for("label:Model: Default")?;
    app.wait_for("label:Mode: Ask first")?;
    assert_eq!(app.screen().count("text:/shows here once Gannet has heard from it/")?, 0);
    app.press("label:Model: Default")?;
    app.wait_for("text:/^Slower, for hard work$/")?;
    assert_eq!(app.screen().count("text:/^As it is/")?, 0);
    app.press("label:Model: Large")?;
    app.wait_for_gone("text:/^Slower, for hard work$/", GONE)?;
    app.wait_for("label:Model: Large")?;
    assert_eq!(app.screen().count("label:Model: Default")?, 0);
    Ok(())
}

#[test]
fn a_session_chooses_among_its_agents_settings_from_the_line() -> Result<(), String> {
    let bench = Bench::new("per-session");
    let _host = bench.host_with_agent();
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.press("label:New session")?;
    app.wait_for(AGENT)?;
    app.press(AGENT)?;
    app.wait_for("text:/^For the next session$/")?;
    assert_eq!(app.screen().count("label:Pinned models")?, 0, "with one agent there is none to choose");
    app.wait_for("label:Default, chosen")?;
    app.wait_for("label:Large")?;
    app.wait_for("label:Mode: Ask first")?;
    app.press("label:Plan only")?;
    app.wait_for("label:Mode: Plan only")?;
    app.press_key("Escape")?;
    say(&mut app, "Plan the next step")?;
    app.wait_for("text:/^Set to: model default, mode plan\\.$/")?;
    app.press(AGENT)?;
    app.wait_for("text:/^For this session$/")?;
    app.wait_for("label:Mode: Plan only")?;
    app.wait_for("label:Large")?;
    Ok(())
}

const AGENT: &str = "label:/^Agent: /";

#[test]
fn the_to_dos_of_a_running_turn_sit_above_the_line_and_stay_in_the_turn_once_it_ends() -> Result<(), String> {
    let bench = Bench::new("todos");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Make a plan and go slow")?;
    app.wait_for("id:todos")?;
    app.wait_for("label:/^To-dos, 2 of 3 done. Show the to-dos$/")?;
    app.wait_for("text:/^Run the tests$/")?;
    app.press("label:/^To-dos, 2 of 3 done/")?;
    app.wait_for("text:/^Fix the Tuesday times$/")?;
    app.press(STOP)?;
    app.wait_for("Stopped by you.")?;
    app.wait_for("label:/^To-dos, 2 of 3 done. Show the to-dos$/")?;
    app.wait_for("id:todos >> text:/^To-dos$/")?;
    assert_eq!(app.screen().count("id:todos")?, 1, "the turn keeps its to-dos, the dock lets them go");
    Ok(())
}

#[test]
fn the_steps_a_session_was_left_showing_show_again_when_it_is_opened_again() -> Result<(), String> {
    let bench = Bench::new("unfolded");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for(FOLDED)?;
    app.press(FOLDED)?;
    app.wait_for("Reading what you asked")?;
    app.press("label:New session")?;
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Gannet heard: “The second thing”/")?;
    app.wait_for(FOLDED)?;
    assert_eq!(app.screen().count("Reading what you asked")?, 0, "the other session's steps stay folded");
    app.press("id:inbox >> The first thing")?;
    app.wait_for("text:/Gannet heard: “The first thing”/")?;
    app.wait_for("Reading what you asked")?;
    app.wait_for("Finding none connected yet")?;
    Ok(())
}

#[test]
fn what_is_typed_stays_with_its_session_and_a_new_session_starts_empty() -> Result<(), String> {
    let bench = Bench::new("unsent");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.type_text(LINE, "Half a thought")?;
    app.press("label:New session")?;
    app.wait_for("text:/^\u{200b}?Say what you want/")?;
    assert_eq!(app.screen().count("Half a thought")?, 0, "a new session starts with nothing typed");
    app.type_text(LINE, "Something new")?;
    app.press("id:inbox >> The first thing")?;
    app.wait_for("Half a thought")?;
    assert_eq!(app.screen().count("Something new")?, 0);
    app.press("label:New session")?;
    app.wait_for("Something new")?;
    assert_eq!(app.screen().count("Half a thought")?, 0);
    Ok(())
}

#[test]
fn the_agents_commands_follow_a_slash_and_what_is_said_while_it_works_goes_into_its_turn() -> Result<(), String> {
    let bench = Bench::new("steers");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/re")?;
    app.wait_for("label:Use /review")?;
    assert_eq!(app.screen().count("label:Use /compact")?, 0);
    app.press("label:Use /review")?;
    app.wait_for_gone("label:Use /review", GONE)?;
    say(&mut app, "slow")?;
    app.wait_for("text:/^\\/review slow$/")?;
    app.wait_for(STOP)?;
    say(&mut app, "Then tidy up")?;
    app.wait_for("text:/Heard while working: Then tidy up/")?;
    assert_eq!(app.screen().count("text:/^Next, once this turn ends$/")?, 0);
    assert_eq!(app.screen().count("Then tidy up")?, 1, "what was said sits in the turn it was said in");
    assert_eq!(app.screen().count(FOLDED)?, 3, "the work before what was said and after it fold on either side");
    Ok(())
}

#[test]
fn the_arrow_keys_choose_among_the_agents_commands_and_return_takes_the_chosen_one() -> Result<(), String> {
    let bench = Bench::new("arrows");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    app.type_text(LINE, "/")?;
    app.wait_for("label:Use /review")?;
    app.press_key("down")?;
    app.press_key("down")?;
    app.press_key("up")?;
    app.press_key("return")?;
    app.wait_for_gone("label:Use /compact", GONE)?;
    app.type_text(LINE, "the notes")?;
    app.press("label:Send")?;
    app.wait_for("text:/^\\/review the notes$/")?;
    Ok(())
}

#[test]
fn what_is_said_to_an_agent_that_cannot_hear_it_mid_turn_waits_its_turn() -> Result<(), String> {
    let bench = Bench::new("waits");
    let _host = bench.host(1200);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    app.wait_for(STOP)?;
    say(&mut app, "Then tidy up")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.press("label:Take back \u{201c}Then tidy up\u{201d}")?;
    app.wait_for_gone("text:/^Next, once this turn ends$/", GONE)?;
    say(&mut app, "Afterwards")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.press(STOP)?;
    app.wait_for("text:/^Waiting to be sent$/")?;
    app.press("text:/^Send now$/")?;
    app.wait_for_gone("text:/^Waiting to be sent$/", GONE)?;
    app.wait_for("text:/Gannet heard: \u{201c}Afterwards\u{201d}/")?;
    Ok(())
}

#[test]
fn a_queued_attachment_error_is_shown_beside_the_retry_action() -> Result<(), String> {
    let bench = Bench::new("queue-error");
    let _host = bench.host(300);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    app.wait_for(STOP)?;
    let file = bench.home.join("notes.txt");
    let followup = gannet_proto::Saying {
        session: Some(gannet_proto::SessionId("w1".into())),
        text: "Read the notes".into(),
        files: vec![file.to_string_lossy().into_owned()],
        ..Default::default()
    };
    let answer = gannet_client::ask_once(&bench.home, gannet_proto::Call::Send(followup))?;
    assert!(answer["held"].is_string());
    app.wait_for("text:/notes.txt is not there to attach/")?;
    app.wait_for("label:Take back “Read the notes”")?;
    std::fs::write(file, "notes").unwrap();
    app.press("text:/^Send now$/")?;
    app.wait_for_gone("text:/notes.txt is not there to attach/", GONE)?;
    app.wait_for("text:/Gannet heard: “Read the notes”/")?;
    Ok(())
}

#[test]
fn a_device_paired_with_one_computer_comes_to_see_the_computer_that_one_is_paired_with() -> Result<(), String> {
    let bench = Bench::new("vouched");
    let _elsewhere = Elsewhere::new();
    let mac_home = bench.home.join("mac");
    let _mac = linked_host(&mac_home);
    let (mac_own, mac_heard) = device(&mac_home, None);
    let pc_home = std::env::temp_dir().join(format!("mf-app-vouch-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&mac_home, &long, "The Mac", true)?;
    let mut app = bench.app(PANES);
    app.wait_for("Pair with your computer")?;
    app.open_with_url(&invited(&mac_own, &mac_heard)?.1)?;
    app.wait_for("Nothing here yet")?;
    app.wait_for("text:/^This device now sees The studio PC too\\.$/")?;
    app.press("label:/^Where: No folder, on /")?;
    app.press("id:where-device")?;
    app.press("label:The studio PC")?;
    app.wait_for("label:Where: No folder, on The studio PC")?;
    done_choosing(&mut app)?;
    say(&mut app, "Look around the PC")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

/// The system's bar is over the screen: it hides above it, its buttons too.
fn bar_shows(screen: &nsh_testing::Screen) -> bool {
    let new = screen.layout("label:New session").ok().flatten();
    new.is_some_and(|new| new.bounds.origin.y.0 >= 0.0)
}

fn on_its_side(width: f32, height: f32) -> Headless {
    let mut config = EngineConfig::new(Root::of::<gannet::App>().links_json(include_str!("../../nsh.json")));
    config.viewport = Size::new(Points(width), Points(height));
    let (side, foot) = (Points(62.0), Points(21.0));
    config.environment.safe_area = nsh_core::Edges { top: Points(0.0), right: side, bottom: foot, left: side };
    Headless::start(config).unwrap()
}

#[test]
fn a_phone_on_its_side_has_panes_only_where_they_fit_and_its_bar_steps_aside_for_the_keyboard() -> Result<(), String> {
    let bench = Bench::new("on-its-side");
    let _host = bench.host(5);
    let mut phone = on_its_side(874.0, 402.0);
    phone.wait_for("Nothing here yet")?;
    say(&mut phone, "The first thing")?;
    phone.wait_for(FOLDED)?;
    assert_eq!(phone.screen().count("id:inbox")?, 0);
    phone.set_environment("the keyboard comes up", |e| e.keyboard_height = Points(196.0))?;
    phone.wait_until("the bar to step aside", GONE, |screen| !bar_shows(screen))?;
    let line = phone.screen().layout(LINE)?.ok_or("the Line is not there")?;
    assert!(line.bounds.origin.y.0 >= 0.0 && !line.clipped);
    phone.set_environment("the keyboard goes", |e| e.keyboard_height = Points(0.0))?;
    phone.wait_until("the bar to come back", GONE, bar_shows)?;
    let mut larger = on_its_side(956.0, 440.0);
    larger.wait_for("id:inbox")?;
    larger.set_environment("the keyboard comes up", |e| e.keyboard_height = Points(196.0))?;
    larger.settle();
    larger.wait_for("label:New session")?;
    Ok(())
}

#[test]
fn on_a_mac_reopening_from_the_dock_brings_back_a_closed_window_with_its_session() -> Result<(), String> {
    let bench = Bench::new("dock-reopen");
    let _host = bench.host(5);
    let mut app = bench.on(nsh_core::platform::Os::MacOs, PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Keep this open")?;
    app.wait_for(FOLDED)?;
    assert_eq!(app.window_ids()?, vec!["main"]);

    app.press_window_close("main")?;
    assert!(app.window_ids()?.is_empty(), "closing the window removes it");
    assert!(!app.quit(), "on macOS closing the window keeps Gannet running in the Dock");

    app.reopen()?;
    assert_eq!(app.window_ids()?, vec!["main"], "clicking the Dock icon opens the window again");
    app.wait_for(FOLDED)?;
    app.wait_for("text:/^Keep this open/")?;

    // Closing and reopening again works repeatedly, and reopening while open keeps the window.
    app.press_window_close("main")?;
    assert!(app.window_ids()?.is_empty());
    app.reopen()?;
    assert_eq!(app.window_ids()?, vec!["main"]);
    app.wait_for(FOLDED)?;
    app.reopen()?;
    assert_eq!(app.window_ids()?, vec!["main"]);

    let mut windows = bench.on(nsh_core::platform::Os::Windows, PANES);
    windows.wait_for("id:inbox")?;
    windows.press_window_close("main")?;
    assert!(windows.quit(), "closing the last window on Windows still quits the app");
    Ok(())
}

#[test]
fn switching_devices_in_the_where_picker_keeps_the_home_page_mounted_without_layout_animation() -> Result<(), String> {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use nsh_core::MountItem;

    let bench = Bench::new("where-switch");
    let _host = linked_host(&bench.home);
    let (own, _heard) = device(&bench.home, None);
    let local = bench.home.join("local-app");
    std::fs::create_dir_all(&local).unwrap();
    asked(&own, gannet_proto::Call::AddProject { path: local.to_string_lossy().into_owned() })?;

    let pc_home = std::env::temp_dir().join(format!("mf-app-where-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, gannet_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let build = pc_home.join("windows-build");
    std::fs::create_dir_all(&build).unwrap();
    asked(&pc_own, gannet_proto::Call::AddProject { path: build.to_string_lossy().into_owned() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    gannet_client::join(&bench.home, &long, HERE, true)?;

    let mut app = bench.app(PANES);
    app.wait_for("text:/^Recent projects$/")?;
    app.wait_for("label:Where: local-app")?;

    let watching = Arc::new(AtomicBool::new(false));
    let animated = Arc::new(AtomicBool::new(false));
    let watch = watching.clone();
    let saw_animation = animated.clone();
    app.observe(move |_, batch| {
        if !watch.load(Ordering::Relaxed) {
            return;
        }
        for item in &batch.items {
            if let MountItem::LayoutAnimation(animation) = item
                && animation.update.is_some()
            {
                saw_animation.store(true, Ordering::Relaxed);
            }
        }
    });

    let home_id = app.screen().id("text:/^Recent projects$/")?;

    // Switch from this computer to The studio PC inside the Where picker.
    app.press("label:Where: local-app")?;
    app.press("id:where-device")?;
    app.wait_for("label:The studio PC")?;
    animated.store(false, Ordering::Relaxed);
    watching.store(true, Ordering::Relaxed);
    app.press("label:The studio PC")?;
    app.wait_for("label:windows-build")?;
    watching.store(false, Ordering::Relaxed);
    assert_eq!(
        app.screen().id("text:/^Recent projects$/")?,
        home_id,
        "switching devices on the home screen must not remount the home page"
    );
    assert!(
        !animated.load(Ordering::Relaxed),
        "switching devices in the Where picker must not trigger a layout update animation"
    );

    // Switch back to this computer and verify the same invariants.
    app.press("id:where-device")?;
    app.wait_for(&format!("label:{HERE}"))?;
    animated.store(false, Ordering::Relaxed);
    watching.store(true, Ordering::Relaxed);
    app.press(&format!("label:{HERE}"))?;
    app.wait_for("label:local-app")?;
    watching.store(false, Ordering::Relaxed);
    assert_eq!(
        app.screen().id("text:/^Recent projects$/")?,
        home_id,
        "switching back to this computer on the home screen must not remount the home page"
    );
    assert!(
        !animated.load(Ordering::Relaxed),
        "switching back in the Where picker must not trigger a layout update animation"
    );

    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}
