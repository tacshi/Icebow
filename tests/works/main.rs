//! The home screen against a real host: the app headless, and a daemon inside this process, on
//! the same socket the two use when a person runs them.
#![cfg(unix)]

use std::{
    path::PathBuf,
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use mayflyd::{Config, Running};
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;

const GONE: Duration = Duration::from_secs(3);

/// The app finds its host through `MAYFLY_HOME`, which the whole process shares.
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
        unsafe { std::env::set_var("MAYFLY_HOME", &home) };
        Self { home, _turn: turn }
    }

    /// A host whose stand-in agent takes `pace_ms` over each step.
    fn host(&self, pace_ms: u64) -> Running {
        mayflyd::start(Config {
            home: self.home.clone(),
            pace: Duration::from_millis(pace_ms),
            agent: None,
            editors: Vec::new(),
            link: false,
            relays: Some(mayfly_link::Relays::Off),
        })
        .unwrap()
    }

    /// A folder on the host, added as a project by another device.
    fn project(&self, name: &str) {
        let folder = self.home.join("code").join(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        let other = mayfly_client::Client::connect(mayfly_client::Host::Here(mayfly_link::socket(&self.home)), |_| {});
        let added = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            other.ask(mayfly_proto::Call::AddProject { path: folder.to_string_lossy().into_owned() })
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
        let tests = std::env::current_exe().unwrap();
        let agent = tests
            .ancestors()
            .map(|above| above.join("examples").join("scripted_agent"))
            .find(|agent| agent.is_file())
            .expect("the scripted agent is built: cargo build -p mayflyd --examples");
        let agent = Some(vec![agent.to_string_lossy().into_owned()]);
        // Its one editor writes down what it is asked to open: no real editor is started here.
        let script = self.home.join("editor.sh");
        std::fs::create_dir_all(&self.home).unwrap();
        std::fs::write(&script, "printf '%s\\n' \"$@\" >> \"$(dirname \"$0\")/opened.txt\"\n").unwrap();
        let quill = mayflyd::Editor {
            id: "quill".into(),
            name: "Quill".into(),
            command: vec!["/bin/sh".into(), script.to_string_lossy().into_owned()],
            at_line: Some("--goto".into()),
        };
        mayflyd::start(Config {
            home: self.home.clone(),
            pace: Duration::ZERO,
            agent,
            editors: vec![quill],
            link: false,
            relays: Some(mayfly_link::Relays::Off),
        })
        .unwrap()
    }

    fn app(&self, width: f32) -> Headless {
        Headless::start(EngineConfig {
            viewport: Size::new(Points(width), Points(800.0)),
            // The links the app claims are its settings' own, as in the app a person runs.
            ..EngineConfig::new(Root::of::<nsh_app_mayfly::App>().links_json(include_str!("../../nsh.json")))
        })
        .unwrap()
    }
}

/// A window with one column, and one with two panes.
const COLUMN: f32 = 700.0;
const PANES: f32 = 1100.0;

/// The Line's field, whatever it invites just now.
const LINE: &str = "label:Say what you want";

fn say(app: &mut Headless, words: &str) -> Result<(), String> {
    app.type_text(LINE, words)?;
    app.press("label:Send")
}

