#![allow(dead_code)]

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, channel},
    time::Duration,
};

use icebow_client::{Client, Link, Update};
use icebow_proto::{Call, ProjectId, Quote, Saying, SessionId, SessionSummary};
use icebowd::{Config, Running};

/// How long a test waits for what comes next before it fails: long enough for a slow runner, as
/// Windows on CI is, to start the dozens of `git` programs one step can take while other tests do
/// the same; a test that passes waits no longer than it must.
pub const SOON: Duration = Duration::from_secs(90);

/// Runs Git in `folder` as Ada, whatever this computer's Git is set to, and gives what it prints.
/// What Git remarks on the way, as on line endings on Windows, is shown only when it fails.
#[track_caller]
pub fn git(folder: &Path, args: &[&str]) -> String {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
        .args(["-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout).trim().to_owned();
    assert!(done.status.success(), "git {args:?}: {}\n{said}\n{}", done.status, String::from_utf8_lossy(&done.stderr));
    said
}

#[track_caller]
pub fn eventually<T>(found: impl Fn() -> Option<T>) -> T {
    let until = std::time::Instant::now() + SOON;
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(std::time::Instant::now() < until, "what was waited for never came");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether this computer can be kept awake at all: a Linux without systemd, as in a container, not.
pub fn stays_awake() -> bool {
    !cfg!(target_os = "linux")
        || std::process::Command::new("systemd-inhibit")
            .args(["--what=idle", "--mode=block", "true"])
            .output()
            .is_ok_and(|done| done.status.success())
}

/// Whether this computer can also hold a display-wake assertion (on Linux, only inside a live
/// GNOME or KDE desktop session on the user D-Bus).
#[cfg(not(target_os = "linux"))]
pub fn display_stays_awake() -> bool {
    stays_awake()
}

/// Whether this computer can also hold a display-wake assertion (on Linux, only inside a live
/// GNOME or KDE desktop session on the user D-Bus).
#[cfg(target_os = "linux")]
pub fn display_stays_awake() -> bool {
    if !stays_awake() {
        return false;
    }
    let owned = |service: &str| {
        std::process::Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "NameHasOwner",
                "s",
                service,
            ])
            .output()
            .is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "b true")
    };
    let has = |bin: &str| {
        std::process::Command::new(bin)
            .arg("--help")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    };
    (owned("org.gnome.SessionManager") && has("gnome-session-inhibit"))
        || (owned("org.freedesktop.ScreenSaver") && has("kde-inhibit"))
}

pub trait Person {
    fn does(&self, call: Call) -> bool;

    fn send(&self, text: &str, projects: &[ProjectId], session: Option<&SessionId>, about: Option<&str>) -> bool {
        self.does(Call::Send(Saying {
            text: text.to_owned(),
            projects: projects.to_vec(),
            session: session.cloned(),
            about: about.into_iter().map(Quote::from).collect(),
            ..Saying::default()
        }))
    }

