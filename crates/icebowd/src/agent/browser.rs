//! Browsers of its own for each session's agent, when agent-browser is on the PATH the host was
//! given. Icebow does not ship it: the agent drives it from the shell, and Icebow gives the session
//! a namespace of its own there, points it at a Chrome or Edge already installed, and closes what
//! the agent opened once the agent ends.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use icebow_proto::SessionId;
use serde_json::Value;
use tokio::process::Command;

use crate::machine::program::on_path;
use crate::projects::home_dir;

/// How long agent-browser has to close the session's browsers.
const CLOSING: Duration = Duration::from_secs(30);

const NAMESPACE: &str = "AGENT_BROWSER_NAMESPACE";
const SESSION: &str = "AGENT_BROWSER_SESSION";
const ENGINE: &str = "AGENT_BROWSER_EXECUTABLE_PATH";
const NO_DIALOGS: &str = "AGENT_BROWSER_NO_AUTO_DIALOG";

/// A session's browsers in agent-browser, in a namespace of the session's own: its agent opens
/// them under any names, and Icebow closes them all once the agent ends.
#[derive(Debug, Clone)]
pub(crate) struct Browser {
    program: PathBuf,
    namespace: String,
    env: Vec<(&'static str, OsString)>,
    /// The namespace's folder among agent-browser's: Icebow's alone, unlike the folders around it.
    folder: Option<PathBuf>,
}

/// What the person set for agent-browser themselves, in the host's environment or in its config.
/// agent-browser takes environment variables over its config, so Icebow setting its own would
/// silently undo the person's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Kept {
    /// The browser it runs.
    engine: bool,
    /// Whether it answers a page's dialogs itself.
    dialogs: bool,
}

impl Browser {
    /// The session's browsers, when agent-browser is on the PATH.
    pub(crate) fn for_session(session: &SessionId) -> Option<Browser> {
        let program = on_path("agent-browser")?;
        let kept = Kept::of(&config(), |name| std::env::var_os(name).is_some());
        let sockets = sockets(|name| std::env::var_os(name), home_dir().as_deref());
        Some(Browser::new(program, session, installed_engine(), cfg!(windows), kept, sockets))
    }

    fn new(
        program: PathBuf,
        session: &SessionId,
        engine: Option<PathBuf>,
        windows: bool,
        kept: Kept,
        sockets: Option<PathBuf>,
    ) -> Browser {
        let namespace = format!("icebow-{}", session.0);
        // Whatever the agent names a browser, it is in the namespace, apart from every other agent's
        // on the computer; one it does not name is the session's own.
        let mut env = vec![(NAMESPACE, OsString::from(&namespace)), (SESSION, OsString::from(&namespace))];
        if let Some(engine) = engine.filter(|_| !kept.engine) {
            env.push((ENGINE, engine.into_os_string()));
        }
        // On Windows, an alert() agent-browser answers itself wedges the tab, and every command after
        // it waits 30 s and fails (its issue #2511). Left to the agent, `dialog accept` answers it.
        if windows && !kept.dialogs {
            env.push((NO_DIALOGS, "1".into()));
        }
        let folder = sockets.map(|sockets| sockets.join("namespaces").join(&namespace));
        Browser { program, namespace, env, folder }
    }