#[test]
fn with_no_host_the_screen_says_so_and_finds_one_when_it_starts() -> Result<(), String> {
    let bench = Bench::new("none");
    let mut app = bench.app(COLUMN);
    app.wait_for("No host is running here")?;
    app.wait_for("mayflyd serve")?;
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
fn what_is_said_becomes_a_work_that_runs_to_its_last_sentence() -> Result<(), String> {
    let bench = Bench::new("run");
    let _host = bench.host(60);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Tidy the changelog")?;
    app.wait_for("Tidy the changelog")?;
    app.wait_for("No folder")?;
    // The Work a person just started is open: its steps show as they happen.
    app.wait_for("Reading what you asked >> nth=0")?;
    app.wait_for("Finding none connected yet >> nth=0")?;
    app.wait_for("text:/^Nothing was done: no agent is connected/")?;
    app.wait_for("Just now")?;
    // Finished: nothing left to stop, and the Line is empty, ready to hear more about this Work.
    app.wait_for_gone("text:Stop", GONE)?;
    app.wait_for("text:Say more…")?;
    Ok(())
}

#[test]
fn stop_ends_a_running_work() -> Result<(), String> {
    let bench = Bench::new("stop");
    let _host = bench.host(3000);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Something long")?;
    app.wait_for("Working")?;
    app.press("text:Stop")?;
    app.wait_for("Stopped by you.")?;
    app.wait_for_gone("text:Stop", GONE)?;
    // Back at the list, the group is still there, and now holds nothing.
    app.press("label:Back to Works")?;
    app.wait_for("Nothing is running")?;
    Ok(())
}

#[test]
fn an_earlier_work_is_a_row_that_opens_in_the_lists_place() -> Result<(), String> {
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
    assert_eq!(app.screen().count("label:Back to Works")?, 0);
    // All of the row is pressed, its sentence as much as its title.
    app.press("text:/^Nothing was done/")?;
    app.wait_for("Reading what you asked")?;
    app.wait_for("Finding none connected yet")?;
    // The open Work has the list's place: the list's own words are gone.
    assert_eq!(app.screen().count("Nothing is running")?, 0);
    // The bar has the way back. Looked at and left, the Work is settled.
    app.press("label:Back to Works")?;
    app.wait_for_gone("Reading what you asked", GONE)?;
    app.wait_for("Nothing is running")?;
    app.wait_for("label:Settled: 1, folded")?;
    Ok(())
}

#[test]
fn when_the_host_goes_its_works_stay_and_the_line_waits() -> Result<(), String> {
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
    assert!(app.screen().enabled("label:Send")?);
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
fn the_bar_names_the_open_work_and_plus_starts_a_new_one() -> Result<(), String> {
    let bench = Bench::new("bar");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    // With no Work open the bar carries the app's name.
    app.wait_for("text:Mayfly")?;
    say(&mut app, "The first thing")?;
    app.wait_for("text:/^Nothing was done/")?;
    // The Work just started is open: its title is in the bar as well as on its row.
    assert_eq!(app.screen().count("The first thing")?, 2);
    app.wait_for("text:Say more…")?;
    app.press("label:New Work")?;
    app.wait_for("text:Say what you want…")?;
    // Looked at and left, the first Work is settled: it folds away, and unfolds when asked.
    app.wait_for("label:Settled: 1, folded")?;
    assert_eq!(app.screen().count("The first thing")?, 0);
    say(&mut app, "The second thing")?;
    app.wait_for("text:/Mayfly heard: “The second thing”/")?;
    assert_eq!(app.screen().count("The second thing")?, 2);
    // Back at the list both are looked at and left.
    app.press("label:Back to Works")?;
    app.press("label:Settled: 2, folded")?;
    app.wait_for("label:Settled: 2, shown")?;
    assert_eq!(app.screen().count("The first thing")?, 1);
    Ok(())
}

#[test]
fn saying_more_continues_the_open_work() -> Result<(), String> {
    let bench = Bench::new("more");
    // Slow enough that the first turn is still going while more is typed.
    let _host = bench.host(1200);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Draft the notes")?;
    // While it is going it takes nothing more: what is typed waits.
    app.wait_for("Working")?;
    app.type_text(LINE, "Shorter, please")?;
    assert!(!app.screen().enabled("label:Send")?);
    app.wait_for("text:/Mayfly heard: “Draft the notes”/")?;
    assert!(app.screen().enabled("label:Send")?);
    app.press("label:Send")?;
    // What was said heads the steps that follow, and the same Work answers.
    app.wait_for("text:/Mayfly heard: “Shorter, please”/")?;
    assert_eq!(app.screen().count("Shorter, please")?, 1);
    assert_eq!(app.screen().count("Draft the notes")?, 2);
    Ok(())
}

#[test]
fn a_project_is_ticked_in_the_line_and_the_work_runs_in_it() -> Result<(), String> {
    let bench = Bench::new("place");
    let _host = bench.host(5);
    let mut app = bench.app(COLUMN);
    app.wait_for("Nothing here yet")?;
    app.wait_for("label:Projects: No folder")?;
    bench.project("storefront");
    app.press("label:Projects: No folder")?;
    app.wait_for("Where to work")?;
    app.press("label:storefront")?;
    app.wait_for("label:storefront, chosen")?;
    app.wait_for("label:Projects: storefront")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    // The Work says where it ran, and the Line now says where this Work runs.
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
    app.press("label:Projects: No folder")?;
    app.wait_for("label:storefront")?;
    app.press("label:Remove storefront")?;
    app.wait_for_gone("label:storefront", GONE)?;
    app.wait_for("text:/^No projects yet/")?;
    // Its folder is as it was.
    assert!(bench.home.join("code/storefront/.git").is_dir());
    Ok(())
}

#[test]
fn a_wide_window_has_the_inbox_beside_the_open_work() -> Result<(), String> {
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
    app.press("label:Hide the list of Works")?;
    app.wait_for("label:Show the list of Works")?;
    app.press("label:Show the list of Works")?;
    app.wait_for("label:Hide the list of Works")?;
    // With none open the pane says what the Line is for, and the Work left is settled: folded
    // away in the list, and still on the pane as the one to go back to.
    app.press("label:New Work")?;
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

#[test]
fn with_no_work_open_a_wide_window_offers_what_to_go_back_to() -> Result<(), String> {
    let bench = Bench::new("home");
    let _host = bench.host(5);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    // A project is offered to start in before anything has been asked of the host.
    bench.project("storefront");
    app.wait_for("label:Work in storefront")?;
    app.press("label:Work in storefront")?;
    app.wait_for("label:Projects: storefront")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/")?;
    // Left, that Work is settled and folded away in the list. The page with no Work open
    // still has it, under the project it ran in, and its row leads back into it.
    app.press("label:New Work")?;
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
    app.press("label:New Work")?;
    app.wait_for("text:Say what you want…")?;
    // Narrowed to one column and widened again, the bar still names the host and the app,
    // and the Line still says where the next request runs.
    for width in [COLUMN, PANES, COLUMN] {
        app.set_viewport(Size::new(Points(width), Points(800.0)))?;
        app.wait_for("text:This computer")?;
        app.wait_for("text:Mayfly")?;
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
    say(&mut app, "A slow one")?;
    // Working holds it while it runs, and says so when it holds nothing.
    app.wait_for("text:/^Working$/ >> nth=0")?;
    assert_eq!(app.screen().count("Nothing is running")?, 0);
    app.press("text:Stop")?;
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
    // The Work needs you: it says what its agent would run, and offers the agent's own choices.
    app.wait_for("text:/^Needs you$/ >> nth=0")?;
    app.wait_for("npm install lru-cache")?;
    app.wait_for("In no folder")?;
    // A choice for more than this once is short on its button, and whole under the choices.
    app.wait_for("text:/^Yes, always$/")?;
    app.wait_for("Yes, always: allow npm install commands in this folder")?;
    // Nothing more can be said to it until it has its answer.
    app.type_text(LINE, "And another thing")?;
    assert!(!app.screen().enabled("label:Send")?);
    app.press("text:/^Yes$/")?;
    app.wait_for("I was told yes.")?;
    app.wait_for_gone("npm install lru-cache", GONE)?;
    app.wait_for("text:/^You chose/")?;
    Ok(())
}

#[test]
fn in_one_column_a_request_leads_its_open_work_and_no_is_an_answer() -> Result<(), String> {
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
fn a_work_that_changed_files_has_changes_to_open() -> Result<(), String> {
    let bench = Bench::new("changes");
    let _host = bench.host_with_agent();
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    bench.repository("tide-tables");
    app.press("label:Projects: No folder")?;
    app.wait_for("label:tide-tables")?;
    app.press("label:tide-tables")?;
    app.wait_for("label:Projects: tide-tables")?;
    say(&mut app, "Please note it")?;
    // What the turn changed is the Work's result: how many files, and where.
    app.wait_for("text:/^Looked\\./ >> nth=0")?;
    // With the Work open, where it runs is settled: the Line says it, and offers no choosing.
    app.wait_for("label:Runs in tide-tables")?;
    assert_eq!(app.screen().count("label:Projects: tide-tables")?, 0);
    // It stands on the line that says where the Work ran, and says only how many.
    app.wait_for("label:Changes, 2 files")?;
    app.wait_for("text:/^2 files$/")?;
    // It opens over the Works, as the page the host serves, and closes back to them.
    app.press("label:Changes, 2 files")?;
    app.wait_for("label:Back to Works")?;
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
    // The project's folder, then each changed file where it first differs.
    let asked: Vec<&str> = asked.lines().collect();
    assert!(asked[0].ends_with("/code/tide-tables"), "{asked:?}");
    assert_eq!(asked[1], "--goto");
    assert!(asked[2].ends_with("/code/tide-tables/notes.txt:1"), "{asked:?}");
    assert!(asked[3].ends_with("/code/tide-tables/tides.csv:3"), "{asked:?}");
    assert_eq!(app.screen().count("id:result")?, 1);
    app.press("label:Back to Works")?;
    app.wait_for_gone("label:Back to Works", GONE)?;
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
    app.press("label:Projects: No folder")?;
    app.wait_for("label:tide-tables")?;
    app.press("label:tide-tables")?;
    app.wait_for("label:Projects: tide-tables")?;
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
        editors: Vec::new(),
        link: true,
        relays: Some(mayfly_link::Relays::Off),
    };
    mayflyd::start(config).unwrap()
}

/// A device of the host at `home` that keeps what it hears: the host's own screen with `None`,
/// or one elsewhere that pairs with `code`.
fn device(
    home: &std::path::Path,
    code: Option<String>,
) -> (mayfly_client::Client, std::sync::mpsc::Receiver<mayfly_client::Update>) {
    let (heard, updates) = std::sync::mpsc::channel();
    let host = match code {
        None => mayfly_client::Host::Here(mayfly_link::socket(home)),
        Some(code) => mayfly_client::Host::Linked {
            home: home.to_path_buf(),
            code: Some(code),
            name: "Ada\u{2019}s phone".into(),
        },
    };
    let client = mayfly_client::Client::connect(host, move |update| drop(heard.send(update)));
    (client, updates)
}

#[test]
fn the_hosts_own_screen_adds_a_device_and_removes_it() -> Result<(), String> {
    let bench = Bench::new("devices");
    let _host = linked_host(&bench.home);
    let mut app = bench.app(PANES);
    app.wait_for("Nothing here yet")?;
    app.press("label:Devices")?;
    app.wait_for("text:/^No other devices yet/")?;
    // A code to give the new device, once: a picture for its camera, and text only to copy,
    // which is too long to be worth showing.
    app.press("text:/^Add a device/")?;
    app.wait_for("label:Pairing code, to scan")?;
    assert_eq!(app.screen().count("text:/^mayfly1:/")?, 0);
    app.press("text:/^Copy the code$/")?;
    let code = app.screen().clipboard().unwrap_or_default().to_owned();
    assert!(code.starts_with("mayfly1:"), "{code}");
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
        unsafe { std::env::set_var("MAYFLY_REMOTE", "1") };
        Self
    }
}

impl Drop for Elsewhere {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { std::env::remove_var("MAYFLY_REMOTE") };
    }
}

/// A pairing code, asked for as the host's own screen asks.
fn invited(
    own: &mayfly_client::Client,
    heard: &std::sync::mpsc::Receiver<mayfly_client::Update>,
) -> Result<String, String> {
    let asked = (0..300).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        own.ask(mayfly_proto::Call::Invite {})
    });
    if !asked {
        return Err("the host never heard its own screen".into());
    }
    let code = (0..300).find_map(|_| match heard.recv_timeout(Duration::from_millis(50)) {
        Ok(mayfly_client::Update::Invited(code)) => Some(code),
        _ => None,
    });
    code.ok_or_else(|| "the host made no pairing code".into())
}