    fn send_with(&self, text: &str, session: Option<&SessionId>, files: &[&str], mentions: &[&SessionId]) -> bool {
        self.does(Call::Send(Saying {
            text: text.to_owned(),
            session: session.cloned(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            mentions: mentions.iter().map(|session| (*session).clone()).collect(),
            ..Saying::default()
        }))
    }

    fn choose(&self, session: &SessionId, request: &str, choice: &str) -> bool {
        self.does(Call::Choose {
            session: session.clone(),
            request: request.to_owned(),
            choice: choice.to_owned(),
            override_agent: None,
            override_chosen: Vec::new(),
        })
    }

    fn settle(&self, session: &SessionId) -> bool {
        self.does(Call::Settle { session: session.clone() })
    }

    fn stop(&self, session: &SessionId) -> bool {
        self.does(Call::Stop { session: session.clone() })
    }

    fn open_changes(&self, session: &SessionId) -> bool {
        self.does(Call::Open { session: session.clone() })
    }

    fn add_project(&self, path: &str) -> bool {
        self.does(Call::AddProject { path: path.to_owned() })
    }

    fn remove_project(&self, project: &ProjectId) -> bool {
        self.does(Call::RemoveProject { project: project.clone() })
    }

    fn watch(&self, session: &SessionId) -> bool {
        self.does(Call::Watch { session: session.clone(), cursor: None })
    }
}

impl Person for Client {
    fn does(&self, call: Call) -> bool {
        self.ask(call)
    }
}

/// The folder for what is temporary. Windows may name it in short, as `RUNNER~1` on GitHub, which no
/// home of a person is, and what goes by a folder's real path would not find it by that name.
fn temp() -> PathBuf {
    let temp = std::env::temp_dir();
    if !cfg!(windows) {
        return temp;
    }
    let real = temp.canonicalize().unwrap();
    PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"))
}

pub fn home(name: &str) -> PathBuf {
    static NEXT_HOME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT_HOME.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // A Mac lets the path of the host's socket be 103 characters long, and its temp folder takes 49.
    let name: String = name.chars().take(20).collect();
    let home = temp().join(format!("mf-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let mut overrides = icebowd::HostOverrides::new();
    overrides.isolate_process_proxy = true;
    overrides.no_node_download = true;
    icebowd::set_host_overrides(&home, overrides);
    home
}

pub fn host(home: &Path, pace_ms: u64) -> Running {
    icebowd::start(Config {
        home: home.to_path_buf(),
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

pub fn built_example(stem: &str) -> PathBuf {
    let tests = std::env::current_exe().unwrap();
    let program = format!("{stem}{}", std::env::consts::EXE_SUFFIX);
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().and_then(Path::parent);
    let profile = if tests.to_string_lossy().contains("release") { "release" } else { "debug" };
    let candidates = workspace
        .map(|root| root.join("target").join(profile).join("examples").join(&program))
        .into_iter()
        .chain(tests.ancestors().map(|above| above.join("examples").join(&program)));
    candidates
        .filter(|bin| bin.is_file())
        .max_by_key(|bin| std::fs::metadata(bin).and_then(|meta| meta.modified()).ok())
        .unwrap_or_else(|| panic!("the example `{stem}` is built with the tests"))
}

pub fn scripted_agent() -> Vec<String> {
    vec![built_example("scripted_agent").to_string_lossy().into_owned()]
}

pub fn editor(home: &Path) -> icebowd::Editor {
    icebowd::Editor {
        id: "quill".into(),
        name: "Quill".into(),
        command: writes_down(home),
        at_line: Some("--goto".into()),
    }
}

pub fn writes_down(home: &Path) -> Vec<String> {
    std::fs::create_dir_all(home).unwrap();
    if cfg!(windows) {
        let script = home.join("editor.cmd");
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
        return vec![script.to_string_lossy().into_owned()];
    }
    let script = home.join("editor.sh");
    std::fs::write(&script, "printf '%s\\n' \"$@\" >> \"$(dirname \"$0\")/opened.txt\"\n").unwrap();
    vec!["/bin/sh".into(), script.to_string_lossy().into_owned()]
}

pub fn host_with_agent(home: &Path) -> Running {
    host_with(home, scripted_agent())
}

/// A host whose agent is `agent`, a command line: the scripted agent with flags of its own.
pub fn host_with(home: &Path, agent: Vec<String>) -> Running {
    icebowd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(agent),
        agents: Vec::new(),
        editors: vec![editor(home)],
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap()
}

/// A device of `home`'s host, and all it hears. It follows a session it began only once it knows of
/// it, so on a busy computer it hears that a short turn is over before it hears the answer. How the
/// sessions stand is therefore told again after each answer: a test that waits for the answer first
/// would else wait for good for a turn that is over already.
pub fn device(home: &Path) -> (Client, Receiver<Update>) {
    let (heard, updates) = channel();
    let mut stand = None;
    let client = Client::connect(icebow_client::Host::Here(home.to_path_buf()), move |update| {
        let again = matches!(update, Update::Message { .. }).then(|| stand.clone()).flatten();
        if matches!(update, Update::Sessions(_)) {
            stand = Some(update.clone());
        }
        for update in std::iter::once(update).chain(again) {
            let _ = heard.send(update);
        }
    });
    (client, updates)
}

#[track_caller]
pub fn link_when(updates: &Receiver<Update>, wanted: Link) {
    until(updates, |update| match update {
        Update::Link(link) if *link == wanted => Some(()),
        _ => None,
    });
}

#[track_caller]
pub fn until<T>(updates: &Receiver<Update>, wanted: impl FnMut(&Update) -> Option<T>) -> T {
    until_within(updates, SOON, wanted)
}

#[track_caller]
pub fn until_within<T>(
    updates: &Receiver<Update>,
    within: Duration,
    mut wanted: impl FnMut(&Update) -> Option<T>,
) -> T {
    loop {
        let update = updates.recv_timeout(within).expect("the device heard nothing more");
        if let Some(found) = wanted(&update) {
            return found;
        }
    }
}

#[track_caller]
pub fn sessions_when(updates: &Receiver<Update>, done: impl Fn(&[SessionSummary]) -> bool) -> Vec<SessionSummary> {
    until(updates, |update| match update {
        Update::Sessions(sessions) if done(sessions) => Some(sessions.clone()),
        _ => None,
    })
}

#[track_caller]
pub fn connected(updates: &Receiver<Update>) {
    until(updates, |update| (*update == Update::Link(Link::Connected)).then_some(()));
}

pub fn send(method: &str, address: &str, path: &str, headers: &[(&str, &str)]) -> String {
    use std::io::{Read, Write};
    let host = address.strip_prefix("http://").unwrap().split('/').next().unwrap();
    let mut stream = std::net::TcpStream::connect(host).unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: {host}\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    stream.write_all(format!("{request}\r\n").as_bytes()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}