    /// What the session's agent is started with, so that its agent-browser commands stay in the
    /// session's namespace.
    pub(super) fn env(&self) -> &[(&'static str, OsString)] {
        &self.env
    }

    /// Closes every browser the agent opened, under any name, then removes the namespace's folder,
    /// where agent-browser leaves lock and target files for each. Not when closing failed: a
    /// browser still running there would be out of reach until agent-browser closes it itself,
    /// after an idle hour. A namespace never used stays as it was: agent-browser makes nothing
    /// for it, so closing skips spawning agent-browser altogether.
    pub(crate) async fn close(&self) {
        if let Some(folder) = &self.folder
            && !folder.exists()
        {
            return;
        }
        let mut closing = Command::new(&self.program);
        closing.args(["--namespace", &self.namespace, "close", "--all"]);
        closing.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        let closed = tokio::time::timeout(CLOSING, closing.status()).await;
        if matches!(closed, Ok(Ok(status)) if status.success())
            && let Some(folder) = &self.folder
        {
            let _ = tokio::fs::remove_dir_all(folder).await;
        }
    }

    /// Sessions on this host that currently have a live `agent-browser` daemon.
    pub(crate) fn active_sessions() -> Vec<SessionId> {
        let Some(root) = sockets(|name| std::env::var_os(name), home_dir().as_deref()) else {
            return Vec::new();
        };
        active_sessions_in(&root.join("namespaces"))
    }
}

/// Sessions with a live `agent-browser` daemon in their `icebow-<id>` folder under `namespaces`.
fn active_sessions_in(namespaces: &Path) -> Vec<SessionId> {
    let Ok(entries) = std::fs::read_dir(namespaces) else {
        return Vec::new();
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some(id) = name.strip_prefix("icebow-").filter(|id| !id.is_empty()) else { continue };
        if has_live_browser(&entry.path()) {
            sessions.push(SessionId(id.to_owned()));
        }
    }
    sessions.sort_by(|a, b| a.0.cmp(&b.0));
    sessions
}

/// Whether `namespace_dir` holds at least one live `agent-browser` daemon.
fn has_live_browser(namespace_dir: &Path) -> bool {
    dir_has_live_browser(&namespace_dir.join("run")) || dir_has_live_browser(namespace_dir)
}

/// Whether `dir` holds a live `agent-browser` daemon marker.
///
/// `agent-browser` removes `.pid`, `.sock` (Unix), and `.port` (Windows) on `close`, but leaves
/// `.lock` and `.target` files behind in `run/`. Only live daemon markers count, and when a
/// `.pid` file is present for a session stem its process must still be alive so a crashed daemon
/// does not leave the indicator stuck.
fn dir_has_live_browser(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut pids: HashMap<OsString, bool> = HashMap::new();
    let mut endpoints: Vec<OsString> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else { continue };
        let Some(stem) = path.file_stem() else { continue };
        match ext {
            "pid" => {
                let alive = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|raw| raw.trim().parse::<u32>().ok())
                    .is_some_and(pid_is_alive);
                pids.insert(stem.to_os_string(), alive);
            }
            "sock" | "port" => endpoints.push(stem.to_os_string()),
            _ => {}
        }
    }
    if pids.values().any(|&alive| alive) {
        return true;
    }
    endpoints.iter().any(|stem| !pids.contains_key(stem))
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 checks process existence without delivering a signal.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn pid_is_alive(pid: u32) -> bool {
    pid > 0
}

impl Kept {
    /// What the person set in agent-browser's `config`, or in the environment variables `set` says
    /// the host has. A key in the config counts whatever its value: false is a choice too.
    fn of(config: &Value, set: impl Fn(&str) -> bool) -> Kept {
        let has = |key: &str| !config[key].is_null();
        Kept { engine: set(ENGINE) || has("executablePath"), dialogs: set(NO_DIALOGS) || has("noAutoDialog") }
    }
}

/// agent-browser's config: the file AGENT_BROWSER_CONFIG names, else ~/.agent-browser/config.json.
/// Its project file, ./agent-browser.json, takes neither key Icebow would set.
fn config() -> Value {
    let named = std::env::var_os("AGENT_BROWSER_CONFIG").map(PathBuf::from);
    let file = named.or_else(|| home_dir().map(|home| home.join(".agent-browser").join("config.json")));
    file.map(|file| read_config(&file)).unwrap_or_default()
}

