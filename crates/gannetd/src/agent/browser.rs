//! A browser of its own for each session's agent, when agent-browser is on the PATH the host was
//! given. Gannet does not ship it: the agent drives it from the shell, and Gannet names the
//! session's browser, points it at a Chrome or Edge already installed, and closes it once the agent
//! ends.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use gannet_proto::SessionId;
use serde_json::Value;
use tokio::process::Command;

use super::install::on_path;
use crate::projects::home_dir;

/// How long agent-browser has to list its sessions, and then to close one.
const CLOSING: Duration = Duration::from_secs(30);

const SESSION: &str = "AGENT_BROWSER_SESSION";
const ENGINE: &str = "AGENT_BROWSER_EXECUTABLE_PATH";
const NO_DIALOGS: &str = "AGENT_BROWSER_NO_AUTO_DIALOG";

/// A session's browser in agent-browser: its agent opens it with its first command, and Gannet
/// closes it once the agent ends.
#[derive(Debug, Clone)]
pub(crate) struct Browser {
    program: PathBuf,
    name: String,
    env: Vec<(&'static str, OsString)>,
}

/// What the person set for agent-browser themselves, in the host's environment or in its config.
/// agent-browser takes environment variables over its config, so Gannet setting its own would
/// silently undo the person's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Kept {
    /// The browser it runs.
    engine: bool,
    /// Whether it answers a page's dialogs itself.
    dialogs: bool,
}

impl Browser {
    /// The session's browser, when agent-browser is on the PATH.
    pub(crate) fn for_session(session: &SessionId) -> Option<Browser> {
        let program = on_path("agent-browser")?;
        let kept = Kept::of(&config(), |name| std::env::var_os(name).is_some());
        Some(Browser::new(program, session, installed_engine(), cfg!(windows), kept))
    }

    fn new(program: PathBuf, session: &SessionId, engine: Option<PathBuf>, windows: bool, kept: Kept) -> Browser {
        let name = format!("gannet-{}", session.0);
        // Without its own name, every agent on the computer would share agent-browser's one browser.
        let mut env = vec![(SESSION, OsString::from(&name))];
        if let Some(engine) = engine.filter(|_| !kept.engine) {
            env.push((ENGINE, engine.into_os_string()));
        }
        // On Windows, an alert() agent-browser answers itself wedges the tab, and every command after
        // it waits 30 s and fails (its issue #2511). Left to the agent, `dialog accept` answers it.
        if windows && !kept.dialogs {
            env.push((NO_DIALOGS, "1".into()));
        }
        Browser { program, name, env }
    }

    /// What the session's agent is started with, so that its agent-browser commands reach this browser.
    pub(super) fn env(&self) -> &[(&'static str, OsString)] {
        &self.env
    }

    /// Closes the browser, if the agent opened one: closing one never opened leaves an empty lock
    /// file in ~/.agent-browser. On a failure, agent-browser closes it itself after an idle hour.
    pub(crate) async fn close(&self) {
        let mut listing = self.command();
        listing.args(["session", "list", "--json"]);
        let Ok(Ok(listed)) = tokio::time::timeout(CLOSING, listing.output()).await else { return };
        if sessions(&listed.stdout).contains(&self.name) {
            let mut closing = self.command();
            closing.args(["--session", &self.name, "close"]).stdout(Stdio::null()).stderr(Stdio::null());
            let _ = tokio::time::timeout(CLOSING, closing.status()).await;
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.stdin(Stdio::null()).kill_on_drop(true);
        command
    }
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
/// Its project file, ./agent-browser.json, takes neither key Gannet would set.
fn config() -> Value {
    let named = std::env::var_os("AGENT_BROWSER_CONFIG").map(PathBuf::from);
    let file = named.or_else(|| home_dir().map(|home| home.join(".agent-browser").join("config.json")));
    file.map(|file| read_config(&file)).unwrap_or_default()
}

/// The config in `file`: nothing, when there is none or it does not read as JSON.
fn read_config(file: &Path) -> Value {
    std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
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

/// The sessions `agent-browser session list --json` lists, as
/// `{"success":true,"data":{"sessions":["gannet-w8"]}}`: none, for anything else.
fn sessions(listed: &[u8]) -> Vec<String> {
    let listed: Value = serde_json::from_slice(listed).unwrap_or_default();
    let sessions = listed["data"]["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
    sessions.iter().filter_map(|session| session.as_str().map(str::to_owned)).collect()
}

#[cfg(test)]
impl Browser {
    /// A session's browser where agent-browser is installed and nothing else is.
    pub(super) fn plain(session: &str) -> Browser {
        Browser::new("agent-browser".into(), &SessionId(session.to_owned()), None, false, Kept::default())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CHROME: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
    const EDGE: &str = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe";

    fn browser(engine: Option<&str>, windows: bool, kept: Kept) -> Browser {
        Browser::new("agent-browser".into(), &SessionId("w8".to_owned()), engine.map(PathBuf::from), windows, kept)
    }

    fn env(browser: &Browser) -> Vec<(&str, &str)> {
        browser.env().iter().map(|(name, value)| (*name, value.to_str().unwrap())).collect()
    }

    #[test]
    fn a_session_has_a_browser_of_its_own_run_on_the_chrome_or_edge_found_here() {
        let found = browser(Some(CHROME), false, Kept::default());
        assert_eq!(found.name, "gannet-w8");
        assert_eq!(env(&found), [(SESSION, "gannet-w8"), (ENGINE, CHROME)]);
        assert_eq!(env(&browser(None, false, Kept::default())), [(SESSION, "gannet-w8")]);
    }

    #[test]
    fn only_on_windows_does_agent_browser_leave_dialogs_to_the_agent() {
        let windows = browser(Some(EDGE), true, Kept::default());
        assert_eq!(env(&windows), [(SESSION, "gannet-w8"), (ENGINE, EDGE), (NO_DIALOGS, "1")]);
        assert_eq!(env(&browser(None, true, Kept::default())), [(SESSION, "gannet-w8"), (NO_DIALOGS, "1")]);
        assert_eq!(env(&browser(None, false, Kept::default())), [(SESSION, "gannet-w8")]);
    }

    #[test]
    fn what_the_person_set_themselves_is_kept() {
        let engine = Kept { engine: true, dialogs: false };
        assert_eq!(env(&browser(Some(EDGE), true, engine)), [(SESSION, "gannet-w8"), (NO_DIALOGS, "1")]);
        let dialogs = Kept { engine: false, dialogs: true };
        assert_eq!(env(&browser(Some(EDGE), true, dialogs)), [(SESSION, "gannet-w8"), (ENGINE, EDGE)]);
        let both = Kept { engine: true, dialogs: true };
        assert_eq!(env(&browser(Some(EDGE), true, both)), [(SESSION, "gannet-w8")]);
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
        let folder = std::env::temp_dir().join(format!("gannet-browser-config-{}", std::process::id()));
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
    fn the_sessions_agent_browser_lists_are_read_and_garbage_lists_none() {
        let listed = br#"{"success":true,"data":{"sessions":["gannet-w99","default"]}}"#;
        assert_eq!(sessions(listed), ["gannet-w99", "default"]);
        assert!(sessions(br#"{"success":true,"data":{"sessions":[]}}"#).is_empty());
        assert!(sessions(br#"{"success":false,"error":"no daemon"}"#).is_empty());
        assert!(sessions(b"Error: something went wrong").is_empty());
        assert!(sessions(b"").is_empty());
    }
}
