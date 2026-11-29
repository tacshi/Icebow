//! The home screen against a real host: the app headless, and a daemon inside this process, on
//! the same way in the two use when a person runs them (a socket, or loopback on Windows).

use std::{
    path::PathBuf,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;
use ternd::{Config, Running};

const GONE: Duration = Duration::from_secs(3);

/// The app finds its host through `TERN_HOME`, which the whole process shares.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// One test's host folder, and its turn to use the process's environment.
struct Bench {
    home: PathBuf,
    _turn: MutexGuard<'static, ()>,
}

impl Bench {
    fn new(name: &str) -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Short enough for a socket's path.
        let home = std::env::temp_dir().join(format!("mf-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // SAFETY: tests that read or write the environment hold `ONE_AT_A_TIME`.
        unsafe { std::env::set_var("TERN_HOME", &home) };
        // The app starts a host wherever it finds none. A test's host is its own to start, so
        // the app is given no program to start one with, unless the test gives it one.
        // SAFETY: as above.
        unsafe { std::env::set_var("TERN_DAEMON", home.join("no-such-program")) };
        Self { home, _turn: turn }
    }

    /// A host whose stand-in agent takes `pace_ms` over each step.
    fn host(&self, pace_ms: u64) -> Running {
        ternd::start(Config {
            home: self.home.clone(),
            pace: Duration::from_millis(pace_ms),
            agent: None,
            agents: Vec::new(),
            editors: Vec::new(),
            tool: None,
            link: false,
            relays: Some(tern_link::Relays::Off),
        })
        .unwrap()
    }

    /// A folder on the host, added as a project by another device.
    fn project(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        let other = tern_client::Client::connect(tern_client::Host::Here(self.home.clone()), |_| {});
        let added = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            other.ask(tern_proto::Call::AddProject { path: folder.to_string_lossy().into_owned() })
        });
        assert!(added, "the host never heard the other device");
    }

    /// A repository with one commit, added to the host as the project `name`.
    fn repository(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let git = |args: &[&str]| {
            let done = std::process::Command::new("git")
                .arg("-C")
                .arg(&folder)
                .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
        };
        git(&["init", "--quiet"]);
        std::fs::write(folder.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
        git(&["add", "--all"]);
        git(&["commit", "--quiet", "-m", "first"]);
        self.project(name);
    }

    /// A host whose agent is the daemon's scripted one, which asks to be allowed things. Cargo
    /// builds it with the workspace's tests.
    fn host_with_agent(&self) -> Running {
        let agent = Some(vec![built("examples/scripted_agent").to_string_lossy().into_owned()]);
        // Its one editor writes down what it is asked to open, a thing a line: no real editor is
        // started here. A shell's script, or on Windows a batch file.
        std::fs::create_dir_all(&self.home).unwrap();
        let command = if cfg!(windows) {
            let script = self.home.join("editor.cmd");
            let lines = [
                // Where it writes is kept before it starts: `shift` moves the script's own name too.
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
        let quill = ternd::Editor { id: "quill".into(), name: "Quill".into(), command, at_line: Some("--goto".into()) };
        ternd::start(Config {
            home: self.home.clone(),
            pace: Duration::ZERO,
            agent,
            agents: Vec::new(),
            editors: vec![quill],
            tool: None,
            link: false,
            relays: Some(tern_link::Relays::Off),
        })
        .unwrap()
    }

    fn app(&self, width: f32) -> Headless {
        Headless::start(EngineConfig {
            viewport: Size::new(Points(width), Points(800.0)),
            // The links the app claims are its settings' own, as in the app a person runs.
            ..EngineConfig::new(Root::of::<tern::App>().links_json(include_str!("../../nsh.json")))
        })
        .unwrap()
    }

    /// The app as a Mac runs it: what only a computer does (files let go over a window) is
    /// there to try.
    fn mac(&self, width: f32) -> Headless {
        let mut config = EngineConfig::new(Root::of::<tern::App>().links_json(include_str!("../../nsh.json")));
        config.viewport = Size::new(Points(width), Points(800.0));
        config.environment.os = nsh_core::platform::Os::MacOs;
        Headless::start(config).unwrap()
    }
}

/// A window with one column, and one with two panes.
const COLUMN: f32 = 700.0;
const PANES: f32 = 1100.0;

/// The Line's field, whatever it invites just now.
const LINE: &str = "label:Say what you want";

/// The Line's button while a turn is going and nothing is typed.
const STOP: &str = "label:/^Stop$/";

fn say(app: &mut Headless, words: &str) -> Result<(), String> {
    app.type_text(LINE, words)?;
    app.press("label:Send")
}

/// Words in the process's environment for as long as this is kept, and gone with it.
struct Told(Vec<&'static str>);

impl Told {
    fn that(words: &[(&'static str, &std::ffi::OsStr)]) -> Self {
        for (name, value) in words {
            // SAFETY: tests that read or write the environment hold `ONE_AT_A_TIME`.
            unsafe { std::env::set_var(name, value) };
        }
        Self(words.iter().map(|(name, _)| *name).collect())
    }
}

impl Drop for Told {
    fn drop(&mut self) {
        for name in &self.0 {
            // SAFETY: as above.
            unsafe { std::env::remove_var(name) };
        }
    }
}

/// A program cargo built beside the tests, by its name (`.exe` on Windows).
fn built(name: &str) -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let found = tests.ancestors().map(|above| above.join(&name)).find(|program| program.is_file());
    found.unwrap_or_else(|| panic!("{name} is built: cargo build --workspace --examples"))
}

/// A host the app started, ended when the test is over however it went.
struct Started(PathBuf);

impl Started {
    /// The host's program as the app runs it: `ternd` itself, by way of a script that writes
    /// down which process became the host, from what `ternd start` says, so that the test can
    /// end it. The host reaches no relay, and its agent is the scripted one.
    fn program(bench: &Bench) -> (Self, PathBuf, Told) {
        std::fs::create_dir_all(&bench.home).unwrap();
        let process = bench.home.join("host.pid");
        let (ternd, written) = (built("ternd"), process.display());
        #[cfg(unix)]
        let script = {
            let script = bench.home.join("host.sh");
            let runs = format!(
                "#!/bin/sh\ntold=$('{}' \"$@\") || exit $?\n\
                 echo \"$told\" | sed -n 's/.*(process \\([0-9]*\\)).*/\\1/p' > '{written}'\necho \"$told\"\n",
                ternd.display(),
            );
            std::fs::write(&script, runs).unwrap();
            std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            script
        };
        // A batch file, which keeps what `ternd start` said in a file of its own to read it.
        #[cfg(windows)]
        let script = {
            let script = bench.home.join("host.cmd");
            let runs = [
                "@echo off".to_owned(),
                format!("\"{}\" %* > \"%~dp0host.told\"", ternd.display()),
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
        let told = Told::that(&[("TERN_RELAY", "off".as_ref()), ("TERN_AGENT", agent.as_os_str())]);
        (Self(process), script, told)
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        if let Ok(process) = std::fs::read_to_string(&self.0) {
            // Windows sends no signal to a program with no window: the host, and its agents, end
            // at once.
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
    let _given = Told::that(&[("TERN_DAEMON", program.as_os_str())]);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    app.wait_for_gone("Starting…", GONE)?;
    // Nothing on the way asked for a terminal, or for a press.
    assert_eq!(app.screen().count("ternd serve")?, 0);
    assert_eq!(app.screen().count("text:/^Try again$/")?, 0);
    Ok(())
}

#[test]
fn a_host_that_did_not_start_says_why_and_is_started_again_at_a_press() -> Result<(), String> {
    let bench = Bench::new("again");
    // The bench gives the app no program to start a host with.
    let mut app = bench.app(COLUMN);
    app.wait_for("Tern’s host did not start")?;
    app.wait_for("text:/^Tern could not find its host/")?;
    app.wait_for("Not running")?;
    let (_started, program, _told) = Started::program(&bench);
    let _given = Told::that(&[("TERN_DAEMON", program.as_os_str())]);
    app.press("text:/^Try again$/")?;
    app.wait_for("Nothing here yet")?;
    app.wait_for_gone("Not running", GONE)?;
    Ok(())
}

#[test]
fn with_no_host_the_screen_says_so_and_finds_one_when_it_starts() -> Result<(), String> {
    let bench = Bench::new("none");
    let mut app = bench.app(COLUMN);
    app.wait_for("Tern’s host did not start")?;
    app.wait_for("Not running")?;
    // What is typed has nowhere to go yet, and stays.
    app.type_text("text:Say what you want…", "Tidy the changelog")?;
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
    let _host = bench.host(60);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the changelog")?;
    app.wait_for("Tidy the changelog")?;
    app.wait_for("No folder")?;
    // The session a person just started is open: its steps show as they happen.
    app.wait_for("Reading what you asked >> nth=0")?;
    app.wait_for("Finding none connected yet >> nth=0")?;
    app.wait_for("text:/^Nothing was done: no agent is connected/")?;
    app.wait_for("Just now")?;
    // Finished: nothing left to stop, and the Line is empty, ready to hear more about this session.
    app.wait_for_gone(STOP, GONE)?;
    app.wait_for("text:Say more…")?;
    Ok(())
}

#[test]
fn stop_ends_a_running_session() -> Result<(), String> {
    let bench = Bench::new("stop");
    let _host = bench.host(3000);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Something long")?;
    app.wait_for("Working")?;
    // While it runs and nothing is typed, the Line's button stops it.
    app.press(STOP)?;
    app.wait_for("Stopped by you.")?;
    app.wait_for_gone(STOP, GONE)?;
    // Back at the list, the group is still there, and now holds nothing.
    app.press("label:Back to sessions")?;
    app.wait_for("Nothing is running")?;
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
    // In the list it is a row: one sentence, no steps, and no way back to anywhere.
    assert_eq!(app.screen().count("Reading what you asked")?, 0);
    assert_eq!(app.screen().count("label:Back to sessions")?, 0);
    // All of the row is pressed, its sentence as much as its title.
    app.press("text:/^Nothing was done/")?;
    app.wait_for("Reading what you asked")?;
    app.wait_for("Finding none connected yet")?;
    // The open session has the list's place: the list's own words are gone.
    assert_eq!(app.screen().count("Nothing is running")?, 0);
    // The bar has the way back. Looked at and left, the session is settled.
    app.press("label:Back to sessions")?;
    app.wait_for_gone("Reading what you asked", GONE)?;
    app.wait_for("Nothing is running")?;
    app.wait_for("label:Settled: 1, folded")?;
    Ok(())
}

#[test]
fn when_the_host_goes_its_sessions_stay_and_the_line_waits() -> Result<(), String> {
    let bench = Bench::new("gone");
    let host = bench.host(5);
    let mut app = bench.app(COLUMN);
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
    app.wait_for("label:Send")?;
    assert_eq!(app.screen().count("label:Talk")?, 0);
    say(&mut app, "From a narrow window")?;
    app.wait_for("text:/^Nothing was done/")?;
    Ok(())
}

#[test]
fn the_bar_names_the_open_session_and_plus_starts_a_new_one() -> Result<(), String> {
    let bench = Bench::new("bar");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    // With no session open the bar carries the app's name.
    app.wait_for("text:Tern")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    // The session just started is open: its title is in the bar as well as on its row.
    assert_eq!(app.screen().count("The first thing")?, 2);
    app.wait_for("text:Say more…")?;
    app.press("label:New session")?;
    app.wait_for("text:Say what you want…")?;
    // Looked at and left, the first session is settled: it folds away, and unfolds when asked.
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("The first thing")?, 0);
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Tern heard: “The second thing”/")?;
    assert_eq!(app.screen().count("The second thing")?, 2);
    // Back at the list both are looked at and left.
    app.press("label:Back to sessions")?;
    app.press("label:Settled: 2, folded")?;
    app.wait_for("label:Settled: 2, shown")?;
    assert_eq!(app.screen().count("The first thing")?, 1);
    Ok(())
}

#[test]
fn saying_more_continues_the_open_session() -> Result<(), String> {
    let bench = Bench::new("more");
    // Slow enough that the first turn is still going while more is typed.
    let _host = bench.host(1200);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    // While it is going, what is said waits under it for the turn to end.
    app.wait_for("Working")?;
    // Its button stops the turn until something is typed, and then sends it.
    app.wait_for(STOP)?;
    say(&mut app, "Shorter, please")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    // Once the turn ends it is sent: it heads the steps that follow, and the same session answers.
    app.wait_for_gone("text:/^Next, once this turn ends$/", Duration::from_secs(10))?;
    app.wait_for("text:/Tern heard: “Shorter, please”/")?;
    assert_eq!(app.screen().count("Shorter, please")?, 1);
    assert_eq!(app.screen().count("Draft the notes")?, 2);
    Ok(())
}

#[test]
fn a_project_is_ticked_in_the_line_and_the_session_runs_in_it() -> Result<(), String> {
    let bench = Bench::new("place");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    app.wait_for("label:Where: No folder")?;
    bench.project("storefront");
    app.press("label:Where: No folder")?;
    app.wait_for("Where to work")?;
    app.press("label:storefront")?;
    app.wait_for("label:storefront, chosen")?;
    app.wait_for("label:Where: storefront")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    // The session says where it ran, and the Line now says where this session runs.
    assert!(app.screen().count("text:storefront")? >= 2);
    assert_eq!(app.screen().count("text:No folder")?, 0);
    Ok(())
}

#[test]
fn a_project_is_forgotten_from_the_picker() -> Result<(), String> {
    let bench = Bench::new("forget");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    bench.project("storefront");
    app.press("label:Where: No folder")?;
    app.wait_for("label:storefront")?;
    app.press("label:Remove storefront")?;
    app.wait_for_gone("label:storefront", GONE)?;
    app.wait_for("text:/^No projects yet/")?;
    // Its folder is as it was.
    assert!(bench.home.join("code/storefront/.git").is_dir());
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
    // Its title is in the bar, on its row in the inbox, and at the head of its pane.
    assert_eq!(app.screen().count("The first thing")?, 3);
    app.wait_for("Nothing is running")?;
    // The list folds away and comes back.
    app.press("label:Hide the list of sessions")?;
    app.wait_for("label:Show the list of sessions")?;
    app.press("label:Show the list of sessions")?;
    app.wait_for("label:Hide the list of sessions")?;
    // With none open the pane says what the Line is for, and the session left is settled: folded
    // away in the list, and still on the pane as the one to go back to.
    app.press("label:New session")?;
    app.wait_for("Say what you want")?;
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("The first thing")?, 1);
    app.press("label:Settled: 1, folded")?;
    app.wait_for("label:Settled: 1, shown")?;
    assert_eq!(app.screen().count("The first thing")?, 2);
    // Its row in the list opens it in the pane again.
    app.press("id:inbox >> The first thing")?;
    app.wait_for("Reading what you asked")?;
    assert_eq!(app.screen().count("The first thing")?, 3);
    Ok(())
}

/// The bar's way back and forward on a computer.
const BACK: &str = "label:Back";
const FORWARD: &str = "label:Forward";

/// Waits until the open session is the one titled `title`: in the bar, on its row and at the
/// head of its pane.
fn open_is(app: &mut Headless, title: &'static str) -> Result<(), String> {
    app.wait_until(title, GONE, |screen| screen.count(title).unwrap_or(0) == 3)
}

#[test]
fn on_a_computer_the_bar_goes_back_and_forward_through_what_was_open() -> Result<(), String> {
    let bench = Bench::new("ways");
    let _host = bench.host(5);
    let mut app = bench.mac(PANES);
    app.wait_for("Nothing here yet")?;
    // Nothing has been open yet: there is nowhere to go either way.
    assert!(!app.screen().enabled(BACK)? && !app.screen().enabled(FORWARD)?);
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    app.press("label:New session")?;
    app.wait_for("text:Say what you want…")?;
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Tern heard: “The second thing”/")?;
    open_is(&mut app, "The second thing")?;
    assert!(!app.screen().enabled(FORWARD)?);
    // Back goes to none open, as it was before the second was started, and then to the first.
    app.press(BACK)?;
    app.wait_for("text:Say what you want…")?;
    app.press(BACK)?;
    open_is(&mut app, "The first thing")?;
    app.wait_for("text:Say more…")?;
    // Forward goes the other way, by its button or its key, to where it went back from.
    app.press(FORWARD)?;
    app.wait_for("text:Say what you want…")?;
    app.press_key("mod+]")?;
    open_is(&mut app, "The second thing")?;
    app.wait_until("forward to be spent", GONE, |screen| !screen.enabled(FORWARD).unwrap_or(true))?;
    app.press_key("mod+[")?;
    app.wait_for("text:Say what you want…")?;
    // Somewhere new from there forgets what was ahead of it: the first, from those to go back to.
    app.press("The first thing")?;
    open_is(&mut app, "The first thing")?;
    app.wait_until("forward to be spent", GONE, |screen| !screen.enabled(FORWARD).unwrap_or(true))?;
    // Settings lies over the sessions: back closes it, as its own back arrow does, and forward
    // waits until it is closed.
    app.press("label:Settings")?;
    app.wait_for("label:Close Settings")?;
    assert!(!app.screen().enabled(FORWARD)?);
    app.press(BACK)?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    open_is(&mut app, "The first thing")?;
    Ok(())
}

/// A mouse's own back or forward button pressed over the window, as the desktop platforms
/// report it: the back button's press is the system's way back first (`Headless::back`, where
/// anything takes it), and either is heard as it is let go of.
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
    app.wait_for("text:Say what you want…")?;
    mouse(&mut app, nsh_core::MouseButton::Forward)?;
    open_is(&mut app, "The first thing")?;
    // Over Settings, back closes it first, and forward waits until it is closed.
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
    // One arrow back: the bar's, which goes through what was open.
    assert_eq!(app.screen().count("label:Back to sessions")?, 0);
    app.press(BACK)?;
    app.wait_for("Nothing is running")?;
    app.wait_for("label:Settled: 1, folded")?;
    app.press(FORWARD)?;
    app.wait_for("text:Say more…")?;
    app.wait_for("Reading what you asked")?;
    // The mouse's buttons go the same ways, once each: back to the list, and forward into the
    // session again.
    mouse(&mut app, nsh_core::MouseButton::Back)?;
    app.wait_for("Nothing is running")?;
    app.wait_until("forward to be there", GONE, |screen| screen.enabled(FORWARD).unwrap_or(false))?;
    mouse(&mut app, nsh_core::MouseButton::Forward)?;
    app.wait_for("Reading what you asked")?;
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
    // Its row, once its host has had it settled for being left, unfolded first.
    let reopen = |app: &mut Headless| -> Result<(), String> {
        app.wait_for("label:/^Settled: 1, (folded|shown)$/")?;
        if app.screen().count("label:Settled: 1, folded")? > 0 {
            app.press("label:Settled: 1, folded")?;
        }
        app.press("text:/^Nothing was done/")?;
        app.wait_for("Reading what you asked")
    };
    app.press("text:/^Nothing was done/")?;
    app.wait_for("Reading what you asked")?;
    // Out of what lies over the session first, then out of the session.
    app.press("label:Settings")?;
    app.wait_for("label:Close Settings")?;
    app.press_key("escape")?;
    app.wait_for_gone("label:Close Settings", GONE)?;
    app.wait_for("Reading what you asked")?;
    app.press_key("escape")?;
    app.wait_for("Nothing is running")?;
    app.wait_for_gone("Reading what you asked", GONE)?;
    // Where the list stands beside the session, Escape leaves the session open; narrow again,
    // it leaves it for the list.
    reopen(&mut app)?;
    app.set_viewport(Size::new(Points(PANES), Points(800.0)))?;
    open_is(&mut app, asked)?;
    app.press_key("escape")?;
    app.settle();
    open_is(&mut app, asked)?;
    app.set_viewport(Size::new(Points(COLUMN), Points(800.0)))?;
    app.wait_for("Reading what you asked")?;
    app.press_key("escape")?;
    app.wait_for("Nothing is running")?;
    // While something is being typed, Escape is the Line's.
    reopen(&mut app)?;
    app.type_text(LINE, "Not yet sent")?;
    app.press_key("escape")?;
    app.settle();
    app.wait_for("Reading what you asked")?;
    Ok(())
}

#[test]
fn with_no_session_open_a_wide_window_offers_what_to_go_back_to() -> Result<(), String> {
    let bench = Bench::new("home");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // A project is offered to start in before anything has been asked of the host.
    bench.project("storefront");
    app.wait_for("label:Work in storefront")?;
    app.press("label:Work in storefront")?;
    app.wait_for("label:Where: storefront")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    // Left, that session is settled and folded away in the list. The page with no session open
    // still has it, under the project it ran in, and its row leads back into it.
    app.press("label:New session")?;
    app.wait_for("text:/^Recent$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("Look around")?, 1);
    app.press("Look around")?;
    app.wait_for("text:Say more…")?;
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
    app.wait_for("text:Say what you want…")?;
    // Narrowed to one column and widened again, the bar still names the host and the app,
    // and the Line still says where the next request runs.
    for width in [COLUMN, PANES, COLUMN] {
        app.set_viewport(Size::new(Points(width), Points(800.0)))?;
        app.wait_for("label:/, choose a computer$/")?;
        app.wait_for("text:Tern")?;
        app.wait_for("text:No folder")?;
        app.wait_for("label:Settled: 1, folded")?;
    }
    Ok(())
}

#[test]
fn the_inbox_puts_what_is_running_under_working() -> Result<(), String> {
    let bench = Bench::new("groups");
    let _host = bench.host(1500);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // The list is there before anything is asked, and Working says that it holds nothing.
    app.wait_for("id:inbox >> Nothing is running")?;
    say(&mut app, "A slow one")?;
    // Working holds it while it runs.
    app.wait_for("id:inbox >> A slow one")?;
    assert_eq!(app.screen().count("Nothing is running")?, 0);
    app.press(STOP)?;
    app.wait_for("Nothing is running")?;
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
    // The session needs you: it says what its agent would run, and offers the agent's own choices.
    app.wait_for("text:/^Needs you$/ >> nth=0")?;
    app.wait_for("npm install lru-cache")?;
    app.wait_for("In no folder")?;
    // A choice for more than this once is short on its button, and whole under the choices.
    app.wait_for("text:/^Yes, always$/")?;
    app.wait_for("Yes, always: allow npm install commands in this folder")?;
    app.press("text:/^Yes$/")?;
    app.wait_for("I was told yes.")?;
    app.wait_for_gone("npm install lru-cache", GONE)?;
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
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.wait_for("label:tide-tables")?;
    app.press("label:tide-tables")?;
    app.wait_for("label:Where: tide-tables")?;
    say(&mut app, "Please note it")?;
    // What the turn changed is the session's result: how many files, and where.
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    // With the session open, where it runs is settled: the Line says it, and offers no choosing.
    app.wait_for("label:Runs in tide-tables")?;
    assert_eq!(app.screen().count("label:Where: tide-tables")?, 0);
    // It stands on the line that says where the session ran, and says only how many.
    app.wait_for("label:Changes, 2 files")?;
    app.wait_for("text:/^2 files$/")?;
    // It opens over the sessions, as the page the host serves, and closes back to them.
    app.press("label:Changes, 2 files")?;
    app.wait_for("label:Back to sessions")?;
    app.wait_for("2 files · tide-tables")?;
    // Until its page has loaded, which nothing here ever does, the frame says it is on its way.
    app.wait_for("Opening…")?;
    // It can be opened elsewhere: the browser until another place is chosen, and the host's
    // editors in a list beside it. Choosing one opens there and is what the button then says.
    app.wait_for("text:/^Open in Browser$/")?;
    // The browser is given the page's own address, by this device.
    app.press("text:/^Open in Browser$/")?;
    let opened = app.screen().opened_urls().last().cloned().unwrap_or_default();
    assert!(opened.starts_with("http://127.0.0.1:") && opened.contains("/open/"), "{opened}");
    app.press("label:Open somewhere else")?;
    app.wait_for("text:/^Quill$/")?;
    app.press("text:/^Quill$/")?;
    app.wait_for("text:/^Open in Quill$/")?;
    let opened = bench.home.join("opened.txt");
    let asked = (0..300).find_map(|_| {
        std::thread::sleep(Duration::from_millis(10));
        std::fs::read_to_string(&opened).ok().filter(|asked| asked.lines().count() >= 4)
    });
    let asked = asked.ok_or("the editor was never asked to open anything")?;
    // The project's folder, then each changed file where it first differs. Seen with one kind
    // of slash, as Windows writes a path with the other.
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
fn a_result_left_open_is_served_again_when_the_host_is_back() -> Result<(), String> {
    let bench = Bench::new("back");
    let host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Where: No folder")?;
    app.wait_for("label:tide-tables")?;
    app.press("label:tide-tables")?;
    app.wait_for("label:Where: tide-tables")?;
    say(&mut app, "Please note it")?;
    app.wait_for("label:Changes, 2 files")?;
    app.press("label:Changes, 2 files")?;
    app.wait_for("text:/^Open in Browser$/")?;
    // Where the page is, as the browser would be given it.
    let address = |app: &mut Headless| -> Result<String, String> {
        app.press("text:/^Open in Browser$/")?;
        Ok(app.screen().opened_urls().last().cloned().unwrap_or_default())
    };
    let before = address(&mut app)?;
    assert!(before.contains("/open/"), "{before}");
    // The host stops and starts again. What it served went with it, and the same Changes are
    // served somewhere new: the frame that was left open is told where, without being closed
    // and opened again.
    drop(host);
    app.wait_for("text:/^(Disconnected|Not running)$/")?;
    let _host = bench.host_with_agent();
    app.wait_for_gone("text:/^(Disconnected|Not running)$/", GONE)?;
    let after = (0..300).find_map(|_| {
        std::thread::sleep(Duration::from_millis(10));
        address(&mut app).ok().filter(|now| now.contains("/open/") && *now != before)
    });
    assert!(after.is_some(), "the open result was not asked for again: still {before}");
    Ok(())
}

/// A host that answers other devices, in a folder of its own beside the app's.
fn linked_host(home: &std::path::Path) -> Running {
    let config = Config {
        home: home.to_path_buf(),
        pace: Duration::from_millis(5),
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    };
    ternd::start(config).unwrap()
}

/// A device of the host at `home` that keeps what it hears: the host's own screen with `None`,
/// or one elsewhere that pairs with `code`.
fn device(
    home: &std::path::Path,
    code: Option<String>,
) -> (tern_client::Client, std::sync::mpsc::Receiver<tern_client::Update>) {
    let (heard, updates) = std::sync::mpsc::channel();
    let host = match code {
        None => tern_client::Host::Here(home.to_path_buf()),
        Some(code) => {
            tern_client::Host::Linked { home: home.to_path_buf(), code: Some(code), name: "Ada\u{2019}s phone".into() }
        }
    };
    let client = tern_client::Client::connect(host, move |update| drop(heard.send(update)));
    (client, updates)
}

#[test]
fn the_hosts_own_screen_adds_a_device_and_removes_it() -> Result<(), String> {
    let bench = Bench::new("devices");
    let _host = linked_host(&bench.home);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // The host's devices are under its computers, in the list the bar's computer opens.
    app.press("label:/, choose a computer$/")?;
    app.wait_for("text:/^No other devices yet/")?;
    // A code to give the new device, once: its digits to type, read one at a time to whoever
    // cannot see them, the same as a picture for its camera, and a long code only to copy, for
    // a computer on another network.
    app.press("text:/^Add a device/")?;
    app.wait_for("label:Pairing code, to scan")?;
    app.wait_for("label:/^Pairing code: [0-9]( [0-9]){7}$/")?;
    let digits = |app: &Headless| app.screen().texts().into_iter().find(|text| digits_shown(text)).map(str::to_owned);
    let first = digits(&app).ok_or("no digits were shown")?;
    assert_eq!(app.screen().count("text:/^tern1:/")?, 0);
    // Another code takes its place when asked for, once the host has announced it on the
    // network: most of a second on Windows.
    app.press("text:/^New code$/")?;
    app.wait_until("another code", GONE, |screen| {
        screen.texts().into_iter().find(|text| digits_shown(text)).is_some_and(|shown| shown != first)
    })?;
    app.press("text:/^Copy a long code$/")?;
    let code = app.screen().clipboard().unwrap_or_default().to_owned();
    assert!(code.starts_with("tern1:"), "{code}");
    // Opened on the host's own screen it does nothing but say where it belongs.
    app.open_with_url(&code)?;
    app.wait_for("text:/^That pairing code is for another device/")?;
    // The device that brings it is trusted, and here.
    let (phone, _heard) = device(&bench.home.join("phone"), Some(code));
    app.wait_for("text:/^Ada\u{2019}s phone$/")?;
    app.wait_for("text:/^Here now$/")?;
    // The code is spent, so it is no longer shown.
    app.wait_for("text:/^Add a device/")?;
    assert_eq!(app.screen().count("label:Pairing code, to scan")?, 0);
    // Its name in the list is a field: the host's owner gives it the name they know it by.
    app.clear("label:Device name")?;
    app.type_text("label:Device name", "The kitchen phone")?;
    app.submit("label:Device name")?;
    app.wait_for("label:Remove The kitchen phone")?;
    // It goes away, and is still trusted. Removed, it is not.
    drop(phone);
    app.wait_for("text:/^Away$/")?;
    app.press("label:Remove The kitchen phone")?;
    app.wait_for("text:/^No other devices yet/")?;
    Ok(())
}

/// The app as a device of a host elsewhere, for as long as this is kept.
struct Elsewhere;

impl Elsewhere {
    fn new() -> Self {
        // SAFETY: tests that read or write the environment hold `ONE_AT_A_TIME`.
        unsafe { std::env::set_var("TERN_REMOTE", "1") };
        Self
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { std::env::remove_var("TERN_REMOTE") };
    }
}

/// Whether `text` is a pairing code's digits as the host's screen shows them: `1234 5678`.
fn digits_shown(text: &str) -> bool {
    let (first, last) = text.split_once(' ').unwrap_or_default();
    [first, last].iter().all(|half| half.len() == 4 && half.bytes().all(|b| b.is_ascii_digit()))
}

/// Digits that are not `digits`, one off.
fn wrong(digits: &str) -> String {
    format!("{:08}", (digits.parse::<u32>().unwrap_or_default() + 1) % 100_000_000)
}

/// A pairing code, asked for as the host's own screen asks: its digits, and its long code.
fn invited(
    own: &tern_client::Client,
    heard: &std::sync::mpsc::Receiver<tern_client::Update>,
) -> Result<(String, String), String> {
    let asked = (0..300).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        own.ask(tern_proto::Call::Invite {})
    });
    if !asked {
        return Err("the host never heard its own screen".into());
    }
    let code = (0..300).find_map(|_| match heard.recv_timeout(Duration::from_millis(50)) {
        Ok(tern_client::Update::Invited(offered)) => Some((offered.code.digits().to_owned(), offered.long.to_text())),
        _ => None,
    });
    code.ok_or_else(|| "the host made no pairing code".into())
}

#[test]
fn a_device_with_no_host_pairs_with_a_code_and_sees_the_hosts_sessions() -> Result<(), String> {
    let bench = Bench::new("pair");
    let _elsewhere = Elsewhere::new();
    // The host is somewhere else: a folder of its own, reached over the link.
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let mut app = bench.app(COLUMN);
    // It has no host yet, and says how to get one. There is nobody to say anything to, so
    // the screen is the pairing and nothing else: no Line, no session to start.
    app.wait_for("Pair with your computer")?;
    assert_eq!(app.screen().count("label:/, choose a computer$/")?, 0);
    assert_eq!(app.screen().count(LINE)?, 0);
    assert_eq!(app.screen().count("label:New session")?, 0);
    // Scanning is offered where the build has a scanner: a phone's, not this computer's, which
    // may paste a long code instead.
    assert_eq!(app.screen().count("text:/^Scan$/")?, 0);
    assert!(!app.screen().enabled("text:/^Pair$/")?);
    // What is pasted and is no code is said not to be one.
    app.set_clipboard(Some("https://example.com".into()));
    app.press("text:/^Paste a long code$/")?;
    app.wait_for("text:/^There is no long code to paste/")?;
    // Digits that are not the host's are said to be wrong as soon as the last is typed.
    let (digits, _) = invited(&own, &heard)?;
    app.type_text("label:Pairing code", &wrong(&digits))?;
    app.wait_for("text:/^That is not the code the computer shows/")?;
    // The host's own digits pair it, and it is a device like any other.
    app.type_text("label:Pairing code", &digits)?;
    app.wait_for("Nothing here yet")?;
    // Paired, the host goes by its machine's name, which it says as it greets a device.
    let named = tern_link::machine_name().expect("this machine has a name");
    app.wait_for(&format!("text:{named}"))?;
    assert_eq!(app.screen().count("Your host")?, 0);
    app.wait_for("label:New session")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    // Devices are added on the host's own screen, not from here.
    assert_eq!(app.screen().count("label:Devices")?, 0);
    // Let go by its host, it has nothing of that host's left to show: not the session it had
    // open, only where a code goes, so that it can pair again.
    assert!(own.ask(tern_proto::Call::Devices {}));
    let listed = (0..300).find_map(|_| match heard.recv_timeout(Duration::from_millis(50)) {
        Ok(tern_client::Update::Devices(devices)) if !devices.is_empty() => Some(devices),
        _ => None,
    });
    let device = listed.ok_or("the host listed no device")?.remove(0).id;
    assert!(own.ask(tern_proto::Call::RemoveDevice { device }));
    app.wait_for("Pair with your computer")?;
    app.wait_for("label:Pairing code")?;
    assert_eq!(app.screen().count("Look around")?, 0);
    assert_eq!(app.screen().count(LINE)?, 0);
    Ok(())
}

#[test]
fn a_pairing_code_that_opens_the_app_pairs_a_device_with_no_host() -> Result<(), String> {
    let bench = Bench::new("scan");
    let _elsewhere = Elsewhere::new();
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let mut app = bench.app(COLUMN);
    app.wait_for("Pair with your computer")?;
    // The system hands the app the code as a link: what happens when a phone's camera reads
    // the QR code on the host's screen and its owner taps to open it. Nothing is typed.
    app.open_with_url(&format!("tern1:{}", invited(&own, &heard)?.0))?;
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    // A code met later moves nothing, a long code no more than the digits: the device has a
    // host, and keeps it.
    app.open_with_url(&invited(&own, &heard)?.1)?;
    app.wait_for("text:/^This device already has a host/")?;
    app.wait_for("Look around")?;
    Ok(())
}

#[test]
fn a_phone_adds_a_folder_of_its_computers_from_the_folders_that_computer_lists() -> Result<(), String> {
    let bench = Bench::new("browse");
    let _elsewhere = Elsewhere::new();
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let code = host_home.join("code");
    std::fs::create_dir_all(code.join("tide-tables/.git")).unwrap();
    std::fs::create_dir_all(code.join("notes")).unwrap();
    let digits = invited(&own, &heard)?.0;
    // One of its folders is a project already: the folder it is in is a place to begin from.
    assert!(own.ask(tern_proto::Call::AddProject { path: code.join("notes").to_string_lossy().into_owned() }));
    let mut app = bench.app(COLUMN);
    app.wait_for("Pair with your computer")?;
    app.open_with_url(&format!("tern1:{digits}"))?;
    app.wait_for("Nothing here yet")?;
    // The phone has no picker for its computer's files: it is shown that computer's folders.
    app.press("label:Where: No folder")?;
    app.wait_for("label:notes")?;
    app.press("text:/^Add a folder/")?;
    app.wait_for("Choose a folder")?;
    app.wait_for("text:/^Home$/")?;
    // A place is a folder like any other: in it, its folders, and back goes up.
    app.press("text:/^code$/")?;
    app.wait_for("text:/^tide-tables$/")?;
    app.wait_for("A project already")?;
    app.press("text:/^tide-tables$/")?;
    app.wait_for("No folders in here.")?;
    app.press("label:Back")?;
    app.wait_for("text:/^notes$/")?;
    app.press("text:/^tide-tables$/")?;
    // Added, it is a project, ticked for what is said next.
    app.press("text:/^Add tide-tables$/")?;
    app.wait_for("label:tide-tables, chosen")?;
    app.wait_for("label:Where: tide-tables")?;
    Ok(())
}

/// What a test saves goes in a folder of the test's own, for as long as this is kept: never
/// among a person's own downloads.
struct Downloads(PathBuf);

impl Downloads {
    fn in_bench(bench: &Bench) -> Self {
        let folder = bench.home.join("downloads");
        // SAFETY: tests that read or write the environment hold `ONE_AT_A_TIME`.
        unsafe { std::env::set_var("TERN_DOWNLOADS", &folder) };
        Self(folder)
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { std::env::remove_var("TERN_DOWNLOADS") };
    }
}

/// Asks a host something as its own screen does, once it is there to hear.
fn asked(own: &tern_client::Client, call: tern_proto::Call) -> Result<(), String> {
    let heard = (0..300).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        own.ask(call.clone())
    });
    if heard { Ok(()) } else { Err("the host never heard its own screen".into()) }
}

#[test]
fn settings_change_how_the_app_looks_its_icon_and_what_the_host_is_called() -> Result<(), String> {
    let bench = Bench::new("settings");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.wait_for("This computer, as your other devices know it.")?;
    // The name is kept by a button that waits for something to keep.
    assert!(!app.screen().enabled("text:/^Save$/")?);
    app.clear("label:Computer name")?;
    app.type_text("label:Computer name", "The studio Mac")?;
    app.press("text:/^Save$/")?;
    // How the app looks is this device's own, kept beside its key.
    app.press("text:/^Appearance$/")?;
    app.wait_for("How Tern looks on this device.")?;
    app.press("text:/^Dark$/")?;
    let kept = || std::fs::read_to_string(bench.home.join("prefs")).unwrap_or_default();
    assert_eq!(kept(), "appearance=dark\nicon=ink\n");
    // So is the icon the system shows for it, where the system lets an app choose one.
    let icon = if cfg!(any(target_os = "macos", target_os = "ios")) {
        app.wait_for("label:Ink, chosen")?;
        app.press("label:Sea")?;
        app.wait_for("label:Sea, chosen")?;
        assert_eq!(kept(), "appearance=dark\nicon=sea\n");
        "sea"
    } else {
        assert_eq!(app.screen().count("label:Ink, chosen")?, 0);
        "ink"
    };
    app.press("text:/^System$/")?;
    assert_eq!(kept(), format!("appearance=system\nicon={icon}\n"));
    // What the host says of itself, by the name it was just given.
    app.press("text:/^About$/")?;
    app.wait_for("text:/^The studio Mac: Tern\u{2019}s host /")?;
    // Closed, the sessions are as they were.
    app.press("label:Close Settings")?;
    app.wait_for_gone("How Tern looks on this device.", GONE)?;
    app.wait_for("Nothing here yet")?;
    Ok(())
}

#[test]
fn settings_say_what_this_computers_system_allows_its_agents() -> Result<(), String> {
    let bench = Bench::new("permissions");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("text:/^Permissions$/")?;
    app.wait_for("text:/^What this computer\u{2019}s system has to allow before an agent can use it/")?;
    if cfg!(windows) {
        // Windows asks nothing of a program for either: both are allowed, with nothing to press.
        app.wait_for("text:/^Mouse and keyboard$/")?;
        app.wait_for("Every agent Tern starts on this computer can do these.")?;
        assert_eq!(app.screen().count("text:/^Allowed$/")?, 2);
        assert_eq!(app.screen().count("label:/^Allow /")?, 0);
    } else if cfg!(target_os = "macos") {
        // Each is allowed already, or has a button that asks macOS for it.
        app.wait_for("text:/^Full Disk Access$/")?;
        app.wait_for("text:/^The system asks about every agent Tern starts on this computer/")?;
        let (allowed, asked) = (app.screen().count("text:/^Allowed$/")?, app.screen().count("label:/^Allow /")?);
        assert_eq!(allowed + asked, 3, "{allowed} allowed, {asked} to ask for");
    } else {
        app.wait_for("Tern knows of nothing this computer has to allow first.")?;
    }
    app.press("label:Close Settings")?;
    app.wait_for_gone("text:/^What agents may do$/", GONE)?;
    Ok(())
}

#[test]
fn the_agent_is_chosen_in_settings_among_those_installed() -> Result<(), String> {
    let bench = Bench::new("agents");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str, found: bool| ternd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found,
        listed: None,
    };
    let _host = ternd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("absent-acp", "Absent", false), known("quill-acp", "Quill", true)],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Settings")?;
    app.press("text:/^Agent$/")?;
    // Left to the host, the first one found takes the turns. One that is not installed is
    // shown, and cannot be chosen.
    app.wait_for("On this computer now: Quill.")?;
    app.wait_for("label:Choose for me, Quill, chosen")?;
    assert!(!app.screen().enabled("label:Absent, Not installed")?);
    app.press("label:Quill, Installed")?;
    app.wait_for("label:Quill, Installed, chosen")?;
    // An agent of one's own is a command, asked for once that is the choice.
    assert_eq!(app.screen().count("label:Agent command")?, 0);
    app.press("label:Another agent")?;
    app.wait_for("text:/^No agent would start on this computer now/")?;
    app.type_text("label:Agent command", &scripted)?;
    app.press("text:/^Save$/")?;
    app.wait_for("On this computer now: scripted_agent.")?;
    // What is said next is that agent's to do.
    app.press("label:Close Settings")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/Looked\\./ >> nth=0")?;
    Ok(())
}

#[test]
fn the_next_session_goes_to_the_agent_chosen_on_the_line() -> Result<(), String> {
    let bench = Bench::new("line-agent");
    let scripted = built("examples/scripted_agent").to_string_lossy().into_owned();
    let known = |id: &str, name: &str| ternd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: vec![scripted.clone()],
        found: true,
        listed: None,
    };
    let _host = ternd::start(Config {
        home: bench.home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: vec![known("quill-acp", "Quill"), known("wren-acp", "Wren")],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    // The one Settings has is chosen until another is.
    app.wait_for("label:Agent: Quill")?;
    app.press("label:Agent: Quill")?;
    app.wait_for("Which agent")?;
    app.wait_for("label:Quill, chosen")?;
    app.press("label:Wren")?;
    app.wait_for("label:Agent: Wren")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/Looked\\./ >> nth=0")?;
    // The session says which agent took it, and with it open there is no agent to choose.
    app.wait_for("label:/No folder \u{00b7} Wren/")?;
    assert_eq!(app.screen().count("label:Agent: Wren")?, 0);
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
    // The open session says what it handed over, beside where it ran.
    app.wait_for("label:Files, tide tables 1.txt")?;
    app.press("label:Files, tide tables 1.txt")?;
    app.wait_for("text:/^17 bytes$/ >> nth=0")?;
    app.wait_for("label:Save tide tables 1.txt")?;
    app.press("label:Save tide tables 1.txt")?;
    app.wait_for("label:Show in folder tide tables 1.txt")?;
    app.wait_for("text:/^Saved tide tables 1.txt to downloads\\.$/")?;
    assert_eq!(std::fs::read_to_string(downloads.0.join("tide tables 1.txt")).unwrap(), "Built in turn 1.\n");
    // Back at the session, it goes on and hands over another: the two are then saved at once.
    app.press("label:Back to sessions")?;
    say(&mut app, "Now deliver the second build")?;
    app.wait_for("label:Files, 2 files to save")?;
    app.press("label:Files, 2 files to save")?;
    app.wait_for("text:/^2 files \u{00b7} 34 bytes$/")?;
    app.press("text:/^Save all$/")?;
    app.wait_for("label:Show in folder tide tables 2.txt")?;
    assert!(downloads.0.join("tide tables 2.txt").is_file());
    // The first was saved already, and is not saved a second time.
    assert_eq!(std::fs::read_dir(&downloads.0).unwrap().count(), 2);
    Ok(())
}

#[test]
fn another_computer_is_added_in_settings_and_its_sessions_join_the_one_list() -> Result<(), String> {
    let bench = Bench::new("computers");
    let downloads = Downloads::in_bench(&bench);
    let _host = linked_host(&bench.home);
    // Another computer: a host in a folder of its own, with an agent, reached over the link.
    let pc_home = std::env::temp_dir().join(format!("mf-app-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let scripted = built("examples/scripted_agent");
    let _pc = ternd::start(Config {
        home: pc_home.clone(),
        pace: Duration::ZERO,
        agent: Some(vec![scripted.to_string_lossy().into_owned()]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, tern_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    // A folder of the PC's: a session runs on another computer in a folder of its.
    let build = pc_home.join("windows-build");
    std::fs::create_dir_all(&build).unwrap();
    asked(&pc_own, tern_proto::Call::AddProject { path: build.to_string_lossy().into_owned() })?;
    let (digits, _) = invited(&pc_own, &pc_heard)?;
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // With one computer the Line says nothing of which: only where. Another is added in Settings.
    app.wait_for("label:Where: No folder")?;
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^The phones that see this computer/")?;
    app.press("text:/^Add a computer/")?;
    app.wait_for("label:Pairing code")?;
    // The PC's digits pair the two once the last is typed.
    app.type_text("label:Pairing code", &digits)?;
    // Settings steps aside, and the Line stays where it was, on this computer.
    let mac = tern_link::machine_name().expect("this machine has a name");
    app.wait_for("label:Where: No folder")?;
    app.wait_for("text:/^The studio PC and this computer now see each other\u{2019}s sessions\\.$/")?;
    app.wait_for(&format!("label:{mac}, choose a computer"))?;
    // Each keeps the other: the PC's own screen will see this computer too.
    assert_eq!(tern_link::others(&pc_home).len(), 1);
    // The bar's computer takes the Line to the PC, and where is among the PC's folders. What
    // is said now is the other computer's to do, and what it hands over is saved here.
    app.press(&format!("label:{mac}, choose a computer"))?;
    app.wait_for(&format!("label:{mac}, chosen"))?;
    app.press("label:The studio PC")?;
    app.wait_for("label:The studio PC, choose a computer")?;
    app.press("label:Where: No folder")?;
    app.press("label:windows-build")?;
    app.wait_for("label:Where: windows-build")?;
    say(&mut app, "Build the Windows version and deliver it")?;
    app.wait_for("label:Files, tide tables 1.txt")?;
    // The open session's Line says where it runs, and the bar which computer.
    app.wait_for("label:Runs in windows-build")?;
    app.wait_for("label:The studio PC, choose a computer")?;
    assert_eq!(app.screen().count("label:/^Where: /")?, 0);
    app.press("label:Files, tide tables 1.txt")?;
    app.wait_for("label:Save tide tables 1.txt")?;
    app.press("label:Save tide tables 1.txt")?;
    app.wait_for("label:Show in folder tide tables 1.txt")?;
    assert_eq!(std::fs::read_to_string(downloads.0.join("tide tables 1.txt")).unwrap(), "Built in turn 1.\n");
    app.press("label:Back to sessions")?;
    // The next session is for this computer, in no folder: chosen in the bar.
    app.press("label:New session")?;
    app.wait_for("label:Where: windows-build")?;
    app.press("label:The studio PC, choose a computer")?;
    app.press(&format!("label:{mac}"))?;
    app.wait_for("label:Where: No folder")?;
    say(&mut app, "Tidy the notes")?;
    app.wait_for("text:/^Nothing was done/")?;
    // One list has both, each row saying which computer it is on.
    app.press("label:New session")?;
    app.wait_for("label:Settled: 2, folded")?;
    app.press("label:Settled: 2, folded")?;
    app.wait_for("id:inbox >> label:/^The studio PC \u{00b7} windows-build \u{00b7} scripted_agent$/")?;
    app.wait_for("id:inbox >> label:/^This computer \u{00b7} No folder$/")?;
    // A session of the other computer is pointed at from this one: the device asks that computer
    // about it and carries what it says, and the session here says where the other one is.
    app.type_text(LINE, "And the notes for @Build")?;
    app.wait_for("label:Point at Build the Windows version and deliver it")?;
    app.press("label:Point at Build the Windows version and deliver it")?;
    app.wait_for("label:Pointed at: Build the Windows version and deliver it")?;
    app.press("label:Send")?;
    app.wait_for("text:/^Pointed at \u{201c}Build the Windows version and deliver it\u{201d} on The studio PC$/")?;
    app.press("label:New session")?;
    app.wait_for("text:Say what you want…")?;
    // The other computer's session opens from that list, and the Line is that computer's again.
    app.press("id:inbox >> Build the Windows version and deliver it")?;
    app.wait_for("label:Runs in windows-build")?;
    app.wait_for("label:The studio PC, choose a computer")?;
    app.wait_for("label:Files, tide tables 1.txt")?;
    // Removed in Settings, it leaves the list with its sessions, and nothing kept for it stays.
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^Here now \u{00b7} sees this computer too$/")?;
    assert_eq!(app.screen().count("text:/^No other devices yet/")?, 1);
    app.wait_for("label:Remove The studio PC")?;
    app.press("label:Remove The studio PC")?;
    app.wait_for_gone("label:Remove The studio PC", GONE)?;
    assert!(tern_link::others(&bench.home).is_empty());
    // It was one row, though each saw the other: its screen no longer sees this computer.
    app.wait_for("text:/^No other devices yet/")?;
    app.press("label:Close Settings")?;
    app.wait_for_gone("Build the Windows version and deliver it", GONE)?;
    // With one computer again a row says only its folder, and the bar names this one.
    app.wait_for("id:inbox >> text:/^No folder$/")?;
    app.wait_for("label:Where: No folder")?;
    app.wait_for(&format!("label:{mac}, choose a computer"))?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

/// A computer with the scripted agent, which answers other devices over the link. With
/// `tools`, its agent is given Tern's own, as the host's program serves them.
fn computer(home: &std::path::Path, tools: bool) -> Running {
    let agent = built("examples/scripted_agent").to_string_lossy().into_owned();
    let tool = tools.then(|| vec![built("ternd").to_string_lossy().into_owned(), "tool".to_owned()]);
    ternd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(vec![agent]),
        agents: Vec::new(),
        editors: Vec::new(),
        tool,
        link: true,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap()
}

#[test]
fn an_agent_asks_another_computer_and_the_person_says_whether_it_may() -> Result<(), String> {
    let bench = Bench::new("errand");
    let _host = computer(&bench.home, true);
    // Another computer, paired with this one before the app opens.
    let pc_home = std::env::temp_dir().join(format!("mf-app-errand-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, tern_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    tern_client::join(&bench.home, &long, "This Mac", true)?;
    let mut app = bench.app(PANES);
    app.wait_for("label:Where: No folder")?;
    say(&mut app, "delegate to The studio PC: Build it and deliver the build")?;
    // The agent's asking is the person's to answer, on the session that asks: what would be said
    // to which computer, and what "always" would stand for.
    app.wait_for("Ask The studio PC to do this?")?;
    app.wait_for("text:/^On this computer, in no folder$/")?;
    app.wait_for("text:/^Yes, always: let agents on this computer ask The studio PC without asking you first$/")?;
    assert_eq!(app.screen().count("text:/^Yes$/")?, 1);
    assert_eq!(app.screen().count("text:/^No$/")?, 1);
    app.press("text:/^Yes, always$/")?;
    // What was asked of whom and what came back are steps of the session, and the other
    // computer's own session is in the list with it.
    app.wait_for("text:/^Asked The studio PC: Build it and deliver the build$/")?;
    app.wait_for("text:/^Brought a file back from The studio PC$/")?;
    app.wait_for("id:inbox >> label:/^The studio PC \u{00b7} No folder \u{00b7} scripted_agent$/")?;
    app.wait_for("id:inbox >> label:/^This computer \u{00b7} No folder \u{00b7} scripted_agent$/")?;
    // Settings says that computer is now asked unasked, and is where that is taken back.
    app.press("label:Settings")?;
    app.press("text:/^Devices$/")?;
    app.wait_for("text:/^Agents on this computer ask it to do work without asking you first\\.$/")?;
    app.press("label:Ask me first before asking The studio PC")?;
    app.wait_for_gone("label:Ask me first before asking The studio PC", GONE)?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

/// The address the system gives for a file let go over a window: `file:///Users/…`, or
/// `file:///C:/Users/…` on Windows.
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
    // The list is beside the pane before anything is asked: the first session moves nothing.
    app.wait_for("id:inbox >> Nothing is running")?;
    // The Line has a way to choose files, and takes files let go over it.
    app.wait_for("label:Attach files")?;
    let desk = bench.home.join("desk");
    std::fs::create_dir_all(&desk).unwrap();
    std::fs::write(desk.join("tide notes.txt"), "High water at 04:12.\n").unwrap();
    let dropped = || vec![file_address(&desk.join("tide notes.txt"))];
    app.drop_files(LINE, dropped())?;
    app.wait_for("label:Attached: tide notes.txt")?;
    // Taken off, it is gone; let go over the Line again, it is back, once.
    app.press("label:Take off tide notes.txt")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    app.drop_files(LINE, dropped())?;
    app.drop_files(LINE, dropped())?;
    app.wait_for("label:Attached: tide notes.txt")?;
    assert_eq!(app.screen().count("label:Attached: tide notes.txt")?, 1);
    // A picture goes with it too.
    std::fs::write(desk.join("chart.png"), b"PNG, though not a real one").unwrap();
    app.drop_files(LINE, vec![file_address(&desk.join("chart.png"))])?;
    app.wait_for("label:Attached: chart.png")?;
    // And a folder, which is given to the agent where it is.
    std::fs::create_dir_all(desk.join("photos")).unwrap();
    app.drop_files(LINE, vec![file_address(&desk.join("photos"))])?;
    app.wait_for("label:Attached: photos")?;
    say(&mut app, "Read what I attached")?;
    // The session says what went with it, and the Line is clear for the next thing.
    app.wait_for("text:/^Attached tide notes\\.txt, chart\\.png and photos$/")?;
    app.wait_for_gone("label:Attached: tide notes.txt", GONE)?;
    // What was attached is the session's, for any device that sees it: listed from the session,
    // with a picture shown and each file to save. The folder is listed with where it is,
    // and is not something to save.
    app.wait_for("label:Attached, 3 attached")?;
    app.press("label:Attached, 3 attached")?;
    app.wait_for("label:Save tide notes.txt")?;
    app.wait_for("label:Picture: chart.png")?;
    assert_eq!(app.screen().count("label:/^Picture: /")?, 1);
    app.wait_for("text:/desk[/\\\\]photos$/")?;
    assert_eq!(app.screen().count("label:Save photos")?, 0);
    Ok(())
}

#[test]
fn another_session_is_pointed_at_by_typing_an_at() -> Result<(), String> {
    let bench = Bench::new("point");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Chart the tides for Whitby")?;
    app.wait_for("text:/^Looked\\./")?;
    app.press("label:New session")?;
    app.wait_for("text:Say what you want…")?;
    // An "@" and a few letters offer the sessions whose request has them.
    app.type_text(LINE, "Do the same for Staithes @Ch")?;
    app.wait_for("label:Point at Chart the tides for Whitby")?;
    app.press("label:Point at Chart the tides for Whitby")?;
    app.wait_for("label:Pointed at: Chart the tides for Whitby")?;
    assert_eq!(app.screen().count("label:Point at Chart the tides for Whitby")?, 0);
    app.press("label:Send")?;
    // What was typed after the "@" left the Line with it: the request is the sentence alone.
    app.wait_for("text:/^Pointed at \u{201c}Chart the tides for Whitby\u{201d}$/")?;
    assert_eq!(app.screen().count("text:/@Ch/")?, 0);
    // An "@" alone offers every other session, and never the one that is open.
    app.type_text(LINE, "@")?;
    app.wait_for("label:Point at Chart the tides for Whitby")?;
    assert_eq!(app.screen().count("label:Point at Do the same for Staithes")?, 0);
    Ok(())
}

#[test]
fn the_agents_own_settings_are_listed_before_its_first_session_and_are_chosen_in_settings() -> Result<(), String> {
    let bench = Bench::new("options");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // Before the agent has taken a turn, opening its settings has the host ask it what it lets
    // its owner choose: they are there, by the agent's own names, each as the agent has it.
    app.press("label:Settings")?;
    app.press("text:/^Agent$/")?;
    app.wait_for("label:Model: Default")?;
    app.wait_for("label:Mode: Ask first")?;
    assert_eq!(app.screen().count("text:/shows here once Tern has heard from it/")?, 0);
    // One is chosen from the list behind it, which holds the agent's choices and nothing else,
    // and the row then says what was chosen.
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
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // Until the agent has said what it offers, the Line has nothing of its to choose.
    assert_eq!(app.screen().count("label:/^The agent\u{2019}s settings/")?, 0);
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    // For the next session: each of the agent's own options, as Settings has it.
    app.press("label:New session")?;
    app.wait_for("label:/^The agent\u{2019}s settings$/")?;
    app.press("label:/^The agent\u{2019}s settings$/")?;
    app.wait_for("text:/^For the next session$/")?;
    app.wait_for("label:Model: Default")?;
    app.press("label:Mode: Ask first")?;
    app.wait_for("label:As in Settings")?;
    app.press("label:Plan only")?;
    // Back at the list, it says what this session will have, and the button says there is one.
    app.wait_for("label:Mode: Plan only")?;
    app.wait_for("label:The agent\u{2019}s settings, some chosen for this session")?;
    say(&mut app, "Plan the next step")?;
    app.wait_for("text:/^Set to: model default, mode plan\\.$/")?;
    // The session keeps its choice, and the next session starts with what Settings has.
    app.wait_for("label:The agent\u{2019}s settings, some chosen for this session")?;
    app.press("label:New session")?;
    app.wait_for("label:/^The agent\u{2019}s settings$/")?;
    Ok(())
}

#[test]
fn the_agents_commands_follow_a_slash_and_what_is_said_while_it_works_waits_its_turn() -> Result<(), String> {
    let bench = Bench::new("waits");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Looked\\./")?;
    // Its session open, the agent has said its own commands: a "/" at the start offers those
    // its name begins with, and pressing one puts it in the Line for what goes after it.
    app.type_text(LINE, "/re")?;
    app.wait_for("label:Use /review")?;
    assert_eq!(app.screen().count("label:Use /compact")?, 0);
    app.press("label:Use /review")?;
    app.wait_for_gone("label:Use /review", GONE)?;
    // What goes after it is typed after it, and the agent is sent both (here, a slow turn).
    say(&mut app, "slow")?;
    app.wait_for("text:/^\\/review slow$/")?;
    // What is said while the session runs waits under it, and can be taken back.
    app.wait_for(STOP)?;
    say(&mut app, "Then tidy up")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.press("label:Take back \u{201c}Then tidy up\u{201d}")?;
    app.wait_for_gone("text:/^Next, once this turn ends$/", GONE)?;
    // Stopped, the session keeps what waits until it is sent.
    say(&mut app, "Afterwards")?;
    app.wait_for("text:/^Next, once this turn ends$/")?;
    app.press(STOP)?;
    app.wait_for("text:/^Waiting to be sent$/")?;
    app.press("text:/^Send now$/")?;
    app.wait_for_gone("text:/^Waiting to be sent$/", GONE)?;
    app.wait_for("text:/^Looked\\./")?;
    Ok(())
}

#[test]
fn a_done_session_is_settled_or_put_away_from_its_menu_and_brought_back() -> Result<(), String> {
    let bench = Bench::new("menu");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the notes")?;
    let row = "id:inbox >> text:/^Tidy the notes$/";
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    // Done and not yet looked at and left, its menu (a held finger here, a secondary click on a
    // computer) settles it or puts it away.
    app.long_press(row)?;
    app.wait_for("text:/^Archive$/")?;
    app.press("text:/^Settle$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    // Settled, it can still be put away: out of the groups, into one of its own.
    app.long_press(row)?;
    app.press("text:/^Archive$/")?;
    app.wait_for("label:Archived: 1, folded")?;
    assert_eq!(app.screen().count("label:/^Settled: /")?, 0);
    // Put away, it is brought back from there.
    app.long_press(row)?;
    app.press("text:/^Bring back$/")?;
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("label:/^Archived: /")?, 0);
    Ok(())
}

#[test]
fn another_computer_is_added_from_the_bars_computer_and_the_list_steps_aside_once_paired() -> Result<(), String> {
    let bench = Bench::new("bar-pair");
    let _host = linked_host(&bench.home);
    // Another computer, reached over the link, showing its pairing code.
    let pc_home = std::env::temp_dir().join(format!("mf-app-bar-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = ternd::start(Config {
        home: pc_home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, tern_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (digits, _) = invited(&pc_own, &pc_heard)?;
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:/, choose a computer$/")?;
    app.wait_for("text:/^Add a device\u{2026}$/")?;
    // Under the computers, the way to add one, as in Settings; under that, the devices.
    app.press("text:/^Add a computer\u{2026}$/")?;
    app.wait_for("text:/^On the other computer, open Tern\u{2019}s Settings, then Devices/")?;
    app.type_text("label:Pairing code", &digits)?;
    // Paired, the list steps aside, and the Line stays on this computer.
    app.wait_for_gone("text:/^Add a device\u{2026}$/", GONE)?;
    app.press("label:/, choose a computer$/")?;
    app.wait_for("label:The studio PC")?;
    assert_eq!(tern_link::others(&pc_home).len(), 1);
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}

#[test]
fn a_device_paired_with_one_computer_comes_to_see_the_computer_that_one_is_paired_with() -> Result<(), String> {
    let bench = Bench::new("vouched");
    let _elsewhere = Elsewhere::new();
    let mac_home = bench.home.join("mac");
    let _mac = linked_host(&mac_home);
    let (mac_own, mac_heard) = device(&mac_home, None);
    // The PC was paired with the Mac before the tablet was paired with either.
    let pc_home = std::env::temp_dir().join(format!("mf-app-vouch-pc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&pc_home);
    let _pc = computer(&pc_home, false);
    let (pc_own, pc_heard) = device(&pc_home, None);
    asked(&pc_own, tern_proto::Call::Set { key: "name".into(), value: "The studio PC".into() })?;
    let (_, long) = invited(&pc_own, &pc_heard)?;
    tern_client::join(&mac_home, &long, "The Mac", true)?;
    // The tablet pairs with the Mac alone.
    let mut app = bench.app(PANES);
    app.wait_for("Pair with your computer")?;
    app.open_with_url(&invited(&mac_own, &mac_heard)?.1)?;
    app.wait_for("Nothing here yet")?;
    // The Mac vouches for it at the PC: it comes to see the PC too, with no code of the PC's,
    // and the Line can be taken there from the bar.
    app.wait_for("text:/^This device now sees The studio PC too\\.$/")?;
    app.press("label:/, choose a computer$/")?;
    app.press("label:The studio PC")?;
    app.wait_for("label:The studio PC, choose a computer")?;
    say(&mut app, "Look around the PC")?;
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    let _ = std::fs::remove_dir_all(&pc_home);
    Ok(())
}
