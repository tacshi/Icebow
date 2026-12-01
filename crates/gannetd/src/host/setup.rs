//! This host's settings and the agents it may start: which one takes a session, what each offers
//! to choose, and asking, installing and updating them.

use std::{
    collections::HashMap,
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Result, bail};
use gannet_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOffer, AgentOption, HostId, HostSettings, SessionId, THIS_COMPUTER,
};

use super::{
    pairing::Pairing,
    shared::{Change, NAME, Screen, Shared},
};
use crate::{
    agent::{self, Agents},
    store::Store,
};

const RELAYS: &str = "relays";
const AGENT: &str = "agent";
const COMMAND: &str = "command";

const HOST_NAME: usize = 40;

const OFFERS: &str = "offers:";
const COMMANDS: &str = "commands:";
const OPTION: &str = "option:";

#[derive(Debug, Clone)]
enum Probe {
    Asking,
    Heard,
    Failed(String),
}

pub(super) struct Setup {
    shared: Arc<Shared>,
    pairing: Arc<Pairing>,
    given: Option<Vec<String>>,
    agents: Arc<Agents>,
    probes: Mutex<HashMap<String, Probe>>,
}

impl Setup {
    pub(super) fn new(
        shared: Arc<Shared>,
        pairing: Arc<Pairing>,
        given: Option<Vec<String>>,
        agents: Arc<Agents>,
    ) -> Arc<Self> {
        Arc::new(Self { shared, pairing, given, agents, probes: Mutex::new(HashMap::new()) })
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    pub(super) fn relays(&self) -> Option<String> {
        self.store().setting(RELAYS).ok().flatten()
    }

    pub(super) fn set_relays(&self, relays: &str) -> Result<()> {
        let chosen = gannet_link::Relays::named(relays).map_err(anyhow::Error::msg)?;
        self.store().set(RELAYS, chosen.name())
    }

    fn called(&self, command: &[String]) -> String {
        let line = command.join(" ");
        if let Some(known) = self.agents.called(&line) {
            return known;
        }
        let program = command.first().map(Path::new);
        let ran = |program: &Path| {
            let runs = |ending: &OsStr| ["exe", "cmd", "bat"].iter().any(|runs| ending.eq_ignore_ascii_case(runs));
            cfg!(windows) && program.extension().is_some_and(runs)
        };
        let name = program.and_then(|program| if ran(program) { program.file_stem() } else { program.file_name() });
        name.map_or(line, |name| name.to_string_lossy().into_owned())
    }

    fn choice(&self) -> String {
        self.store().setting(AGENT).ok().flatten().unwrap_or_else(|| AGENT_AUTO.to_owned())
    }

    fn taking(&self) -> Option<(String, Vec<String>)> {
        self.taking_by(&self.choice())
    }

    pub(super) fn taking_for(&self, session: &SessionId) -> Option<(String, Vec<String>)> {
        let kept = self.store().agent_choice(session).ok().flatten();
        self.taking_by(&kept.unwrap_or_else(|| self.choice()))
    }

    pub(super) fn taking_by(&self, choice: &str) -> Option<(String, Vec<String>)> {
        match choice {
            AGENT_CUSTOM => {
                let written = self.store().setting(COMMAND).ok().flatten()?;
                agent::command_line(&written).map(|command| (self.called(&command), command))
            }
            AGENT_AUTO => {
                let given = self.given.clone().map(|command| (self.called(&command), command));
                given.or_else(|| self.agents.first())
            }
            id => self.agents.start(id),
        }
    }

    pub(super) fn pin(&self, asked: Option<&str>) -> Result<String> {
        let offers = self.agents.offers();
        let Some(asked) = asked.map(str::trim).filter(|asked| !asked.is_empty()) else {
            let choice = self.choice();
            let first = || offers.iter().find(|offer| offer.found).map(|offer| offer.id.clone());
            return Ok(if choice == AGENT_AUTO && self.given.is_none() { first().unwrap_or(choice) } else { choice });
        };
        let installed: Vec<&str> = offers.iter().filter(|offer| offer.found).map(|offer| offer.name.as_str()).collect();
        let installed = match installed.as_slice() {
            [] => "No agent is installed on it.".to_owned(),
            names => format!("Installed on it: {}.", names.join(", ")),
        };
        let named = |offer: &&AgentOffer| offer.id == asked || offer.name.eq_ignore_ascii_case(asked);
        let Some(offer) = offers.iter().find(named) else {
            bail!("This computer has no agent called {asked}. {installed}")
        };
        if !offer.found {
            bail!("{} is not installed on this computer. {installed}", offer.name)
        }
        Ok(offer.id.clone())
    }

    fn options(&self) -> Vec<AgentOption> {
        self.taking().map(|(agent, _)| self.options_of(&agent)).unwrap_or_default()
    }

    pub(super) fn options_of(&self, agent: &str) -> Vec<AgentOption> {
        let store = self.store();
        let said = store.setting(&format!("{OFFERS}{agent}")).ok().flatten();
        let mut options: Vec<AgentOption> = said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default();
        for option in &mut options {
            let chosen = store.setting(&format!("{OPTION}{agent}:{}", option.id)).ok().flatten();
            option.chosen =
                chosen.filter(|value| option.choices.iter().any(|choice| choice.value == *value)).unwrap_or_default();
        }
        options
    }

    pub(super) fn keep_options(&self, agent: &str, said: &[AgentOption]) -> Result<()> {
        self.store().set(&format!("{OFFERS}{agent}"), &serde_json::to_string(said)?)
    }

    fn commands_of(&self, agent: &str) -> Vec<AgentCommand> {
        let said = self.store().setting(&format!("{COMMANDS}{agent}")).ok().flatten();
        said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default()
    }

    pub(super) fn keep_commands(&self, agent: &str, said: &[AgentCommand]) -> Result<()> {
        self.store().set(&format!("{COMMANDS}{agent}"), &serde_json::to_string(said)?)
    }

    fn choose_option(&self, id: &str, value: &str) -> Result<()> {
        let Some((agent, _)) = self.taking() else { bail!("No agent would start on this host now.") };
        let options = self.options();
        let Some(option) = options.iter().find(|option| option.id == id) else {
            bail!("The agent on this host has not offered that to choose.")
        };
        let key = format!("{OPTION}{agent}:{id}");
        if value.is_empty() {
            return self.store().unset(&key);
        }
        if !option.choices.iter().any(|choice| choice.value == value) {
            bail!("{} cannot be set to that.", option.name)
        }
        self.store().set(&key, value)
    }

    pub(super) fn offered(&self, agent: &str, option: &str, value: &str) -> Result<()> {
        let options = self.options_of(agent);
        let Some(known) = options.iter().find(|known| known.id == option) else {
            bail!("The agent on this host has not offered that to choose.")
        };
        if !value.is_empty() && !known.choices.iter().any(|choice| choice.value == value) {
            bail!("{} cannot be set to that.", known.name)
        }
        Ok(())
    }

    pub(super) fn settings(&self) -> HostSettings {
        let kept = |key: &str| self.store().setting(key).ok().flatten();
        let probe = self.taking().and_then(|(name, _)| self.probes().get(&name).cloned());
        let system = match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            "linux" => "Linux",
            other => other,
        };
        let agents = self.agents.offers().into_iter().map(|offer| AgentOffer {
            options: self.options_of(&offer.name),
            commands: self.commands_of(&offer.name),
            ..offer
        });
        let taking = self.taking().map(|(name, _)| name);
        HostSettings {
            name: self.shared.name().unwrap_or_default(),
            agents: agents.collect(),
            updating: self.agents.updating(),
            agent: kept(AGENT).unwrap_or_else(|| AGENT_AUTO.to_owned()),
            command: kept(COMMAND).unwrap_or_default(),
            options: taking.as_deref().map(|agent| self.options_of(agent)).unwrap_or_default(),
            commands: taking.as_deref().map(|agent| self.commands_of(agent)).unwrap_or_default(),
            taking,
            asking: probe.as_ref().is_some_and(|probe| matches!(probe, Probe::Asking)),
            unheard: match probe {
                Some(Probe::Failed(why)) => why,
                _ => String::new(),
            },
            relays: self.relays().unwrap_or_else(|| gannet_link::Relays::Public.name().to_owned()),
            tailnet: self.pairing.tailnet(),
            build: env!("CARGO_PKG_VERSION").to_owned(),
            system: system.to_owned(),
            home: self.shared.home().to_string_lossy().into_owned(),
            unasked: self.pairing.unasked(&HostId(THIS_COMPUTER.to_owned())),
        }
    }

