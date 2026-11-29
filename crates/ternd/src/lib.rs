//! Tern's daemon (`docs/architecture.md`): it owns sessions, their agents and the store on a host,
//! and answers the host's own screen on this machine.
//!
//! A session's turns are taken by an agent the host has installed, reached over ACP, in the folders
//! of the session's projects. A host with no agent has a stand-in that does nothing and says so.
//! What a turn changed in a repository is kept and compared (`files`), and served as a page
//! (`router`). The link to other devices arrives in a later slice of M1.

mod agent;
mod attached;
mod errand;
mod files;
mod host;
mod link;
mod machine;
mod projects;
mod router;
mod server;
mod store;
mod vouch;

use std::{path::PathBuf, time::Duration};

use anyhow::Result;

pub use agent::{KnownAgent, Listing, serve_tools};
pub use machine::{editors::Editor, permissions::here as permissions, service::start as keep_running};

/// How a daemon is set up.
#[derive(Debug, Clone)]
pub struct Config {
    /// Tern's folder on the host: the store and the socket live in it.
    pub home: PathBuf,
    /// How long the stand-in agent takes over each step.
    pub pace: Duration,
    /// A command that starts this host's agent for this run, which must speak ACP on its
    /// standard input and output: it is used unless the host's owner has chosen an agent.
    pub agent: Option<Vec<String>>,
    /// The agents this host can start by name, each with whether it is installed. With no
    /// command above and no choice, the first one found takes the turns; with none found, a
    /// stand-in does.
    pub agents: Vec<KnownAgent>,
    /// The editors a result can be opened in on this host.
    pub editors: Vec<Editor>,
    /// The command that starts Tern's own tools for an agent (`ternd tool`), which every
    /// agent this host starts is given: with them an agent can ask another computer to do
    /// work. With none, agents here have no tools of Tern's.
    pub tool: Option<Vec<String>>,
    /// Whether the host answers other devices, over the link.
    pub link: bool,
    /// Which relays it is reached through, across networks. With none named here, what the
    /// host was told (`ternd relay`), or else iroh's public relays.
    pub relays: Option<tern_link::Relays>,
}

/// The relays this host uses: what its configuration names, else what a person chose for it,
/// else the public ones.
fn relays_of(named: Option<tern_link::Relays>, host: &host::Host) -> tern_link::Relays {
    let chosen = || host.relays().and_then(|chosen| tern_link::Relays::named(&chosen).ok());
    named.or_else(chosen).unwrap_or(tern_link::Relays::Public)
}

/// The agent this user named for this run: what `TERN_AGENT` holds (a command line, or a
/// JSON list when a part of it has a space).
fn agent_of_this_run() -> Option<Vec<String>> {
    agent::command_line(&std::env::var("TERN_AGENT").ok()?)
}

impl Config {
    /// The daemon a person runs: `~/.tern`, the agents found on this machine, and a stand-in at
    /// a pace a person can follow if there is none.
    pub fn of_this_user() -> Self {
        Self {
            home: tern_link::home(),
            pace: Duration::from_millis(900),
            agent: agent_of_this_run(),
            agents: KnownAgent::known(),
            editors: Editor::found(),
            // This very program, asked to be the tools.
            tool: std::env::current_exe().ok().map(|own| vec![own.to_string_lossy().into_owned(), "tool".to_owned()]),
            link: true,
            // `TERN_RELAY` names them for one run: `public`, `off`, or a relay's address.
            relays: std::env::var("TERN_RELAY").ok().and_then(|named| tern_link::Relays::named(&named).ok()),
        }
    }
}

/// Until the process is asked to stop: an interrupt, or the ending a service manager asks for.
#[cfg(unix)]
async fn asked_to_stop() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let (mut interrupted, mut ended) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
    tokio::select! {
        _ = interrupted.recv() => {}
        _ = ended.recv() => {}
    }
    Ok(())
}

/// Until the process is asked to stop: Ctrl-C in its console.
#[cfg(not(unix))]
async fn asked_to_stop() -> Result<()> {
    Ok(tokio::signal::ctrl_c().await?)
}

/// Serves until the process is asked to stop, or cannot go on. Asked to stop, it first tells
/// the devices on the link that it is going: left to find out by the silence, they would go on
/// believing it there for a while.
pub async fn serve(config: Config) -> Result<()> {
    let door = tern_link::open_locally(&config.home, tern_link::Local::of_this_machine())?;
    let host = host::Host::open(&config.home, config.pace, config.agent, config.agents, config.editors, config.tool)?;
    host.keep_agents_up_to_date();
    host.disown_later();
    let link =
        if config.link { Some(link::listen(host.clone(), &relays_of(config.relays, &host)).await?) } else { None };
    let served = tokio::select! {
        served = server::accept(door, host) => served,
        stopped = asked_to_stop() => stopped,
    };
    if let Some(link) = link {
        link.close().await;
    }
    served
}

/// A daemon running on a thread of its own, for as long as this is kept. Its door for its own
/// screen is open by the time `start` returns.
pub struct Running {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// Starts a daemon inside this process: what tests and tools use in place of `ternd serve`.
pub fn start(config: Config) -> Result<Running> {
    let door = tern_link::open_locally(&config.home, tern_link::Local::of_this_machine())?;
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
            let (agents, editors) = (config.agents, config.editors);
            let opened = host::Host::open(&config.home, config.pace, config.agent, agents, editors, config.tool);
            let Ok(host) = opened else { return };
            host.keep_agents_up_to_date();
            host.disown_later();
            let link = if config.link {
                link::listen(host.clone(), &relays_of(config.relays, &host)).await.ok()
            } else {
                None
            };
            // The socket answers only once the host is on the link, if it is to be: a test
            // that asks for a pairing code at once gets one.
            let _ = ready.send(());
            tokio::select! {
                _ = server::accept(door, host) => {}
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