/// The config in `file`: nothing, when there is none or it does not read as JSON.
fn read_config(file: &Path) -> Value {
    std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

/// Where agent-browser keeps its daemons' sockets, a folder for each namespace in it, as `var` gives
/// the host's environment: AGENT_BROWSER_SOCKET_DIR, else agent-browser in XDG_RUNTIME_DIR, else
/// ~/.agent-browser.
fn sockets(var: impl Fn(&str) -> Option<OsString>, home: Option<&Path>) -> Option<PathBuf> {
    let set = |name: &str| var(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    set("AGENT_BROWSER_SOCKET_DIR")
        .or_else(|| set("XDG_RUNTIME_DIR").map(|runtime| runtime.join("agent-browser")))
        .or_else(|| home.map(|home| home.join(".agent-browser")))
}

/// A Chrome or Edge already on this computer, so that agent-browser runs it rather than download a
/// Chrome of its own. Never Chromium, whose snap build hangs it (its issue #2673).
fn installed_engine() -> Option<PathBuf> {
    let first = |places: Vec<Option<PathBuf>>| places.into_iter().flatten().find(|program| program.is_file());
    match std::env::consts::OS {
        "macos" => {
            let chrome = Path::new("Google Chrome.app/Contents/MacOS/Google Chrome");
            first(vec![
                Some(Path::new("/Applications").join(chrome)),
                home_dir().map(|home| home.join("Applications").join(chrome)),
                Some(PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge")),
            ])
        }
        "windows" => {
            let under =
                |root: &str, program: &str| std::env::var_os(root).map(|root| PathBuf::from(root).join(program));
            let (edge, chrome) = (r"Microsoft\Edge\Application\msedge.exe", r"Google\Chrome\Application\chrome.exe");
            first(vec![
                under("ProgramFiles(x86)", edge),
                under("ProgramFiles", edge),
                under("ProgramFiles", chrome),
                under("ProgramFiles(x86)", chrome),
                under("LOCALAPPDATA", chrome),
            ])
        }
        _ => ["google-chrome-stable", "google-chrome", "microsoft-edge-stable", "microsoft-edge"]
            .into_iter()
            .find_map(on_path),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
    const EDGE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";

    fn browser(engine: Option<&str>, windows: bool, kept: Kept) -> Browser {
        let session = SessionId("w8".to_owned());
        Browser::new("agent-browser".into(), &session, engine.map(PathBuf::from), windows, kept, None)
    }

    fn env(browser: &Browser) -> Vec<(&str, &str)> {
        browser.env().iter().map(|(name, value)| (*name, value.to_str().unwrap())).collect()
    }

    const OWN: [(&str, &str); 2] = [(NAMESPACE, "icebow-w8"), (SESSION, "icebow-w8")];

    #[test]
    fn a_session_has_browsers_of_its_own_run_on_the_chrome_or_edge_found_here() {
        let found = browser(Some(CHROME), false, Kept::default());
        assert_eq!(env(&found), [OWN[0], OWN[1], (ENGINE, CHROME)]);
        assert_eq!(env(&browser(None, false, Kept::default())), OWN);
    }

    #[test]
    fn only_on_windows_does_agent_browser_leave_dialogs_to_the_agent() {
        let windows = browser(Some(EDGE), true, Kept::default());
        assert_eq!(env(&windows), [OWN[0], OWN[1], (ENGINE, EDGE), (NO_DIALOGS, "1")]);
        assert_eq!(env(&browser(None, true, Kept::default())), [OWN[0], OWN[1], (NO_DIALOGS, "1")]);
        assert_eq!(env(&browser(None, false, Kept::default())), OWN);
    }

    #[test]
    fn what_the_person_set_themselves_is_kept() {
        let engine = Kept { engine: true, dialogs: false };
        assert_eq!(env(&browser(Some(EDGE), true, engine)), [OWN[0], OWN[1], (NO_DIALOGS, "1")]);
        let dialogs = Kept { engine: false, dialogs: true };
        assert_eq!(env(&browser(Some(EDGE), true, dialogs)), [OWN[0], OWN[1], (ENGINE, EDGE)]);
        let both = Kept { engine: true, dialogs: true };
        assert_eq!(env(&browser(Some(EDGE), true, both)), OWN);
    }

    #[test]
    fn the_person_sets_agent_browser_in_the_hosts_environment_or_in_its_config() {
        let nothing = |_: &str| false;
        let config = json!({ "executablePath": "/opt/chrome/chrome", "headed": true });
        assert_eq!(Kept::of(&config, nothing), Kept { engine: true, dialogs: false });
        assert_eq!(Kept::of(&json!({ "noAutoDialog": false }), nothing), Kept { engine: false, dialogs: true });
        assert_eq!(Kept::of(&json!({ "headed": true }), nothing), Kept::default());
        assert_eq!(Kept::of(&Value::Null, |name| name == ENGINE), Kept { engine: true, dialogs: false });
        assert_eq!(Kept::of(&Value::Null, |name| name == NO_DIALOGS), Kept { engine: false, dialogs: true });
    }

    #[test]
    fn a_missing_or_unreadable_config_means_the_person_set_nothing() {
        let folder = std::env::temp_dir().join(format!("icebow-browser-config-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (missing, garbled) = (folder.join("missing.json"), folder.join("garbled.json"));
        std::fs::write(&garbled, "{ \"executablePath\": ").unwrap();
        assert_eq!(Kept::of(&read_config(&missing), |_| false), Kept::default());
        assert_eq!(Kept::of(&read_config(&garbled), |_| false), Kept::default());
        std::fs::write(&garbled, r#"{ "noAutoDialog": true }"#).unwrap();
        assert_eq!(Kept::of(&read_config(&garbled), |_| false), Kept { engine: false, dialogs: true });
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn the_namespace_is_kept_where_agent_browser_keeps_its_sockets() {
        let home = Path::new("/home/rocky");
        let given = |pairs: &'static [(&str, &str)]| {
            move |name: &str| pairs.iter().find(|(set, _)| *set == name).map(|(_, value)| OsString::from(value))
        };
        assert_eq!(sockets(given(&[]), Some(home)), Some(home.join(".agent-browser")));
        assert_eq!(sockets(given(&[]), None), None);
        let runtime = given(&[("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(sockets(runtime, Some(home)), Some(PathBuf::from("/run/user/1000/agent-browser")));
        let both = given(&[("XDG_RUNTIME_DIR", "/run/user/1000"), ("AGENT_BROWSER_SOCKET_DIR", "/tmp/ab")]);
        assert_eq!(sockets(both, Some(home)), Some(PathBuf::from("/tmp/ab")));
        assert_eq!(sockets(given(&[("AGENT_BROWSER_SOCKET_DIR", "")]), Some(home)), Some(home.join(".agent-browser")));
        let session = SessionId("w8".to_owned());
        let kept = Browser::new("agent-browser".into(), &session, None, false, Kept::default(), Some("/tmp/ab".into()));
        assert_eq!(kept.folder, Some(PathBuf::from("/tmp/ab/namespaces/icebow-w8")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_removes_the_namespaces_folder_and_nothing_around_it_once_its_browsers_closed() {
        let sockets = std::env::temp_dir().join(format!("icebow-browser-sockets-{}", std::process::id()));
        let (ours, theirs) = (sockets.join("namespaces/icebow-w8/run"), sockets.join("namespaces/icebow-w9/run"));
        for folder in [&ours, &theirs] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("default.lock"), "").unwrap();
        }
        std::fs::write(sockets.join("default.lock"), "").unwrap();
        let session = SessionId("w8".to_owned());
        let closed = |by: &str| Browser::new(by.into(), &session, None, false, Kept::default(), Some(sockets.clone()));
        closed("false").close().await;
        assert!(ours.is_dir(), "a browser that may still run keeps its folder");
        closed("true").close().await;
        assert!(!sockets.join("namespaces/icebow-w8").exists());
        assert!(theirs.join("default.lock").is_file() && sockets.join("default.lock").is_file());
        let _ = std::fs::remove_dir_all(&sockets);
    }

    #[test]
    fn active_sessions_lists_only_live_icebow_namespaces() {
        let root = std::env::temp_dir().join(format!("icebow-browser-active-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let namespaces = root.join("namespaces");
        std::fs::create_dir_all(namespaces.join("icebow-w2/run")).unwrap();
        std::fs::create_dir_all(namespaces.join("icebow-w3/run")).unwrap();
        std::fs::create_dir_all(namespaces.join("icebow-w4/run")).unwrap();
        std::fs::create_dir_all(namespaces.join("icebow-w9/run")).unwrap();
        std::fs::create_dir_all(namespaces.join("icebow-empty/run")).unwrap();
        std::fs::create_dir_all(namespaces.join("other-tool/run")).unwrap();

        // Live Unix socket without pid file -> active.
        std::fs::write(namespaces.join("icebow-w2/run/default.sock"), "").unwrap();
        // Live Windows port file -> active.
        std::fs::write(namespaces.join("icebow-w3/run/default.port"), "9222").unwrap();
        // Live daemon with current process PID -> active.
        std::fs::write(namespaces.join("icebow-w4/run/default.pid"), format!("{}\n", std::process::id())).unwrap();
        // Closed browser leaves .lock and .target behind -> NOT active.
        std::fs::write(namespaces.join("icebow-w9/run/default.lock"), "").unwrap();
        std::fs::write(namespaces.join("icebow-w9/run/default.target"), "about:blank").unwrap();
        // Non-Icebow namespace -> ignored.
        std::fs::write(namespaces.join("other-tool/run/default.sock"), "").unwrap();

        #[cfg(unix)]
        {
            // Crashed daemon: .sock + .pid for a dead process -> NOT active.
            std::fs::create_dir_all(namespaces.join("icebow-w10/run")).unwrap();
            std::fs::write(namespaces.join("icebow-w10/run/default.sock"), "").unwrap();
            std::fs::write(namespaces.join("icebow-w10/run/default.pid"), "99999999\n").unwrap();
        }

        assert_eq!(
            active_sessions_in(&namespaces),
            vec![SessionId("w2".to_owned()), SessionId("w3".to_owned()), SessionId("w4".to_owned())]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn closing_skips_spawning_when_namespace_was_never_used() {
        let sockets = std::env::temp_dir().join(format!("icebow-browser-unused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sockets);
        std::fs::create_dir_all(&sockets).unwrap();
        let marker = sockets.join("ran");
        let script = sockets.join("fake-agent-browser");
        std::fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let session = SessionId("w8".to_owned());
        let browser = Browser::new(script, &session, None, false, Kept::default(), Some(sockets.clone()));
        browser.close().await;
        assert!(!marker.exists(), "unused namespace must not spawn agent-browser");
        let _ = std::fs::remove_dir_all(&sockets);
    }
}