    pub(super) fn look_for_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.look(move || host.tell(Change::Settings));
        self.probe_agents();
    }

    pub(super) fn probe_agents(self: &Arc<Self>) {
        let taking = self.taking();
        let installed = self.agents.offers().into_iter().filter(|offer| offer.found);
        let others: Vec<_> = installed.filter_map(|offer| self.agents.start(&offer.id)).collect();
        let usual = taking.as_ref().map(|(name, _)| name.clone());
        for (name, command) in taking.into_iter().chain(others) {
            let again = match self.probes().get(&name) {
                None => true,
                Some(Probe::Failed(_)) => usual.as_ref() == Some(&name),
                Some(_) => false,
            };
            self.probe(name, command, again);
        }
    }

    fn probe(self: &Arc<Self>, name: String, command: Vec<String>, again: bool) {
        let heard = self.store().setting(&format!("{OFFERS}{name}")).ok().flatten().is_some();
        if heard || !again {
            return;
        }
        self.probes().insert(name.clone(), Probe::Asking);
        let host = self.clone();
        tokio::spawn(async move {
            let folder = host.shared.home().join("probe");
            let _ = tokio::fs::create_dir_all(&folder).await;
            let said = agent::probe(&command, &folder).await;
            let keep = |key: &str, said: String| drop(host.store().set(&format!("{key}{name}"), &said));
            let probe = match said {
                Ok((options, commands)) => {
                    if !options.is_empty() {
                        keep(OFFERS, serde_json::to_string(&options).unwrap_or_default());
                    }
                    if !commands.is_empty() {
                        keep(COMMANDS, serde_json::to_string(&commands).unwrap_or_default());
                    }
                    Probe::Heard
                }
                Err(why) => Probe::Failed(format!("{why:#}")),
            };
            host.probes().insert(name, probe);
            host.tell(Change::Settings);
        });
    }

    fn probes(&self) -> MutexGuard<'_, HashMap<String, Probe>> {
        self.probes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn install_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let host = self.clone();
        self.agents.install(id, move || {
            host.tell(Change::Settings);
            host.probe_agents();
        })
    }

    pub(super) fn update_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.update(move || host.tell(Change::Settings));
    }

    pub(super) fn keep_agents_up_to_date(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        self.agents.keep_up_to_date(move || {
            if let Some(host) = host.upgrade() {
                host.tell(Change::Settings);
            }
        });
    }

    pub(super) fn set(&self, key: &str, value: &str, screen: Screen) -> Result<()> {
        let value = value.trim();
        if let Some(option) = key.strip_prefix(OPTION) {
            return self.choose_option(option, value);
        }
        if screen == Screen::Elsewhere {
            bail!("A host's settings are changed on the host's own screen.")
        }
        match key {
            NAME if value.is_empty() => self.store().unset(NAME),
            NAME if value.chars().count() > HOST_NAME => {
                bail!("That name is too long: a computer's name is {HOST_NAME} characters at most.")
            }
            NAME => self.store().set(NAME, value),
            AGENT => {
                let known = value == AGENT_AUTO || value == AGENT_CUSTOM;
                if !known && !self.agents.knows(value) {
                    bail!("This host does not know an agent called {value}.")
                }
                self.store().set(AGENT, value)
            }
            COMMAND => self.store().set(COMMAND, value),
            RELAYS => self.set_relays(value),
            _ => bail!("This host has no setting called {key}. It may need updating."),
        }
    }
}
