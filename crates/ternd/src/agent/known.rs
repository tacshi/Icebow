//! The agents a host can start by name (`docs/agent-adapter.md`, "Finding agents"): the ACP
//! programs Tern knows, each a copy the host installed itself from the ACP Registry (`install`),
//! which it keeps up to date, or else the person's own where it is on their path. Which of them
//! takes a session's turns is its owner's choice (`host.rs`).

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use tern_proto::AgentOffer;

use super::install::{ACP_REGISTRY, Installed, Offered, Registry, newer, on_path};

/// An agent a host can start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownAgent {
    /// What the host knows it by: the name of its program.
    pub id: String,
    /// What a person calls it.
    pub name: String,
    /// The command that starts the person's own, speaking ACP on its standard input and output.
    pub command: Vec<String>,
    /// Whether the person's own is on this machine.
    pub found: bool,
    /// Where the host can install a copy of its own, if it can.
    pub listed: Option<Listing>,
}

/// Where an agent is listed for the host to install: the address of an ACP registry, and the
/// agent's id in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub registry: String,
    pub id: String,
}

/// The agents Tern knows by the name of their ACP program, in the order it prefers them, each
/// with its id in the ACP Registry.
const KNOWN: [(&str, &str, &str); 2] =
    [("claude-agent-acp", "Claude Code", "claude-acp"), ("codex-acp", "Codex", "codex-acp")];

impl KnownAgent {
    /// The agents Tern knows, each with whether the person has one installed on this machine.
    pub fn known() -> Vec<KnownAgent> {
        let known = |(id, name, listed): (&str, &str, &str)| KnownAgent {
            id: id.to_owned(),
            name: name.to_owned(),
            command: vec![id.to_owned()],
            found: on_path(id).is_some(),
            listed: Some(Listing { registry: ACP_REGISTRY.to_owned(), id: listed.to_owned() }),
        };
        KNOWN.into_iter().map(known).collect()
    }
}

/// A command as a person writes it: a command line, or a JSON list when a part of it has a
/// space. `None` if nothing was written.
pub(crate) fn command_line(written: &str) -> Option<Vec<String>> {
    let written = written.trim();
    let listed = serde_json::from_str::<Vec<String>>(written).ok();
    let parts = listed.unwrap_or_else(|| written.split_whitespace().map(str::to_owned).collect());
    (!parts.is_empty()).then_some(parts)
}

/// How long what a registry said is taken as standing, before a screen that opens asks again.
const FRESH: Duration = Duration::from_secs(60 * 60);
/// How long after it starts a host first updates its copies by itself, and how often after.
const SETTLING: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// The agents a host knows: which are installed and how each starts, the copies the host
/// installed itself, and what it last heard there is to install.
pub(crate) struct Agents {
    known: Vec<KnownAgent>,
    /// Where the host keeps its copies: a folder for each agent, by its id.
    folder: PathBuf,
    now: Mutex<Standing>,
}

/// How the host's own copies stand, each by its agent's id.
#[derive(Default)]
struct Standing {
    installed: HashMap<String, Installed>,
    /// What the registries offer, as they last said.
    offered: HashMap<String, Offered>,
    installing: HashSet<String>,
    /// Why the last install of one failed.
    trouble: HashMap<String, String>,
    /// When the registries were last read, or began to be.
    looked: Option<Instant>,
    /// Whether it is finding out which copies have newer versions, and updating those.
    updating: bool,
}

impl Agents {
    /// The agents in `known`, with the copies the host installed under `home`.
    pub(crate) fn open(home: &Path, known: Vec<KnownAgent>) -> Arc<Agents> {
        let folder = home.join("agents");
        let installed = known
            .iter()
            .filter(|agent| agent.listed.is_some())
            .filter_map(|agent| Some((agent.id.clone(), Installed::kept(&folder.join(&agent.id))?)))
            .collect();
        let now = Mutex::new(Standing { installed, ..Standing::default() });
        Arc::new(Agents { known, folder, now })
    }

    fn now(&self) -> MutexGuard<'_, Standing> {
        self.now.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// What `agent` is called and the command that starts it, if it is installed: the host's
    /// copy where it has one, which it keeps up to date, or else the person's own. One of
    /// theirs, installed once and never updated, would otherwise stand in its way.
    fn started(&self, agent: &KnownAgent) -> Option<(String, Vec<String>)> {
        let copy = self.now().installed.get(&agent.id).map(|installed| installed.command.clone());
        let command = copy.or_else(|| agent.found.then(|| agent.command.clone()))?;
        Some((agent.name.clone(), command))
    }

