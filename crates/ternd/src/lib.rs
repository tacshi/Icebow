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

pub use agent::{KnownAgent, Listing, serve_tools};
use machine::terminals::Terminals;
pub use machine::{editors::Editor, permissions::here as permissions, service::start as keep_running};

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub pace: Duration,
    pub agent: Option<Vec<String>>,
    pub agents: Vec<KnownAgent>,
    pub editors: Vec<Editor>,
    pub tool: Option<Vec<String>>,
    pub link: bool,
    pub relays: Option<tern_link::Relays>,
}

fn relays_of(named: Option<tern_link::Relays>, host: &host::Host) -> tern_link::Relays {
    let chosen = || host.relays().and_then(|chosen| tern_link::Relays::named(&chosen).ok());
    named.or_else(chosen).unwrap_or(tern_link::Relays::Public)
}

fn agent_of_this_run() -> Option<Vec<String>> {
    agent::command_line(&std::env::var("TERN_AGENT").ok()?)
}

impl Config {
    pub fn of_this_user() -> Self {
        Self {
            home: tern_link::home(),
            pace: Duration::from_millis(900),
            agent: agent_of_this_run(),
            agents: KnownAgent::known(),
            editors: Editor::found(),
            tool: std::env::current_exe().ok().map(|own| vec![own.to_string_lossy().into_owned(), "tool".to_owned()]),
            link: true,
            relays: std::env::var("TERN_RELAY").ok().and_then(|named| tern_link::Relays::named(&named).ok()),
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
    let door = tern_link::open_locally(&config.home, tern_link::Local::of_this_machine())?;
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
    host.keep_agents_up_to_date();
    host.disown_later();
    host.watch_prompts();
    host.watch_landings();
    host.watch_ci();
    let relays = relays_of(config.relays, &host);
    let link = if config.link { Some(link::listen(host.clone(), terminals.clone(), &relays).await?) } else { None };
    let served = tokio::select! {
        served = server::accept(door, host, terminals) => served,
        stopped = asked_to_stop() => stopped,
    };
    if let Some(link) = link {
        link.close().await;
    }
    served
}

pub struct Running {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub fn start(config: Config) -> Result<Running> {
    let door = tern_link::open_locally(&config.home, tern_link::Local::of_this_machine())?;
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
            let Ok(host) = opened else { return };
            host.keep_agents_up_to_date();
            host.disown_later();
            host.watch_prompts();
            host.watch_landings();
            host.watch_ci();
            let link = if config.link {
                link::listen(host.clone(), terminals.clone(), &relays_of(config.relays, &host)).await.ok()
            } else {
                None
            };
            let _ = ready.send(());
            tokio::select! {
                _ = server::accept(door, host, terminals) => {}
                _ = stopped => {}
            }
            if let Some(link) = link {
                link.close().await;
            }
        });
    });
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
