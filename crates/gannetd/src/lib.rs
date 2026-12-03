mod agent;
mod attached;
mod errand;
mod files;
mod host;
mod link;
mod machine;
mod permit;
mod projects;
mod router;
mod server;
mod store;
mod vouch;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::Result;

pub use agent::{KnownAgent, Listing, profiles, serve_tools};
use machine::terminals::Terminals;
pub use machine::{
    editors::Editor,
    permissions::here as permissions,
    program::{Program, keep_own_bundle},
    service::{start as keep_running, stop as stop_running},
};

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub pace: Duration,
    pub agent: Option<Vec<String>>,
    pub agents: Vec<KnownAgent>,
    pub editors: Vec<Editor>,
    /// The gannetd the host starts for an agent's Gannet tools and to find what the system allows.
    /// With none, agents have no Gannet tools and the host finds what is allowed by itself.
    pub tool: Option<Program>,
    pub link: bool,
    pub relays: Option<gannet_link::Relays>,
}

fn relays_of(named: Option<gannet_link::Relays>, host: &host::Host) -> gannet_link::Relays {
    let chosen = || host.relays().and_then(|chosen| gannet_link::Relays::named(&chosen).ok());
    named.or_else(chosen).unwrap_or(gannet_link::Relays::Public)
}

fn agent_of_this_run() -> Option<Vec<String>> {
    agent::command_line(&std::env::var("GANNET_AGENT").ok()?)
}

impl Config {
    pub fn of_this_user() -> Self {
        Self {
            home: gannet_link::home(),
            pace: Duration::from_millis(900),
            agent: agent_of_this_run(),
            agents: KnownAgent::known(),
            editors: Editor::found(),
            tool: Some(Program::Own),
            link: true,
            relays: std::env::var("GANNET_RELAY").ok().and_then(|named| gannet_link::Relays::named(&named).ok()),
        }
    }
}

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

#[cfg(not(unix))]
async fn asked_to_stop() -> Result<()> {
    Ok(tokio::signal::ctrl_c().await?)
}

pub async fn serve(config: Config) -> Result<()> {
    let door = gannet_link::open_locally(&config.home, gannet_link::Local::of_this_machine())?;
    machine::service::write_pid(&config.home);
    let terminals = Arc::new(Terminals::default());
    let host = host::Host::open(
        &config.home,
        config.pace,
        config.agent,
        config.agents,
        config.editors,
        config.tool,
        terminals.clone(),
    )?;
    host.begin();
    let relays = relays_of(config.relays, &host);
    let link = if config.link { Some(link::listen(host.clone(), terminals.clone(), &relays).await?) } else { None };
    let served = tokio::select! {
        served = server::accept(door, host, terminals) => served,
        stopped = asked_to_stop() => stopped,
    };
    if let Some(link) = link {
        link.close().await;
    }
    machine::service::remove_pid(&config.home);
    served
}

pub struct Running {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub fn start(config: Config) -> Result<Running> {
    let door = gannet_link::open_locally(&config.home, gannet_link::Local::of_this_machine())?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (ready, is_ready) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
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
            let terminals = Arc::new(Terminals::default());
            let (home, tool) = (&config.home, config.tool);
            let opened = host::Host::open(home, config.pace, config.agent, agents, editors, tool, terminals.clone());
            let host = match opened {
                Ok(host) => host,
                Err(why) => {
                    let _ = ready.send(Err(why));
                    return;
                }
            };
            host.begin();
            let link = if config.link {
                match link::listen(host.clone(), terminals.clone(), &relays_of(config.relays, &host)).await {
                    Ok(listening) => Some(listening),
                    Err(why) => {
                        eprintln!("gannetd: link could not listen: {why:#}");
                        None
                    }
                }
            } else {
                None
            };
            let _ = ready.send(Ok(()));
            tokio::select! {
                _ = server::accept(door, host, terminals) => {}
                _ = stopped => {}
            }
            if let Some(link) = link {
                link.close().await;
            }
        });
    });
    match is_ready.recv() {
        Ok(Ok(())) => Ok(Running { stop: Some(stop), thread: Some(thread) }),
        Ok(Err(why)) => {
            let _ = thread.join();
            Err(why)
        }
        Err(_) => {
            let _ = thread.join();
            anyhow::bail!("The host stopped before it could start.")
        }
    }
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