    /// What the agent known as `id` is called and the command that starts it, if it is
    /// installed.
    pub(crate) fn start(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.started(self.known.iter().find(|agent| agent.id == id)?)
    }

    /// The first agent installed, in the order Tern prefers them.
    pub(crate) fn first(&self) -> Option<(String, Vec<String>)> {
        self.known.iter().find_map(|agent| self.started(agent))
    }

    pub(crate) fn knows(&self, id: &str) -> bool {
        self.known.iter().any(|agent| agent.id == id)
    }

    /// What a person calls the agent a command line starts, where it names a known one's
    /// program.
    pub(crate) fn called(&self, line: &str) -> Option<String> {
        self.known.iter().find(|agent| line.contains(&agent.id)).map(|agent| agent.name.clone())
    }

    /// Each agent as the host's settings say it: whether it is installed, and what of it the
    /// host can install.
    pub(crate) fn offers(&self) -> Vec<AgentOffer> {
        let now = self.now();
        let offer = |agent: &KnownAgent| {
            let installed = now.installed.get(&agent.id);
            let version = installed.map(|installed| installed.version.clone()).unwrap_or_default();
            // With no copy of the host's, the version it would install, whether or not the
            // person has one of their own: once installed, the copy is the one used.
            let offered = now.offered.get(&agent.id);
            let latest = offered.filter(|offered| installed.is_none() || newer(&offered.version, &version));
            AgentOffer {
                id: agent.id.clone(),
                name: agent.name.clone(),
                found: agent.found || installed.is_some(),
                version,
                latest: latest.map(|offered| offered.version.clone()).unwrap_or_default(),
                installable: agent.listed.is_some(),
                installing: now.installing.contains(&agent.id),
                trouble: now.trouble.get(&agent.id).cloned().unwrap_or_default(),
                // What it offers is kept by the host, which adds it.
                ..AgentOffer::default()
            }
        };
        self.known.iter().map(offer).collect()
    }

    /// Whether it is finding out now which copies have newer versions, and updating those.
    pub(crate) fn updating(&self) -> bool {
        self.now().updating
    }

    /// Finds out what there is to install, where the host has not heard for a while: in the
    /// background, and `news` is called if the settings say anything new for it. Not hearing
    /// is no trouble: pressing Install says why.
    pub(crate) fn look(self: &Arc<Self>, news: impl FnOnce() + Send + 'static) {
        {
            let mut now = self.now();
            if now.looked.is_some_and(|looked| looked.elapsed() < FRESH) {
                return;
            }
            now.looked = Some(Instant::now());
        }
        let agents = self.clone();
        tokio::spawn(async move {
            let before = agents.offers();
            agents.read_offers().await;
            if agents.offers() != before {
                news();
            }
        });
    }

    /// Installs the host's copy of the agent known as `id`, or brings it up to the newest
    /// version, in the background: `done` is called when it has ended, well or not. Refused
    /// only for an agent the host cannot install.
    pub(crate) fn install(self: &Arc<Self>, id: &str, done: impl FnOnce() + Send + 'static) -> Result<()> {
        let Some(agent) = self.known.iter().find(|agent| agent.id == id) else {
            bail!("This host does not know an agent called {id}.")
        };
        let Some(listing) = agent.listed.clone() else { bail!("{} is not one this host installs.", agent.name) };
        let (id, name) = (agent.id.clone(), agent.name.clone());
        if !self.begin(&id) {
            return Ok(());
        }
        let agents = self.clone();
        tokio::spawn(async move {
            let registry = Registry::read(&listing.registry).await;
            match registry.map(|registry| registry.offered(&listing.id)) {
                Ok(Some(offered)) => agents.put_in(&id, &name, offered).await,
                Ok(None) => agents.end(&id, Err(anyhow!("The list of agents to install no longer has {name}"))),
                Err(why) => agents.end(&id, Err(why)),
            }
            done();
        });
        Ok(())
    }