#[test]
fn a_device_with_no_host_pairs_with_a_code_and_sees_the_hosts_works() -> Result<(), String> {
    let bench = Bench::new("pair");
    let _elsewhere = Elsewhere::new();
    // The host is somewhere else: a folder of its own, reached over the link.
    let host_home = bench.home.join("host");
    let _host = linked_host(&host_home);
    let (own, heard) = device(&host_home, None);
    let mut app = bench.app(COLUMN);
    // It has no host yet, and says how to get one. There is nobody to say anything to, so
    // the screen is the pairing and nothing else: no Line, no Work to start.
    app.wait_for("Pair this device with a host")?;
    app.wait_for("Not paired")?;
    assert_eq!(app.screen().count(LINE)?, 0);
    assert_eq!(app.screen().count("label:New Work")?, 0);
    // Scanning is offered where the build has a scanner: a phone's, not this computer's.
    assert_eq!(app.screen().count("text:/^Scan$/")?, 0);
    assert!(!app.screen().enabled("text:/^Pair$/")?);
    // What is not a code is said not to be one.
    app.type_text("label:Pairing code", "https://example.com")?;
    app.press("text:/^Pair$/")?;
    app.wait_for("text:/^That is not a pairing code/")?;
    // A code from the host's own screen pairs it, and it is a device like any other.
    app.type_text("label:Pairing code", &invited(&own, &heard)?)?;
    app.press("text:/^Pair$/")?;
    app.wait_for("Nothing here yet")?;
    // Paired, the host goes by its machine's name, which it says as it greets a device.
    let named = mayfly_link::machine_name().expect("this machine has a name");
    app.wait_for(&format!("text:{named}"))?;
    assert_eq!(app.screen().count("Your host")?, 0);
    app.wait_for("label:New Work")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    // Devices are added on the host's own screen, not from here.
    assert_eq!(app.screen().count("label:Devices")?, 0);
    // Let go by its host, it has nothing of that host's left to show: not the Work it had
    // open, only where a code goes, so that it can pair again.
    assert!(own.ask(mayfly_proto::Call::Devices {}));
    let listed = (0..300).find_map(|_| match heard.recv_timeout(Duration::from_millis(50)) {
        Ok(mayfly_client::Update::Devices(devices)) if !devices.is_empty() => Some(devices),
        _ => None,
    });
    let device = listed.ok_or("the host listed no device")?.remove(0).id;
    assert!(own.ask(mayfly_proto::Call::RemoveDevice { device }));
    app.wait_for("Pair this device with a host")?;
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
    app.wait_for("Pair this device with a host")?;
    // The system hands the app the code as a link: what happens when a phone's camera reads
    // it from the host's screen and its owner taps to open it. Nothing is typed.
    app.open_with_url(&invited(&own, &heard)?)?;
    app.wait_for("Nothing here yet")?;
    say(&mut app, "Look around")?;
    app.wait_for("text:/^Nothing was done/ >> nth=0")?;
    // A code met later moves nothing: the device has a host, and keeps it.
    app.open_with_url(&invited(&own, &heard)?)?;
    app.wait_for("text:/^This device already has a host/")?;
    app.wait_for("Look around")?;
    Ok(())
}
