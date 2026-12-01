use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use gannet_proto::AgentOffer;

use super::install::{ACP_REGISTRY, Installed, Offered, Registry, newer, on_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownAgent {
    pub id: String,
    pub name: String,
    pub command: Vec<String>,
    pub found: bool,
    pub listed: Option<Listing>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub registry: String,
    pub id: String,
}

const KNOWN: [(&str, &str, &str); 2] =
    [("claude-agent-acp", "Claude Code", "claude-acp"), ("codex-acp", "Codex", "codex-acp")];

impl KnownAgent {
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

pub(crate) fn command_line(written: &str) -> Option<Vec<String>> {
    let written = written.trim();
    let listed = serde_json::from_str::<Vec<String>>(written).ok();
    let parts = listed.unwrap_or_else(|| written.split_whitespace().map(str::to_owned).collect());
    (!parts.is_empty()).then_some(parts)
}

const FRESH: Duration = Duration::from_secs(60 * 60);
const SETTLING: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

pub(crate) struct Agents {
    known: Vec<KnownAgent>,
    folder: PathBuf,
    now: Mutex<Standing>,
}

#[derive(Default)]
struct Standing {
    installed: HashMap<String, Installed>,
    offered: HashMap<String, Offered>,
    installing: HashSet<String>,
    trouble: HashMap<String, String>,
    looked: Option<Instant>,
    updating: bool,
}

impl Agents {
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

    fn started(&self, agent: &KnownAgent) -> Option<(String, Vec<String>)> {
        let copy = self.now().installed.get(&agent.id).map(|installed| installed.command.clone());
        let command = copy.or_else(|| agent.found.then(|| agent.command.clone()))?;
        Some((agent.name.clone(), command))
    }

    pub(crate) fn start(&self, id: &str) -> Option<(String, Vec<String>)> {
        self.started(self.known.iter().find(|agent| agent.id == id)?)
    }

    pub(crate) fn first(&self) -> Option<(String, Vec<String>)> {
        self.known.iter().find_map(|agent| self.started(agent))
    }

    pub(crate) fn knows(&self, id: &str) -> bool {
        self.known.iter().any(|agent| agent.id == id)
    }

    pub(crate) fn called(&self, line: &str) -> Option<String> {
        self.known.iter().find(|agent| line.contains(&agent.id)).map(|agent| agent.name.clone())
    }

    pub(crate) fn offers(&self) -> Vec<AgentOffer> {
        let now = self.now();
        let offer = |agent: &KnownAgent| {
            let installed = now.installed.get(&agent.id);
            let version = installed.map(|installed| installed.version.clone()).unwrap_or_default();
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
                ..AgentOffer::default()
            }
        };
        self.known.iter().map(offer).collect()
    }

    pub(crate) fn updating(&self) -> bool {
        self.now().updating
    }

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

    fn begin(&self, id: &str) -> bool {
        let mut now = self.now();
        now.trouble.remove(id);
        now.installing.insert(id.to_owned())
    }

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
    fn the_agents_gannet_knows_are_claude_code_then_codex_each_in_the_acp_registry() {
        let known = KnownAgent::known();
        assert_eq!(known.iter().map(|agent| agent.name.as_str()).collect::<Vec<_>>(), ["Claude Code", "Codex"]);
        assert!(known.iter().all(|agent| agent.command == [agent.id.clone()]));
        let listed: Vec<_> =
            known.iter().filter_map(|agent| agent.listed.as_ref()).map(|listed| listed.id.as_str()).collect();
        assert_eq!(listed, ["claude-acp", "codex-acp"]);
    }
}
