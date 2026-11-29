use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tern_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOffer, AgentOption, Call, Changes, ChoiceKind, Computer, Device,
    DeviceId, Event, FolderListing, Handed, HandedFile, HostId, HostSettings, Item, Opener, Project, ProjectId,
    Request, Saying, Seq, SessionId, SessionState, SessionSummary, THIS_COMPUTER,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::{
    agent::{self, Agents, Ask, Did, KnownAgent, Start},
    attached::{self, Pointed},
    files::{self, How, Line},
    machine::{editors::Editor, screen},
    projects,
    router::{self, Told},
    store::{Store, Taken},
    vouch,
};

const MOST_OPENED: usize = 12;
const OPEN_IN: &str = "open_in";
const BROWSER: &str = "browser";

const CHANGES: &str = include_str!("../../../apps-builtin/changes/index.html");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Screen {
    Own,
    Elsewhere,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent {
    pub session: SessionId,
    pub turn: Option<u64>,
    pub held: Option<String>,
}

impl Sent {
    pub(crate) fn answer(&self) -> Value {
        let mut answer = json!({ "session": self.session });
        if let Some(turn) = self.turn {
            answer["turn"] = json!(turn);
        }
        if let Some(held) = &self.held {
            answer["held"] = json!(held);
        }
        answer
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Change {
    Shell(Event),
    Item { session: SessionId, seq: Seq, item: Item },
    Untrusted(DeviceId),
    Settings,
    Saying { session: SessionId, text: String },
    Asking(bool),
}

const PROMPTS: Duration = Duration::from_secs(2);

const LOOKING: Duration = Duration::from_secs(3);

pub(crate) const MOST_HOPS: u32 = 3;

const DEVICE_NAME: usize = 40;

const RELAYS: &str = "relays";
const AGENT: &str = "agent";
const COMMAND: &str = "command";
const NAME: &str = "name";

const HOST_NAME: usize = 40;

const OFFERS: &str = "offers:";
const COMMANDS: &str = "commands:";
const OPTION: &str = "option:";

const UNASKED: &str = "unasked:";
const VOUCHED: &str = "vouched:";
const VOUCHED_FOR: &str = "vouched-for:";
const REFUSED: &str = "refused:";
const DISOWN: &str = "disown:";
const DISOWN_AGAIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
enum Probe {
    Asking,
    Heard,
    Failed(String),
}

struct Raised {
    request: String,
    answer: oneshot::Sender<String>,
}

struct Live {
    id: u64,
    name: String,
    asks: mpsc::UnboundedSender<Ask>,
    turn: u64,
}

pub(crate) struct Host {
    home: PathBuf,
    store: Mutex<Store>,
    changes: broadcast::Sender<Change>,
    live: Mutex<HashMap<SessionId, Live>>,
    starts: AtomicU64,
    given: Option<Vec<String>>,
    agents: Arc<Agents>,
    pace: Duration,
    doors: Mutex<HashMap<(SessionId, Screen), router::Door>>,
    handed: Mutex<HashMap<SessionId, router::Door>>,
    editors: Vec<Editor>,
    linked: OnceLock<tern_link::Linked>,
    here: Mutex<HashMap<DeviceId, u32>>,
    tool: Option<Vec<String>>,
    raised: Mutex<HashMap<SessionId, Raised>>,
    probes: Mutex<HashMap<String, Probe>>,
    disowning: AtomicBool,
    asking: AtomicBool,
}

impl Host {
    pub(crate) fn open(
        home: &Path,
        pace: Duration,
        given: Option<Vec<String>>,
        agents: Vec<KnownAgent>,
        editors: Vec<Editor>,
        tool: Option<Vec<String>>,
    ) -> Result<Arc<Self>> {
        let mut store = Store::open(&home.join("state.sqlite"))?;
        store.interrupt("Interrupted: the host stopped while this was running.")?;
        Ok(Arc::new(Self {
            home: home.to_path_buf(),
            store: Mutex::new(store),
            changes: broadcast::channel(256).0,
            live: Mutex::new(HashMap::new()),
            starts: AtomicU64::new(0),
            given,
            agents: Agents::open(home, agents),
            pace,
            doors: Mutex::new(HashMap::new()),
            handed: Mutex::new(HashMap::new()),
            editors,
            linked: OnceLock::new(),
            here: Mutex::new(HashMap::new()),
            tool,
            raised: Mutex::new(HashMap::new()),
            probes: Mutex::new(HashMap::new()),
            disowning: AtomicBool::new(false),
            asking: AtomicBool::new(false),
        }))
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn live(&self) -> MutexGuard<'_, HashMap<SessionId, Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub(crate) fn program(&self) -> Option<&Path> {
        self.tool.as_ref()?.first().map(Path::new)
    }

    pub(crate) fn linked(&self, linked: tern_link::Linked) {
        let _ = self.linked.set(linked);
    }

    pub(crate) fn relays(&self) -> Option<String> {
        self.store().setting(RELAYS).ok().flatten()
    }

    pub(crate) fn set_relays(&self, relays: &str) -> Result<()> {
        let chosen = tern_link::Relays::named(relays).map_err(anyhow::Error::msg)?;
        self.store().set(RELAYS, chosen.name())
    }

    pub(crate) fn name(&self) -> Option<String> {
        self.store().setting(NAME).ok().flatten().or_else(tern_link::machine_name)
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

    fn taking_for(&self, session: &SessionId) -> Option<(String, Vec<String>)> {
        let kept = self.store().agent_choice(session).ok().flatten();
        self.taking_by(&kept.unwrap_or_else(|| self.choice()))
    }

    fn taking_by(&self, choice: &str) -> Option<(String, Vec<String>)> {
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

    fn pin(&self, asked: Option<&str>) -> Result<String> {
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

    fn options_of(&self, agent: &str) -> Vec<AgentOption> {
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

    fn keep_options(&self, agent: &str, said: &[AgentOption]) -> Result<()> {
        self.store().set(&format!("{OFFERS}{agent}"), &serde_json::to_string(said)?)
    }

    fn commands_of(&self, agent: &str) -> Vec<AgentCommand> {
        let said = self.store().setting(&format!("{COMMANDS}{agent}")).ok().flatten();
        said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default()
    }

    fn keep_commands(&self, agent: &str, said: &[AgentCommand]) -> Result<()> {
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

    pub(crate) fn settings(&self) -> HostSettings {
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
            name: self.name().unwrap_or_default(),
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
            relays: self.relays().unwrap_or_else(|| tern_link::Relays::Public.name().to_owned()),
            tailnet: self
                .linked
                .get()
                .map(tern_link::Linked::tailnet)
                .unwrap_or_default()
                .iter()
                .map(ToString::to_string)
                .collect(),
            build: env!("CARGO_PKG_VERSION").to_owned(),
            system: system.to_owned(),
            home: self.home.to_string_lossy().into_owned(),
            unasked: self.unasked(&HostId(THIS_COMPUTER.to_owned())),
        }
    }

    pub(crate) fn look_for_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.look(move || host.tell(Change::Settings));
        self.probe_agents();
    }

    pub(crate) fn probe_agents(self: &Arc<Self>) {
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
            let folder = host.home.join("probe");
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

    pub(crate) fn install_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let host = self.clone();
        self.agents.install(id, move || {
            host.tell(Change::Settings);
            host.probe_agents();
        })
    }

    pub(crate) fn update_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.update(move || host.tell(Change::Settings));
    }

    pub(crate) fn keep_agents_up_to_date(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        self.agents.keep_up_to_date(move || {
            if let Some(host) = host.upgrade() {
                host.tell(Change::Settings);
            }
        });
    }

    pub(crate) fn set(&self, key: &str, value: &str) -> Result<()> {
        let value = value.trim();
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
            _ if key.starts_with(OPTION) => self.choose_option(&key[OPTION.len()..], value),
            _ => bail!("This host has no setting called {key}. It may need updating."),
        }
    }

    pub(crate) fn computers(&self) -> Vec<Computer> {
        let computer = |folder: std::path::PathBuf| {
            let id = tern_link::host_of(&folder)?;
            let name = tern_link::host_name(&folder).unwrap_or_else(|| "Another computer".to_owned());
            Some(Computer { unasked: self.unasked(&id), reach: tern_link::reach_of(&folder), id, name })
        };
        tern_link::others(&self.home).into_iter().filter_map(computer).collect()
    }

    pub(crate) fn unasked(&self, computer: &HostId) -> bool {
        self.store().setting(&format!("{UNASKED}{}", computer.0)).ok().flatten().is_some()
    }

    pub(crate) fn set_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        let key = format!("{UNASKED}{}", computer.0);
        if unasked { self.store().set(&key, "yes") } else { self.store().unset(&key) }
    }

    pub(crate) async fn reach(&self) -> Result<Value> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        Ok(json!({ "host": linked.host, "reach": linked.reach().await, "name": self.name() }))
    }

    pub(crate) fn whereabouts(&self) -> Option<impl Future<Output = Option<Vec<String>>> + Send + 'static> {
        let linked = self.linked.get()?.clone();
        Some(async move { linked.whereabouts().await })
    }

    pub(crate) fn join(&self, asking: &DeviceId, host: &HostId, reach: &[String], name: &str) -> Result<DeviceId> {
        if self.linked.get().is_some_and(|linked| linked.host == *host) {
            bail!("That is this computer itself.")
        }
        let folder = tern_link::other(&self.home, host);
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        let screen = tern_link::pair_with(&folder, host, reach, name.trim())?;
        tern_link::keep_screen(&folder, asking);
        self.tell_devices();
        Ok(screen)
    }

    pub(crate) fn trust_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        self.store().trust(device, name.trim())?;
        self.tell_devices();
        Ok(())
    }

    pub(crate) async fn invite(&self) -> Result<Value> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        let invitation = linked.invite().await;
        Ok(json!({ "code": invitation.code.digits(), "long": invitation.long.to_text() }))
    }

    pub(crate) fn trusts(&self, device: &DeviceId) -> bool {
        self.store().trusts(device).unwrap_or(false)
    }

    pub(crate) fn devices(&self) -> Result<Vec<Device>> {
        let here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut devices = self.store().devices()?;
        for device in &mut devices {
            device.here = here.contains_key(&device.id);
        }
        Ok(devices)
    }

    fn tell_devices(&self) {
        if let (Ok(devices), Ok(seq)) = (self.devices(), self.store().place()) {
            self.tell(Change::Shell(Event::Devices { seq, devices }));
        }
    }

    pub(crate) fn present(&self, device: &DeviceId, came: bool) {
        let mut here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let connections = here.entry(device.clone()).or_default();
        *connections = if came { *connections + 1 } else { connections.saturating_sub(1) };
        if *connections == 0 {
            here.remove(device);
        }
        drop(here);
        self.tell_devices();
    }

    pub(crate) fn name_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        let name = name.trim();
        if name.chars().count() > DEVICE_NAME {
            bail!("That name is too long: a device's name is {DEVICE_NAME} characters at most.")
        }
        if !self.store().name_device(device, Some(name).filter(|name| !name.is_empty()))? {
            bail!("That device is not paired with this host.")
        }
        self.tell_devices();
        Ok(())
    }

    pub(crate) fn remove_device(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        let vouched = self.store().setting(&format!("{VOUCHED}{}", device.0))?;
        if let Some((computer, of)) = vouched.as_deref().and_then(|vouched| vouched.split_once(' ')) {
            self.store().set(&format!("{REFUSED}{computer}:{of}"), "")?;
        }
        self.untrust(device)
    }

    fn untrust(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        if !self.store().untrust(device)? {
            bail!("That device is not paired with this host.")
        }
        self.forget_vouched(device)?;
        self.tell(Change::Untrusted(device.clone()));
        self.tell_devices();
        for computer in self.computers() {
            self.store().set(&format!("{DISOWN}{}:{}", computer.id.0, device.0), "")?;
        }
        self.disown_later();
        Ok(())
    }

    fn forget_vouched(&self, device: &DeviceId) -> Result<()> {
        let mut store = self.store();
        if let Some(vouched) = store.setting(&format!("{VOUCHED}{}", device.0))? {
            let (computer, of) = vouched.split_once(' ').unwrap_or_default();
            store.unset(&format!("{VOUCHED_FOR}{computer}:{of}"))?;
            store.unset(&format!("{VOUCHED}{}", device.0))?;
        }
        Ok(())
    }

    pub(crate) async fn introduce(
        &self,
        of: &DeviceId,
        computer: &HostId,
        device: &DeviceId,
        name: &str,
    ) -> Result<()> {
        let Some(there) = self.computers().into_iter().find(|known| known.id == *computer) else {
            bail!("This computer is not paired with that one.")
        };
        let vouch = Call::Vouch { device: device.clone(), name: name.trim().to_owned(), of: of.clone() };
        let name = self.name().unwrap_or_else(|| "Another computer".to_owned());
        match vouch::ask(&self.home, computer, name, vouch).await {
            Ok(_) => Ok(()),
            Err(why) => bail!("{} did not take this device: {why:#}", there.name),
        }
    }

    pub(crate) fn vouch(&self, by: &DeviceId, device: &DeviceId, name: &str, of: &DeviceId) -> Result<()> {
        let Some(computer) = vouch::computer_screened_by(&self.home, by) else {
            bail!("Only a computer this host is paired with can vouch for a device.")
        };
        if self.store().setting(&format!("{REFUSED}{}:{}", computer.0, of.0))?.is_some() {
            let here = self.name().unwrap_or_else(|| "this computer".to_owned());
            bail!("That device was removed on {here}. It can be paired there again with a code.")
        }
        let mut store = self.store();
        store.trust(device, name.trim())?;
        store.set(&format!("{VOUCHED}{}", device.0), &format!("{} {}", computer.0, of.0))?;
        store.set(&format!("{VOUCHED_FOR}{}:{}", computer.0, of.0), &device.0)?;
        drop(store);
        self.tell_devices();
        Ok(())
    }

    pub(crate) fn disown(self: &Arc<Self>, by: &DeviceId, of: &DeviceId) -> Result<()> {
        let Some(computer) = vouch::computer_screened_by(&self.home, by) else {
            bail!("Only a computer this host is paired with can take back a device.")
        };
        self.store().unset(&format!("{REFUSED}{}:{}", computer.0, of.0))?;
        let vouched = self.store().setting(&format!("{VOUCHED_FOR}{}:{}", computer.0, of.0))?;
        match vouched {
            Some(device) => self.untrust(&DeviceId(device)),
            None => Ok(()),
        }
    }

    pub(crate) fn watch_prompts(self: &Arc<Self>) {
        if !screen::WATCHES {
            return;
        }
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(PROMPTS).await;
                let Some(host) = host.upgrade() else { return };
                let asking = tokio::task::spawn_blocking(|| screen::prompt().is_some()).await.unwrap_or(false);
                if host.asking.swap(asking, Ordering::AcqRel) != asking {
                    host.tell(Change::Asking(asking));
                }
            }
        });
    }

    pub(crate) fn asking(&self) -> bool {
        self.asking.load(Ordering::Acquire)
    }

    pub(crate) fn disown_later(self: &Arc<Self>) {
        if self.disowning.swap(true, Ordering::AcqRel) {
            return;
        }
        let host = self.clone();
        tokio::spawn(async move {
            loop {
                let kept = host.store().settings_under(DISOWN).unwrap_or_default();
                let known: Vec<HostId> = host.computers().into_iter().map(|computer| computer.id).collect();
                let name = host.name().unwrap_or_else(|| "Another computer".to_owned());
                for (key, _) in &kept {
                    let (computer, of) = key[DISOWN.len()..].split_once(':').unwrap_or_default();
                    let computer = HostId(computer.to_owned());
                    let told = !known.contains(&computer)
                        || vouch::ask(
                            &host.home,
                            &computer,
                            name.clone(),
                            Call::Disown { of: DeviceId(of.to_owned()) },
                        )
                        .await
                        .is_ok();
                    if told {
                        let _ = host.store().unset(key);
                    }
                }
                let left = |host: &Host| host.store().settings_under(DISOWN).is_ok_and(|left| !left.is_empty());
                if !left(&host) {
                    host.disowning.store(false, Ordering::Release);
                    if !left(&host) || host.disowning.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                tokio::time::sleep(DISOWN_AGAIN).await;
            }
        });
    }

    pub(crate) fn serves(&self, port: u16) -> bool {
        let doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let handed = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        doors.values().chain(handed.values()).any(|door| door.port() == port)
    }

    fn outbox(&self, session: &SessionId) -> Result<PathBuf> {
        let outbox = self.home.join("handed").join(&session.0);
        std::fs::create_dir_all(&outbox).with_context(|| format!("could not make {}", outbox.display()))?;
        Ok(outbox)
    }

    pub(crate) fn inbox(&self, session: &SessionId) -> Result<PathBuf> {
        let inbox = self.home.join("received").join(&session.0);
        std::fs::create_dir_all(&inbox).with_context(|| format!("could not make {}", inbox.display()))?;
        Ok(inbox)
    }

    pub(crate) fn handed_files(&self, session: &SessionId) -> Vec<HandedFile> {
        let Ok(kept) = std::fs::read_dir(self.home.join("handed").join(&session.0)) else { return Vec::new() };
        let file = |entry: std::fs::DirEntry| {
            let about = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some(HandedFile { name, bytes: about.len(), at: String::new(), place: String::new() })
        };
        let mut files: Vec<HandedFile> = kept.flatten().filter_map(file).collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    fn look_handed(&self, session: &SessionId) {
        let files = self.handed_files(session);
        let handed = files.first().map(|first| Handed {
            files: files.len() as u32,
            bytes: files.iter().map(|file| file.bytes).sum(),
            name: first.name.clone(),
        });
        if let Ok(Some(event)) = self.store().handed(session, handed.as_ref()) {
            self.tell(Change::Shell(event));
        }
    }

    fn files_door(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        let mut doors = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(door) = doors.get(session) {
            return Ok(door.files());
        }
        let (host, of) = (Arc::downgrade(self), session.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let host = host.upgrade()?;
            let name = asked.get("name").filter(|_| path == router::GET)?;
            match name.split_once('/') {
                None => {
                    host.handed_files(&of).iter().any(|file| file.name == *name).then_some(())?;
                    Some(Told::File(host.home.join("handed").join(&of.0).join(name)))
                }
                Some((at, name)) => {
                    let attached = host.attached_files(&of);
                    attached.iter().any(|file| file.at == at && file.name == name).then_some(())?;
                    attached::kept_file(&host.home, at, name).map(Told::File)
                }
            }
        };
        let door = router::open("", Arc::new(told))?;
        let files = door.files();
        doors.insert(session.clone(), door);
        Ok(files)
    }

    pub(crate) fn open_files(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if self.handed_files(session).is_empty() {
            bail!("That session has handed over no files.")
        }
        self.files_door(session)
    }

    pub(crate) fn attached_files(&self, session: &SessionId) -> Vec<HandedFile> {
        self.store().attached(session).unwrap_or_default()
    }

    pub(crate) fn open_attached(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if self.attached_files(session).is_empty() {
            bail!("Nothing was attached in that session.")
        }
        self.files_door(session)
    }

    fn offered(&self, agent: &str, option: &str, value: &str) -> Result<()> {
        let options = self.options_of(agent);
        let Some(known) = options.iter().find(|known| known.id == option) else {
            bail!("The agent on this host has not offered that to choose.")
        };
        if !value.is_empty() && !known.choices.iter().any(|choice| choice.value == value) {
            bail!("{} cannot be set to that.", known.name)
        }
        Ok(())
    }

    pub(crate) fn prefer(&self, session: &SessionId, option: &str, value: &str) -> Result<()> {
        let agent = self.taking_for(session).map(|(agent, _)| agent).unwrap_or_default();
        self.offered(&agent, option, value)?;
        let value = Some(value).filter(|value| !value.is_empty());
        if let Some(event) = self.store().prefer(session, option, value)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn tell(&self, change: Change) {
        let _ = self.changes.send(change);
    }

    pub(crate) fn listen(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    pub(crate) fn snapshot(&self) -> Result<Event> {
        self.store().snapshot()
    }

    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        self.store().summary(session)
    }

    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        self.store().hops(session)
    }

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<(Seq, Item)>> {
        self.store().items_after(session, cursor)
    }

    pub(crate) fn add_project(&self, path: &str) -> Result<()> {
        let folder = projects::look(path)?;
        let mut store = self.store();
        let taken: Vec<String> = store.projects()?.into_iter().map(|project| project.name).collect();
        let name = projects::name(&folder.path, &taken);
        let added = store.add_project(&name, &folder.path.to_string_lossy(), folder.repository)?;
        drop(store);
        let Some(added) = added else { bail!("That folder is already a project.") };
        self.tell(Change::Shell(added));
        Ok(())
    }

    pub(crate) async fn list_folders(&self, path: Option<String>) -> Result<FolderListing> {
        let projects: Vec<String> = self.store().projects()?.into_iter().map(|project| project.path).collect();
        let asked = path.clone();
        let looked = tokio::task::spawn_blocking(move || match asked {
            Some(path) => projects::listed(&path, &projects),
            None => Ok(projects::places(&projects)),
        });
        match tokio::time::timeout(LOOKING, looked).await {
            Ok(looked) => looked?,
            Err(_) => Ok(FolderListing {
                at: path,
                unreadable: Some(
                    "This computer is asking, on its own screen, whether Tern may look in this folder. Answer it \
                     there, then try again."
                        .to_owned(),
                ),
                ..FolderListing::default()
            }),
        }
    }

    pub(crate) fn remove_project(&self, project: &ProjectId) -> Result<()> {
        let Some(removed) = self.store().remove_project(project)? else { bail!("That project is not on this host.") };
        self.tell(Change::Shell(removed));
        Ok(())
    }

    fn pointed(&self, session: &SessionId) -> Result<Pointed> {
        let store = self.store();
        let Event::Snapshot { sessions, .. } = store.snapshot()? else { bail!("a snapshot is a snapshot") };
        let known = sessions.into_iter().find(|known| known.id == *session);
        let known = known.context("A session that was pointed at is not on this host.")?;
        let (mut more, mut last) = (Vec::new(), None);
        for (_, item) in store.items_after(session, None)? {
            match item {
                Item::Said { text, .. } => more.push(text),
                Item::Message { text, .. } => last = Some(text),
                Item::Step { .. } | Item::Note { .. } | Item::Unknown => {}
            }
        }
        let unfinished = (known.state != SessionState::Done).then_some(known.says);
        Ok(Pointed { title: known.title, folders: store.folders(session)?, more, last, unfinished })
    }

    pub(crate) fn describe(&self, session: &SessionId) -> Result<Value> {
        let pointed = self.pointed(session)?;
        Ok(json!({ "title": pointed.title, "told": pointed.told() }))
    }

    pub(crate) fn attach(&self, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
        attached::put(&self.home, id, name, at, data)
    }

    pub(crate) fn send(self: &Arc<Self>, said: &Saying, screen: Screen) -> Result<Sent> {
        let text = said.text.trim();
        if text.is_empty() {
            bail!("There was nothing to do: the request was empty.")
        }
        let hops = said.from.as_ref().map_or(0, |asker| asker.hops + 1);
        if hops > MOST_HOPS {
            bail!(
                "Agents have passed this work along {MOST_HOPS} times since the person last said something: it \
                 goes no further. Say what is needed in your own answer instead."
            )
        }
        if said.session.is_some() && !said.folders.is_empty() {
            bail!("A session goes on in the folders it began in: other folders need a new session.")
        }
        let about = said.about.as_deref().map(str::trim).filter(|words| !words.is_empty());
        let choice = match (&said.session, &said.agent) {
            (Some(_), Some(_)) => bail!("A session keeps the agent it began with: another agent needs a new session."),
            (Some(_), None) => None,
            (None, asked) => Some(self.pin(asked.as_deref())?),
        };
        let agent = match (&said.session, &choice) {
            (Some(session), _) => self.taking_for(session),
            (None, choice) => choice.as_deref().and_then(|choice| self.taking_by(choice)),
        };
        let agent = agent.map(|(agent, _)| agent).unwrap_or_default();
        for chosen in &said.chosen {
            self.offered(&agent, &chosen.id, &chosen.value)?;
        }
        let pointed: Vec<Pointed> = said.mentions.iter().map(|session| self.pointed(session)).collect::<Result<_>>()?;
        if let Some(session) = &said.session
            && let Some(held) = self.hold(session, said, screen)?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let files = attached::taken(&self.home, &said.files, screen == Screen::Own)?;
        let asker =
            said.from.as_ref().map(|asker| format!("\u{201c}{}\u{201d} on {}", asker.title.trim(), asker.on.trim()));
        let session = match (&said.session, &choice) {
            (Some(session), _) => {
                let said = Item::Said { text: text.to_owned(), about: about.map(str::to_owned), from: asker.clone() };
                self.again(session, said, hops)?
            }
            (None, choice) => {
                let mut projects = said.projects.clone();
                for folder in &said.folders {
                    projects.push(self.project_at(folder)?);
                }
                let choice = choice.as_deref().unwrap_or(AGENT_AUTO);
                let session = self.begin(text, &projects, choice, hops)?;
                if let Some(asker) = &asker {
                    self.step(&session, &format!("Asked by the agent of {asker}"));
                }
                session
            }
        };
        for chosen in &said.chosen {
            self.prefer(&session, &chosen.id, &chosen.value)?;
        }
        let kept: Vec<HandedFile> = files.iter().filter_map(|file| attached::listed_file(&self.home, file)).collect();
        if let Some(event) = self.store().attach(&session, &kept)? {
            self.tell(Change::Shell(event));
        }
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();
        if !names.is_empty() {
            self.step(&session, &format!("Attached {}", attached::listed(&names)));
        }
        let here = pointed.iter().map(|session| format!("\u{201c}{}\u{201d}", session.title));
        let there = said
            .brought
            .iter()
            .map(|session| format!("\u{201c}{}\u{201d} on {}", session.title.trim(), session.on.trim()));
        let titles: Vec<String> = here.chain(there).collect();
        if !titles.is_empty() {
            self.step(&session, &format!("Pointed at {}", attached::listed(&titles)));
        }
        let quoted = |words: &str| words.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
        let mut asked = match about {
            Some(words) => format!("About this, from what you showed me:\n\n{}\n\n{text}", quoted(words)),
            None => text.to_owned(),
        };
        for other in &pointed {
            asked = format!("{asked}\n\n{}", other.told());
        }
        for other in &said.brought {
            asked = format!("{asked}\n\n{}", attached::elsewhere(&other.text, &other.on));
        }
        if let Some(asker) = &said.from {
            asked = format!("{}\n\n{asked}", attached::asked_by(asker));
        }
        let turn = self.store().turn(&session)?;
        self.ask(&session, &asked, files)?;
        Ok(Sent { session, turn: Some(turn), held: None })
    }

    fn hold(&self, session: &SessionId, said: &Saying, screen: Screen) -> Result<Option<String>> {
        let sent = Call::Send(Saying { projects: Vec::new(), session: Some(session.clone()), ..said.clone() });
        let sent = json!({ "own": screen == Screen::Own, "call": sent });
        let Some((held, event)) = self.store().hold(session, said.text.trim(), sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
    }

    pub(crate) fn withdraw(&self, session: &SessionId, held: &str) -> Result<()> {
        let Some(event) = self.store().withdraw(session, held)? else { bail!("That is no longer waiting to be sent.") };
        self.tell(Change::Shell(event));
        Ok(())
    }

    pub(crate) fn release(self: &Arc<Self>, session: &SessionId) -> Result<bool> {
        let Some((sent, event)) = self.store().unhold(session)? else { return Ok(false) };
        self.tell(Change::Shell(event));
        let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
        let Ok(Call::Send(said)) = serde_json::from_value(sent["call"].clone()) else {
            bail!("What was held for that session could not be read.")
        };
        if said.session.as_ref() != Some(session) {
            bail!("What was held for that session could not be read.")
        }
        self.send(&said, screen).map(|_| true)
    }

    pub(crate) fn settle_seen(&self, session: &SessionId) -> Result<()> {
        if let Some(event) = self.store().settled(session)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    pub(crate) fn archive(&self, session: &SessionId, archived: bool) -> Result<()> {
        if let Some(event) = self.store().archive(session, archived)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn project_at(&self, path: &str) -> Result<ProjectId> {
        let folder = projects::look(path)?;
        let at = folder.path.to_string_lossy().into_owned();
        let found = || -> Result<Option<ProjectId>> {
            Ok(self.store().projects()?.into_iter().find(|project| project.path == at).map(|project| project.id))
        };
        if let Some(project) = found()? {
            return Ok(project);
        }
        self.add_project(&at)?;
        found()?.context("That folder became a project, and then was not one.")
    }

    fn begin(&self, text: &str, projects: &[ProjectId], choice: &str, hops: u32) -> Result<SessionId> {
        let agent = self.taking_by(choice).map(|(name, _)| name).unwrap_or_default();
        let mut store = self.store();
        let known = store.projects()?;
        let chosen: Vec<Project> = projects
            .iter()
            .map(|id| {
                known
                    .iter()
                    .find(|project| project.id == *id)
                    .cloned()
                    .context("That project is no longer on this host.")
            })
            .collect::<Result<_>>()?;
        let started = store.start(text, "Starting", &chosen, Taken { agent: &agent, choice, hops })?;
        drop(store);
        let Event::Session { session, .. } = &started else { bail!("a new session is a session") };
        let id = session.id.clone();
        self.tell(Change::Shell(started));
        Ok(id)
    }

    fn again(&self, session: &SessionId, said: Item, hops: u32) -> Result<SessionId> {
        let live = self.live().get(session).map(|agent| agent.name.clone());
        let agent = live.or_else(|| self.taking_for(session).map(|(name, _)| name)).unwrap_or_default();
        let taken = Taken { agent: &agent, choice: "", hops };
        let Some((seq, item, event)) = self.store().again(session, said, "Starting", taken)? else {
            bail!("That session is still going. Stop it first, or wait for it to finish.")
        };
        self.tell(Change::Item { session: session.clone(), seq, item });
        self.tell(Change::Shell(event));
        Ok(session.clone())
    }

    fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let folders = self.store().folders(session)?;
        if !folders.is_empty() {
            return Ok(folders);
        }
        let own = self.home.join("scratch").join(&session.0);
        std::fs::create_dir_all(&own).with_context(|| format!("could not make {}", own.display()))?;
        Ok(vec![own])
    }

    fn ask(self: &Arc<Self>, session: &SessionId, text: &str, files: Vec<PathBuf>) -> Result<()> {
        let turn = self.store().turn(session)?;
        let taking = self.taking_for(session);
        let agent = taking.as_ref().map(|(name, _)| name.clone()).unwrap_or_default();
        let own = self.store().preferred(session)?;
        let chosen: Vec<(String, String)> = self
            .options_of(&agent)
            .into_iter()
            .filter_map(|option| {
                let offers = |value: &String| option.choices.iter().any(|choice| choice.value == *value);
                let for_this = own.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
                let value = for_this.filter(offers).or(Some(option.chosen).filter(|value| !value.is_empty()))?;
                Some((option.id, value))
            })
            .collect();
        let mut live = self.live();
        if let Some(agent) = live.get_mut(session) {
            agent.turn = turn;
            let ask = Ask::Turn { turn, text: text.to_owned(), files: files.clone(), chosen: chosen.clone() };
            if agent.asks.send(ask).is_ok() {
                return Ok(());
            }
        }
        let tool = self.tool.clone().map(|mut tool| {
            tool.extend(["--home".to_owned(), self.home.to_string_lossy().into_owned()]);
            tool.extend(["--session".to_owned(), session.0.clone()]);
            tool
        });
        let start = Start {
            folders: self.folders(session)?,
            agent_session: self.store().agent_session(session)?,
            outbox: self.outbox(session)?,
            inbox: self.inbox(session)?,
            attached: attached::folder(&self.home),
            tool,
        };
        let (asks, asked) = mpsc::unbounded_channel();
        let id = self.starts.fetch_add(1, Ordering::Relaxed);
        let _ = asks.send(Ask::Turn { turn, text: text.to_owned(), files, chosen });
        let command = taking.map(|(_, command)| command);
        live.insert(session.clone(), Live { id, name: agent, asks, turn });
        drop(live);
        let (host, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            host.attend(&session, id, command, start, asked).await;
            let mut live = host.live();
            if live.get(&session).is_some_and(|agent| agent.id == id) {
                live.remove(&session);
            }
        });
        Ok(())
    }

    async fn attend(
        self: &Arc<Self>,
        session: &SessionId,
        id: u64,
        command: Option<Vec<String>>,
        start: Start,
        mut asked: mpsc::UnboundedReceiver<Ask>,
    ) {
        let (to_agent, asks) = mpsc::unbounded_channel();
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let agent = agent::run(command, self.pace, start, asks, report);
        tokio::pin!(agent);
        let (mut there, mut open) = (true, true);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, text, files, chosen }) => {
                        self.keep_before(session, turn).await;
                        let _ = to_agent.send(Ask::Turn { turn, text, files, chosen });
                    }
                    Some(other) => drop(to_agent.send(other)),
                    None => open = false,
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        if matches!(did, Did::Finished(_) | Did::Stopped | Did::Failed(_)) {
                            self.keep_after(session, turn).await;
                            self.look_handed(session);
                        }
                        self.did(session, id, turn, did);
                    }
                    None => break,
                },
            }
        }
    }

    async fn keep_before(&self, session: &SessionId, turn: u64) {
        let places = self.store().places(session).unwrap_or_default();
        for mut place in places.into_iter().filter(|place| files::is_repository(&place.path)) {
            let (scratch, folder) = (self.home.join("tmp"), place.path.clone());
            let name = format!("refs/tern/turns/{}/{turn}/before", session.0);
            match tokio::task::spawn_blocking(move || files::record(&scratch, &folder, &name)).await {
                Ok(Ok(commit)) => {
                    place.before = commit;
                    let _ = self.store().keep_before(session, turn, &place);
                }
                Ok(Err(why)) => eprintln!("ternd: {} was not kept before a turn: {why:#}", place.path.display()),
                Err(_) => {}
            }
        }
    }

    async fn keep_after(&self, session: &SessionId, turn: u64) {
        let kept = self.store().kept(session, Some(turn)).unwrap_or_default();
        let (mut files, mut projects) = (0, Vec::new());
        for (_, repository) in kept {
            let (scratch, folder, before) = (self.home.join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/tern/turns/{}/{turn}/after", session.0);
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let differ = files::changed(&folder, &before, &after)?.len() as u32;
                anyhow::Ok((after, differ))
            });
            match compared.await {
                Ok(Ok((after, differ))) => {
                    let _ = self.store().keep_after(session, turn, repository.position, &after, differ);
                    if differ > 0 {
                        files += differ;
                        projects.push(repository.name);
                    }
                }
                Ok(Err(why)) => eprintln!("ternd: {} was not kept after a turn: {why:#}", repository.path.display()),
                Err(_) => {}
            }
        }
        if files > 0
            && let Ok(Some(event)) = self.store().changes(session, &Changes { turn, files, projects })
        {
            self.tell(Change::Shell(event));
        }
    }

    pub(crate) fn open_changes(self: &Arc<Self>, session: &SessionId, screen: Screen) -> Result<String> {
        if self.store().kept(session, None)?.is_empty() {
            bail!("That session has changed no files.")
        }
        let mut doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let shown = (session.clone(), screen);
        if let Some(door) = doors.get(&shown) {
            return Ok(door.address());
        }
        let (host, of) = (Arc::downgrade(self), session.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            host.upgrade()?.told(&of, screen, path, asked).map(Told::Json)
        };
        let door = router::open(CHANGES, Arc::new(told))?;
        let address = door.address();
        doors.insert(shown, door);
        Ok(address)
    }

    pub(crate) fn openers(&self, screen: Screen) -> Vec<Opener> {
        if screen == Screen::Elsewhere {
            return Vec::new();
        }
        let browser = Opener { id: BROWSER.to_owned(), name: "Browser".to_owned() };
        let editors = self.editors.iter().map(|editor| Opener { id: editor.id.clone(), name: editor.name.clone() });
        std::iter::once(browser).chain(editors).collect()
    }

    pub(crate) fn opener(&self, screen: Screen) -> Option<String> {
        let chosen = self.store().setting(OPEN_IN).ok().flatten()?;
        self.openers(screen).iter().any(|offered| offered.id == chosen).then_some(chosen)
    }

    fn editor(&self, screen: Screen) -> Option<&Editor> {
        if screen == Screen::Elsewhere {
            return None;
        }
        let chosen = self.opener(screen);
        self.editors.iter().find(|editor| Some(&editor.id) == chosen.as_ref()).or(self.editors.first())
    }

    fn landing(repository: &crate::store::Kept, after: &str, file: &str) -> (PathBuf, Option<u32>) {
        let line = files::diff(&repository.path, &repository.before, after, file)
            .ok()
            .and_then(|(shown, _)| files::first_change(&shown));
        (repository.path.join(file), line)
    }

    pub(crate) fn open_in(&self, session: &SessionId, opener: &str, screen: Screen) -> Result<()> {
        if !self.openers(screen).iter().any(|offered| offered.id == opener) {
            bail!("This host cannot open things there.")
        }
        self.store().set(OPEN_IN, opener)?;
        let Some(editor) = self.editors.iter().find(|editor| editor.id == opener) else { return Ok(()) };
        let kept = self.store().kept(session, None)?;
        let Some(latest) = kept.first().map(|(turn, _)| *turn) else { bail!("That session has changed no files.") };
        for (_, repository) in kept.into_iter().filter(|(turn, _)| *turn == latest) {
            let Some(after) = repository.after.as_deref() else { continue };
            let changed = files::changed(&repository.path, &repository.before, after)?;
            let still_there = changed.iter().filter(|file| file.how != How::Removed).take(MOST_OPENED);
            let landings: Vec<_> = still_there.map(|file| Self::landing(&repository, after, &file.path)).collect();
            editor.open(&repository.path, &landings)?;
        }
        Ok(())
    }

    fn told(&self, session: &SessionId, screen: Screen, path: &str, asked: &HashMap<String, String>) -> Option<String> {
        match path {
            "/api/turns" => {
                let kept = self.store().kept(session, None).ok()?;
                let mut turns: Vec<(u64, Vec<Value>)> = Vec::new();
                for (turn, repository) in kept {
                    let Some(after) = repository.after.as_deref() else { continue };
                    let Ok(changed) = files::changed(&repository.path, &repository.before, after) else { continue };
                    let files: Vec<Value> = changed
                        .into_iter()
                        .map(|file| {
                            let how = match file.how {
                                How::Added => "added",
                                How::Changed => "changed",
                                How::Removed => "removed",
                            };
                            let (added, removed) = file.lines.unzip();
                            json!({ "path": file.path, "how": how, "added": added, "removed": removed })
                        })
                        .collect();
                    let project = json!({ "at": repository.position, "name": repository.name, "files": files });
                    match turns.last_mut().filter(|(last, _)| *last == turn) {
                        Some((_, projects)) => projects.push(project),
                        None => turns.push((turn, vec![project])),
                    }
                }
                let turns: Vec<Value> = turns
                    .into_iter()
                    .map(|(turn, projects)| {
                        let said = self.store().said(session, turn).unwrap_or_default();
                        json!({ "turn": turn, "said": said, "projects": projects })
                    })
                    .collect();
                let editor = self.editor(screen).map(|editor| json!({ "id": editor.id, "name": editor.name }));
                let title = self.store().said(session, 1).ok()?;
                Some(json!({ "title": title, "turns": turns, "editor": editor }).to_string())
            }
            "/api/do/open" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(session, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let after = repository.after.as_deref()?;
                let changed = files::changed(&repository.path, &repository.before, after).ok()?;
                let file =
                    changed.iter().find(|file| file.how != How::Removed && Some(&file.path) == asked.get("path"))?;
                let editor = self.editor(screen)?;
                editor.open(&repository.path, &[Self::landing(&repository, after, &file.path)]).ok()?;
                Some(json!({ "opened": editor.name }).to_string())
            }
            "/api/diff" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(session, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let (shown, cut) =
                    files::diff(&repository.path, &repository.before, repository.after.as_deref()?, asked.get("path")?)
                        .ok()?;
                let lines = files::lines(&shown).map(|lines| {
                    let shaped = |line: &Line<'_>| match *line {
                        Line::Place(text) => json!(["place", text]),
                        Line::Added(text) => json!(["added", text]),
                        Line::Removed(text) => json!(["removed", text]),
                        Line::Around(text) => json!(["", text]),
                        Line::Note(text) => json!(["note", text]),
                    };
                    lines.iter().map(shaped).collect::<Vec<_>>()
                });
                Some(json!({ "lines": lines, "cut": cut }).to_string())
            }
            _ => None,
        }
    }

    fn did(self: &Arc<Self>, session: &SessionId, agent: u64, turn: u64, did: Did) {
        if !self.live().get(session).is_some_and(|live| live.id == agent && live.turn == turn) {
            return;
        }
        let _ = match did {
            Did::Step(text) => self.record(session, Item::Step { text: text.clone() }, Some(&text)),
            Did::Said(text) => {
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(session, Item::Note { text }, says.as_deref())
            }
            Did::AgentSession(id) => self.store().keep_agent_session(session, &id),
            Did::Offers(options) => self.speaking(session).map_or(Ok(()), |agent| self.keep_options(&agent, &options)),
            Did::Commands(commands) => {
                self.speaking(session).map_or(Ok(()), |agent| self.keep_commands(&agent, &commands))
            }
            Did::Finished(message) => {
                let says = agent::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                self.record(session, Item::Message { text: message.clone(), turn }, None)
                    .and_then(|()| self.settle(session, SessionState::Done, says).map(drop))
                    .and_then(|()| self.release(session).map(drop))
            }
            Did::Asked(request) => {
                let says = format!("Waiting for you. {}", request.title);
                self.store().ask(session, &request, &says).map(|asked| match asked {
                    Some(event) => self.tell(Change::Shell(event)),
                    None => self.decline(session, &request),
                })
            }
            Did::Saying(text) => {
                self.tell(Change::Saying { session: session.clone(), text });
                Ok(())
            }
            Did::Next(next) => self.store().predict(session, next.as_deref()).map(|predicted| {
                if let Some(event) = predicted {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Stopped => Ok(()),
            Did::Failed(why) => self.settle(session, SessionState::Stopped, &why).map(drop),
        };
    }

    fn speaking(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty())
    }

    fn decline(&self, session: &SessionId, request: &Request) {
        let no = |kind| request.choices.iter().find(|offered| offered.kind == kind);
        let Some(no) = no(ChoiceKind::RejectOnce).or_else(|| no(ChoiceKind::RejectAlways)) else { return };
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Answer { request: request.id.clone(), choice: no.id.clone() });
        }
    }

    pub(crate) fn was_stopped(&self, session: &SessionId) -> bool {
        let Ok(Event::Snapshot { sessions, .. }) = self.store().snapshot() else { return false };
        sessions.iter().any(|known| known.id == *session && known.state == SessionState::Stopped)
    }

    pub(crate) fn attended(&self, session: &SessionId) -> bool {
        self.live().contains_key(session)
    }

    pub(crate) fn raise(&self, session: &SessionId, request: Request) -> Result<oneshot::Receiver<String>> {
        let says = format!("Waiting for you. {}", request.title);
        let (answer, answered) = oneshot::channel();
        let mut raised = self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(event) = self.store().ask(session, &request, &says)? else {
            bail!("That session is not running, or already waits for the person.")
        };
        raised.insert(session.clone(), Raised { request: request.id, answer });
        drop(raised);
        self.tell(Change::Shell(event));
        Ok(answered)
    }

    pub(crate) fn step(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned() }, Some(text));
    }

    fn record(&self, session: &SessionId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((seq, event)) = self.store().append(session, &item, says)? {
            self.tell(Change::Item { session: session.clone(), seq, item });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn settle(&self, session: &SessionId, state: SessionState, says: &str) -> Result<bool> {
        self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
        let ended = self.store().settle(session, state, says)?;
        Ok(ended.map(|event| self.tell(Change::Shell(event))).is_some())
    }

    pub(crate) fn choose(&self, session: &SessionId, request: &str, choice: &str) -> Result<()> {
        let Some((chosen, event)) = self.store().answer(session, request, choice)? else {
            bail!("That has already been answered.")
        };
        self.tell(Change::Shell(event));
        self.record(session, Item::Step { text: format!("You chose \u{201c}{}\u{201d}", chosen.name) }, None)?;
        let mut raised = self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let own = raised.get(session).is_some_and(|raised| raised.request == request);
        let own = own.then(|| raised.remove(session)).flatten();
        drop(raised);
        if let Some(own) = own {
            let _ = own.answer.send(choice.to_owned());
            return Ok(());
        }
        let asked = self.live().get(session).map(|agent| agent.asks.clone());
        let heard = asked.is_some_and(|asks| {
            asks.send(Ask::Answer { request: request.to_owned(), choice: choice.to_owned() }).is_ok()
        });
        if !heard {
            self.settle(session, SessionState::Stopped, "The agent that asked is no longer there. Say more to go on.")?;
        }
        Ok(())
    }

    pub(crate) fn stop(&self, session: &SessionId) -> Result<()> {
        if !self.settle(session, SessionState::Stopped, "Stopped by you.")? {
            bail!("That session is not running.")
        }
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Stop);
        }
        Ok(())
    }
}