    /// Finds out now which of the host's copies have newer versions, and updates those, in
    /// the background: `done` is called once it has ended. An agent the host has no copy of
    /// is left for its owner to install, and the person's own is theirs to keep.
    pub(crate) fn update(self: &Arc<Self>, done: impl FnOnce() + Send + 'static) {
        if std::mem::replace(&mut self.now().updating, true) {
            return;
        }
        let agents = self.clone();
        tokio::spawn(async move {
            agents.read_offers().await;
            for agent in agents.known.iter().filter(|agent| agent.listed.is_some()) {
                let behind = {
                    let now = agents.now();
                    let (installed, offered) = (now.installed.get(&agent.id), now.offered.get(&agent.id));
                    installed
                        .zip(offered)
                        .filter(|(installed, offered)| newer(&offered.version, &installed.version))
                        .map(|(_, offered)| offered.clone())
                };
                if let Some(offered) = behind.filter(|_| agents.begin(&agent.id)) {
                    agents.put_in(&agent.id, &agent.name, offered).await;
                }
            }
            agents.now().updating = false;
            done();
        });
    }

    /// Updates the host's copies by itself, as `update` does: a while after it starts, and
    /// again every few hours. `news` is called each time it has looked.
    pub(crate) fn keep_up_to_date(self: &Arc<Self>, news: impl Fn() + Clone + Send + 'static) {
        if self.known.iter().all(|agent| agent.listed.is_none()) {
            return;
        }
        let agents = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(SETTLING).await;
            loop {
                let Some(agents) = agents.upgrade() else { return };
                agents.update(news.clone());
                drop(agents);
                tokio::time::sleep(EVERY).await;
            }
        });
    }

    /// Reads what the registries offer now of each agent the host can install, and keeps it.
    /// A registry that cannot be read leaves what was heard before.
    async fn read_offers(&self) {
        let mut read: HashMap<&str, Option<Registry>> = HashMap::new();
        for agent in &self.known {
            let Some(listing) = &agent.listed else { continue };
            if !read.contains_key(listing.registry.as_str()) {
                read.insert(&listing.registry, Registry::read(&listing.registry).await.ok());
            }
            let offered = read[listing.registry.as_str()].as_ref().and_then(|registry| registry.offered(&listing.id));
            if let Some(offered) = offered {
                self.now().offered.insert(agent.id.clone(), offered);
            }
        }
        self.now().looked = Some(Instant::now());
    }

    /// Marks the agent `id` as installing, its last trouble forgotten. False if it already is.
    fn begin(&self, id: &str) -> bool {
        let mut now = self.now();
        now.trouble.remove(id);
        now.installing.insert(id.to_owned())
    }

    /// Installs what is `offered` of the agent `id`, called `name`, unless the host's copy is
    /// that version or newer, and notes how it went.
    async fn put_in(&self, id: &str, name: &str, offered: Offered) {
        let had = {
            let mut now = self.now();
            now.offered.insert(id.to_owned(), offered.clone());
            now.installed.get(id).cloned()
        };
        let installed = match had.filter(|had| !newer(&offered.version, &had.version)) {
            Some(had) => Ok(had),
            None => offered.install(&self.folder.join(id), id, name).await,
        };
        self.end(id, installed);
    }

    /// The install of the agent `id` has ended: with its copy, or with why not.
    fn end(&self, id: &str, installed: Result<Installed>) {
        let mut now = self.now();
        now.installing.remove(id);
        match installed {
            Ok(installed) => {
                now.installed.insert(id.to_owned(), installed);
            }
            Err(why) => {
                let why = format!("{why:#}");
                now.trouble.insert(id.to_owned(), if why.ends_with('.') { why } else { format!("{why}.") });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_reads_as_a_line_or_as_a_list() {
        assert_eq!(command_line(" node  adapter.js "), Some(vec!["node".into(), "adapter.js".into()]));
        let listed = r#"["/Applications/My Agent/agent", "--acp"]"#;
        assert_eq!(command_line(listed), Some(vec!["/Applications/My Agent/agent".into(), "--acp".into()]));
        assert_eq!(command_line("  "), None);
        assert_eq!(command_line("[]"), None);
    }

    #[test]
    fn the_agents_tern_knows_are_claude_code_then_codex_each_in_the_acp_registry() {
        let known = KnownAgent::known();
        assert_eq!(known.iter().map(|agent| agent.name.as_str()).collect::<Vec<_>>(), ["Claude Code", "Codex"]);
        assert!(known.iter().all(|agent| agent.command == [agent.id.clone()]));
        let listed: Vec<_> =
            known.iter().filter_map(|agent| agent.listed.as_ref()).map(|listed| listed.id.as_str()).collect();
        assert_eq!(listed, ["claude-acp", "codex-acp"]);
    }
}
