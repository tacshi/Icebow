//! Mayfly's daemon (`docs/architecture.md`): it owns Works, their agents and the store on a host,
//! and answers the host's own screen on a local socket.
//!
//! A Work's turns are taken by an agent the host has installed, reached over ACP, in the folders
//! of the Work's projects. A host with no agent has a stand-in that does nothing and says so.
//! What a turn changed in a repository is kept and compared (`files`), and served as a page
//! (`router`). The link to other devices arrives in a later slice of M1.

mod acp;
mod agent;
mod editors;
mod files;
mod host;
mod link;
mod projects;
mod router;
mod server;
mod shape;
mod stand_in;
mod store;

use std::{path::PathBuf, time::Duration};

use anyhow::Result;

pub use editors::Editor;

/// How a daemon is set up.
#[derive(Debug, Clone)]
pub struct Config {
    /// Mayfly's folder on the host: the store and the socket live in it.
    pub home: PathBuf,
    /// How long the stand-in agent takes over each step.
    pub pace: Duration,
    /// The command that starts this host's agent, which must speak ACP on its standard input and
    /// output. With none, the stand-in takes every turn.
    pub agent: Option<Vec<String>>,
    /// The editors a result can be opened in on this host.
    pub editors: Vec<Editor>,
    /// Whether the host answers other devices, over the link.
    pub link: bool,
    /// Which relays it is reached through, across networks. With none named here, what the
    /// host was told (`mayflyd relay`), or else iroh's public relays.
    pub relays: Option<mayfly_link::Relays>,
}

/// The relays this host uses: what its configuration names, else what a person chose for it,
/// else the public ones.
fn relays_of(named: Option<mayfly_link::Relays>, host: &host::Host) -> mayfly_link::Relays {
    let chosen = || host.relays().and_then(|chosen| mayfly_link::Relays::named(&chosen).ok());
    named.or_else(chosen).unwrap_or(mayfly_link::Relays::Public)
}

/// The agents Mayfly knows by the name of their ACP program, in the order it prefers them.
const KNOWN: [&str; 2] = ["claude-agent-acp", "codex-acp"];

/// The agent this user's host runs: what `MAYFLY_AGENT` names (a command line, or a JSON list
/// when a part of it has a space), or else the first known agent on the path.
fn agent_of_this_user() -> Option<Vec<String>> {
    if let Some(named) = std::env::var("MAYFLY_AGENT").ok().filter(|named| !named.trim().is_empty()) {
        let listed = serde_json::from_str::<Vec<String>>(&named).ok();
        return Some(listed.unwrap_or_else(|| named.split_whitespace().map(str::to_owned).collect()));
    }
    let path = std::env::var_os("PATH")?;
    KNOWN
        .iter()
        .find(|name| std::env::split_paths(&path).any(|folder| folder.join(name).is_file()))
        .map(|name| vec![(*name).to_owned()])
}

impl Config {
    /// The daemon a person runs: `~/.mayfly`, their own agent, and a stand-in at a pace a person
    /// can follow if they have none.
    pub fn of_this_user() -> Self {
        Self {
            home: mayfly_link::home(),
            pace: Duration::from_millis(900),
            agent: agent_of_this_user(),
            editors: Editor::found(),
            link: true,
            // `MAYFLY_RELAY` names them for one run: `public`, `off`, or a relay's address.
            relays: std::env::var("MAYFLY_RELAY").ok().and_then(|named| mayfly_link::Relays::named(&named).ok()),
        }
    }
}

/// Serves until the process is asked to stop (an interrupt, or the ending a service manager
/// asks for), or cannot go on. Asked to stop, it first tells the devices on the link that it
/// is going: left to find out by the silence, they would go on believing it there for a while.
#[cfg(unix)]
pub async fn serve(config: Config) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let listener = server::bind(&config.home)?;
    let host = host::Host::open(&config.home, config.pace, config.agent, config.editors)?;
    let link =
        if config.link { Some(link::listen(host.clone(), &relays_of(config.relays, &host)).await?) } else { None };
    let (mut interrupted, mut ended) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
    let served = tokio::select! {
        served = server::accept(listener, host) => served,
        _ = interrupted.recv() => Ok(()),
        _ = ended.recv() => Ok(()),
    };
    if let Some(link) = link {
        link.close().await;
    }
    served
}

/// Serves until the process ends.
#[cfg(not(unix))]
pub async fn serve(_config: Config) -> Result<()> {
    anyhow::bail!("mayflyd does not serve on this platform yet.")
}

/// A daemon running on a thread of its own, for as long as this is kept. Its socket is open
/// by the time `start` returns.
pub struct Running {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Starts a daemon inside this process: what tests and tools use in place of `mayflyd serve`.
#[cfg(unix)]
pub fn start(config: Config) -> Result<Running> {
    let listener = server::bind(&config.home)?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (ready, is_ready) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        // The link wants threads of its own; a host with none runs on this one.
        let mut runtime = if config.link {
            let mut several = tokio::runtime::Builder::new_multi_thread();
            several.worker_threads(2);
            several
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
        let runtime = runtime.enable_all().build().expect("a runtime");
        runtime.block_on(async move {
            let Ok(host) = host::Host::open(&config.home, config.pace, config.agent, config.editors) else { return };
            let link = if config.link {
                link::listen(host.clone(), &relays_of(config.relays, &host)).await.ok()
            } else {
                None
            };
            // The socket answers only once the host is on the link, if it is to be: a test
            // that asks for a pairing code at once gets one.
            let _ = ready.send(());
            tokio::select! {
                _ = server::accept(listener, host) => {}
                _ = stopped => {}
            }
            // The devices on the link are told the host is going.
            if let Some(link) = link {
                link.close().await;
            }
        });
    });
    // Until the host is on the link, or has failed to start.
    let _ = is_ready.recv();
    Ok(Running { stop: Some(stop), thread: Some(thread) })
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
