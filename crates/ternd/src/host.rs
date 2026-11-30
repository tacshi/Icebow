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
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOffer, AgentOption, Call, Cells, Changes, ChoiceKind, Ci, CiState,
    Computer, Device, DeviceId, Event, FolderListing, Found, Handed, HandedFile, HostId, HostSettings, Item, Opener,
    Patched, PatchedProject, PatchedTurn, Point, Project, ProjectId, Quote, Ran, Request, Saying, Seq, SessionId,
    SessionState, SessionSummary, Shell, THIS_COMPUTER, Task,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::{
    agent::{self, Agents, Ask, Did, KnownAgent, Start},
    attached::{self, Pointed},
    files::{self, How, Line, Worktree, ci},
    machine::{
        editors::Editor,
        screen,
        terminals::{Terminals, run},
    },
    projects,
    router::{self, Told},
    store::{Failed, Landing, Left, Store, Taken, Timed},
    vouch,
};

const FOUND: usize = 6;
const REWINDING: Duration = Duration::from_secs(120);
const MOST_DRAWN: usize = 256 * 1024;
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
    Item { session: SessionId, timed: Timed },
    Untrusted(DeviceId),
    Settings,
    Saying { session: SessionId, text: String },
    Asking(bool),
}

const LANDINGS: Duration = Duration::from_secs(60);
const GITHUB_EVERY: Duration = Duration::from_secs(10 * 60);

async fn landed(landings: &[Landing], github: bool) -> bool {
    for landing in landings {
        let branch = files::Branch { name: landing.branch.clone(), head: landing.head.clone() };
        if !branch.landed(&landing.path, github).await {
            return false;
        }
    }
    !landings.is_empty()
}

fn first_repository(mut folders: Vec<PathBuf>, is_repository: impl Fn(&Path) -> bool) -> PathBuf {
    let at = folders.iter().position(|folder| is_repository(folder)).unwrap_or(0);
    folders.swap_remove(at)
}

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
    steers: bool,
    outputs: HashMap<String, Option<PathBuf>>,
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
    remotes: Mutex<HashMap<(SessionId, PathBuf), files::Remotes>>,
    terminals: Arc<Terminals>,
    rewinds: Mutex<HashMap<SessionId, oneshot::Sender<Result<(), String>>>>,
}

impl Host {
    pub(crate) fn open(
        home: &Path,
        pace: Duration,
        given: Option<Vec<String>>,
        agents: Vec<KnownAgent>,
        editors: Vec<Editor>,
        tool: Option<Vec<String>>,
        terminals: Arc<Terminals>,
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
            remotes: Mutex::new(HashMap::new()),
            terminals,
            rewinds: Mutex::new(HashMap::new()),
        }))
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn live(&self) -> MutexGuard<'_, HashMap<SessionId, Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn shell_folder(&self, session: Option<&SessionId>, chosen: &[ProjectId]) -> Result<PathBuf> {
        if let Some(session) = session {
            return Ok(first_repository(self.folders(session)?, |folder| folder.join(".git").exists()));
        }
        let known = self.store().projects()?;
        let picked: Vec<&Project> = known.iter().filter(|project| chosen.contains(&project.id)).collect();
        match picked.iter().find(|project| project.repository).or(picked.first()) {
            Some(project) => Ok(PathBuf::from(&project.path)),
            None => Ok(projects::home_dir().unwrap_or_else(|| self.home.clone())),
        }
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

    pub(crate) fn set(&self, key: &str, value: &str, screen: Screen) -> Result<()> {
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
        let host = Arc::downgrade(self);
        screen::watch(move |asking| {
            let Some(host) = host.upgrade() else { return false };
            if host.asking.swap(asking, Ordering::AcqRel) != asking {
                host.tell(Change::Asking(asking));
            }
            true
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
                    if let Some(shown) = attached::shown_file(&host.home, &of, at, name) {
                        return Some(Told::File(shown));
                    }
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
        if self.attached_files(session).is_empty() && !attached::any_shown(&self.home, session) {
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

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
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
        for timed in store.conversation(session)? {
            match timed.item {
                Item::Said { text, .. } => more.push(text),
                Item::Message { text, .. } => last = Some(text),
                Item::Step { .. }
                | Item::Note { .. }
                | Item::Visual { .. }
                | Item::Picture { .. }
                | Item::Plan { .. }
                | Item::Point { .. }
                | Item::Rewound { .. }
                | Item::Unknown => {}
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
        let about: Vec<Quote> = said
            .about
            .iter()
            .map(|quote| Quote { words: quote.words.trim().to_owned(), reply: quote.reply.trim().to_owned() })
            .filter(|quote| !quote.words.is_empty())
            .collect();
        let replied = said.session.is_some() && about.iter().any(|quote| !quote.reply.is_empty());
        if text.is_empty() && !replied {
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
        let steering = said.session.as_ref().and_then(|session| self.steering(session));
        if steering.is_none()
            && let Some(session) = &said.session
            && let Some(held) = self.hold(session, said, screen)?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        let files = attached::taken(&self.home, &said.files, screen == Screen::Own)?;
        let kept: Vec<HandedFile> = files.iter().filter_map(|file| attached::listed_file(&self.home, file)).collect();
        let asker =
            said.from.as_ref().map(|asker| format!("\u{201c}{}\u{201d} on {}", asker.title.trim(), asker.on.trim()));
        let (session, of) = match (&said.session, &choice) {
            (Some(session), _) => {
                let sent = kept.iter().filter(|file| file.place.is_empty()).cloned().collect();
                let (about, from) = (about.clone(), asker.clone());
                let said = Item::Said { text: text.to_owned(), about, from, files: sent };
                match steering {
                    Some(_) => self.steered(session, said, hops).map(|()| (session.clone(), None))?,
                    None => (session.clone(), Some(self.again(session, said, hops)?)),
                }
            }
            (None, choice) => {
                let mut projects = said.projects.clone();
                for folder in &said.folders {
                    projects.push(self.project_at(folder)?);
                }
                let choice = choice.as_deref().unwrap_or(AGENT_AUTO);
                let session = self.begin(text, &projects, choice, hops)?;
                if said.worktree {
                    self.work_apart(&session)?;
                }
                if let Some(asker) = &asker {
                    self.moment(&session, &format!("Asked by the agent of {asker}"));
                }
                (session, None)
            }
        };
        for chosen in &said.chosen {
            self.prefer(&session, &chosen.id, &chosen.value)?;
        }
        if let Some(event) = self.store().attach(&session, &kept)? {
            self.tell(Change::Shell(event));
        }
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();
        if !names.is_empty() {
            self.moment(&session, &format!("Attached {}", attached::listed(&names)));
        }
        let here = pointed.iter().map(|session| format!("\u{201c}{}\u{201d}", session.title));
        let there = said
            .brought
            .iter()
            .map(|session| format!("\u{201c}{}\u{201d} on {}", session.title.trim(), session.on.trim()));
        let titles: Vec<String> = here.chain(there).collect();
        if !titles.is_empty() {
            self.moment(&session, &format!("Pointed at {}", attached::listed(&titles)));
        }
        let mut asked = attached::asked_about(&about, text);
        if let Some(ran) = &said.ran {
            asked = format!("{asked}\n\n{}", run::told(ran));
        }
        for other in &pointed {
            asked = format!("{asked}\n\n{}", other.told());
        }
        for other in &said.brought {
            asked = format!("{asked}\n\n{}", attached::elsewhere(&other.text, &other.on));
        }
        if said.session.is_some()
            && let Ok(Some(failed)) = self.store().ci_to_tell(&session)
        {
            asked = format!("{asked}\n\n{}", ci::told(&failed));
        }
        if let Some(asker) = &said.from {
            asked = format!("{}\n\n{asked}", attached::asked_by(asker));
        }
        if let Some(turn) = steering {
            let steered = self.live().get(&session).is_some_and(|live| {
                live.asks.send(Ask::Steer { turn, text: asked.clone(), files: files.clone() }).is_ok()
            });
            if steered {
                return Ok(Sent { session, turn: Some(turn), held: None });
            }
        }
        let turn = self.store().turn(&session)?;
        self.ask(&session, &asked, files, of)?;
        Ok(Sent { session, turn: Some(turn), held: None })
    }

    pub(crate) async fn run(
        self: &Arc<Self>,
        session: &SessionId,
        command: &str,
        size: Cells,
        screen: Screen,
    ) -> Result<Shell> {
        let command = command.trim().to_owned();
        if command.is_empty() {
            bail!("There was nothing to run.")
        }
        let folder = self.shell_folder(Some(session), &[])?;
        let (terminals, of) = (self.terminals.clone(), session.clone());
        let (shell, ran) = tokio::task::spawn_blocking(move || terminals.run(&folder, of, size, &command)).await??;
        let (host, session) = (Arc::downgrade(self), session.clone());
        tokio::spawn(async move {
            let Ok(ran) = ran.await else { return };
            let Some(host) = host.upgrade() else { return };
            if let Err(why) = host.tell_ran(&session, ran, screen) {
                eprintln!("ternd: the agent of {} was not told what was run: {why:#}", session.0);
            }
        });
        Ok(shell)
    }

    fn tell_ran(self: &Arc<Self>, session: &SessionId, ran: Ran, screen: Screen) -> Result<()> {
        let said =
            Saying { text: run::said(&ran), session: Some(session.clone()), ran: Some(ran), ..Saying::default() };
        self.send(&said, screen).map(drop)
    }

    fn hold(&self, session: &SessionId, said: &Saying, screen: Screen) -> Result<Option<String>> {
        let sent = Call::Send(Saying { projects: Vec::new(), session: Some(session.clone()), ..said.clone() });
        let sent = json!({ "own": screen == Screen::Own, "call": sent });
        let replies = said.about.iter().map(|quote| quote.reply.trim()).filter(|reply| !reply.is_empty());
        let shown = match said.text.trim() {
            "" => replies.collect::<Vec<_>>().join(" "),
            text => text.to_owned(),
        };
        let Some((held, event)) = self.store().hold(session, &shown, sent)? else { return Ok(None) };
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

    pub(crate) fn watch_landings(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut asked: HashMap<SessionId, std::time::Instant> = HashMap::new();
            loop {
                let Some(host) = host.upgrade() else { return };
                let waiting = host.awaiting_landing();
                asked.retain(|session, _| waiting.iter().any(|(known, _)| known == session));
                for (session, landings) in waiting {
                    let github = asked.get(&session).is_none_or(|at| at.elapsed() >= GITHUB_EVERY);
                    if github {
                        asked.insert(session.clone(), std::time::Instant::now());
                    }
                    if landed(&landings, github).await {
                        let _ = host.settle_seen(&session);
                    }
                }
                drop(host);
                tokio::time::sleep(LANDINGS).await;
            }
        });
    }

    fn awaiting_landing(&self) -> Vec<(SessionId, Vec<Landing>)> {
        let store = self.store();
        let waiting = store.unsettled().unwrap_or_default().into_iter().filter(|session| {
            let summary = store.summary(session).ok().flatten();
            summary.is_some_and(|known| !known.tasks.iter().any(|task| agent::live(task.state)))
        });
        let landings = |session: SessionId| Some((session.clone(), store.landings(&session).ok()?));
        waiting.filter_map(landings).filter(|(_, landings)| !landings.is_empty()).collect()
    }

    pub(crate) fn settle_seen(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let settled = self.store().settled(session)?;
        if let Some(event) = settled {
            self.terminals.forget(session);
            self.tell(Change::Shell(event));
            self.clear_worktrees(session);
        }
        Ok(())
    }

    fn work_apart(&self, session: &SessionId) -> Result<()> {
        let places = self.store().places(session)?;
        let mut branch = None;
        for place in places.into_iter().filter(|place| files::is_repository(&place.path)) {
            let worktree = Worktree::of(&self.home, &session.0, &place.name, place.path);
            if let Err(why) = worktree.make() {
                self.settle(session, SessionState::Stopped, &format!("{why:#}"))?;
                return Err(why);
            }
            self.store().work_apart(session, place.position, &worktree)?;
            branch = Some(worktree.branch);
        }
        if let Some(branch) = branch {
            self.moment(session, &format!("Works in a worktree of its own, on {branch}"));
        }
        Ok(())
    }

    fn clear_worktrees(self: &Arc<Self>, session: &SessionId) {
        let left = self.store().worktrees_left(session).unwrap_or_default();
        if left.is_empty() || self.live().remove(session).is_some() {
            return;
        }
        let host = Arc::downgrade(self);
        tokio::task::spawn_blocking(move || {
            for worktree in left.iter().filter(|worktree| worktree.remove()) {
                let Some(host) = host.upgrade() else { return };
                let _ = host.store().cleared(worktree);
                worktree.forget_branch();
            }
        });
    }

    pub(crate) fn archive(&self, session: &SessionId, archived: bool) -> Result<()> {
        if archived {
            self.terminals.forget(session);
        }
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

    fn again(&self, session: &SessionId, said: Item, hops: u32) -> Result<u64> {
        for worktree in self.store().worktrees(session)? {
            worktree.make()?;
        }
        let live = self.live().get(session).map(|agent| agent.name.clone());
        let agent = live.or_else(|| self.taking_for(session).map(|(name, _)| name)).unwrap_or_default();
        let taken = Taken { agent: &agent, choice: "", hops };
        let Some((timed, event)) = self.store().again(session, said, "Starting", taken)? else {
            bail!("That session is still going. Stop it first, or wait for it to finish.")
        };
        let place = timed.seq.0;
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        Ok(place)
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

    fn ask(self: &Arc<Self>, session: &SessionId, text: &str, files: Vec<PathBuf>, of: Option<u64>) -> Result<()> {
        let turn = self.store().turn(session)?;
        let agent = self.taking_for(session).map(|(name, _)| name).unwrap_or_default();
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
        self.hand(session, turn, Ask::Turn { turn, of, text: text.to_owned(), files, chosen })
    }

    fn hand(self: &Arc<Self>, session: &SessionId, turn: u64, ask: Ask) -> Result<()> {
        let taking = self.taking_for(session);
        let agent = taking.as_ref().map(|(name, _)| name.clone()).unwrap_or_default();
        let mut live = self.live();
        if let Some(agent) = live.get_mut(session) {
            agent.turn = turn;
            if agent.asks.send(ask.clone()).is_ok() {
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
        let _ = asks.send(ask);
        let command = taking.map(|(_, command)| command);
        live.insert(session.clone(), Live { id, name: agent, asks, turn, steers: false, outputs: HashMap::new() });
        drop(live);
        let (host, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            host.attend(&session, id, command, start, asked).await;
            let own = {
                let mut live = host.live();
                live.get(&session).is_some_and(|agent| agent.id == id) && live.remove(&session).is_some()
            };
            if own {
                let _ = host.keep_tasks(&session, &[]);
            }
            host.clear_worktrees(&session);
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
        let mut to_agent = Some(to_agent);
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let agent = agent::run(command, self.pace, start, asks, report);
        tokio::pin!(agent);
        let (mut there, mut open) = (true, true);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, of, text, files, chosen }) => {
                        self.keep_before(session, turn).await;
                        let _ = to_agent.as_ref().map(|to| to.send(Ask::Turn { turn, of, text, files, chosen }));
                    }
                    Some(other) => drop(to_agent.as_ref().map(|to| to.send(other))),
                    None => (open, to_agent) = (false, None),
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        if matches!(did, Did::Finished(_) | Did::Stopped | Did::Failed(_)) {
                            for (folder, pushed) in self.keep_after(session, turn).await {
                                self.offer_ci(session, folder, pushed);
                            }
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
            let kept = tokio::task::spawn_blocking(move || {
                files::record(&scratch, &folder, &name).map(|commit| (commit, files::Remotes::of(&folder)))
            });
            match kept.await {
                Ok(Ok((commit, remotes))) => {
                    place.before = commit;
                    self.remotes().insert((session.clone(), place.path.clone()), remotes);
                    let _ = self.store().keep_before(session, turn, &place);
                }
                Ok(Err(why)) => eprintln!("ternd: {} was not kept before a turn: {why:#}", place.path.display()),
                Err(_) => {}
            }
        }
    }

    fn remotes(&self) -> MutexGuard<'_, HashMap<(SessionId, PathBuf), files::Remotes>> {
        self.remotes.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    async fn keep_after(&self, session: &SessionId, turn: u64) -> Vec<(PathBuf, files::Pushed)> {
        let kept = self.store().kept(session, Some(turn)).unwrap_or_default();
        let (mut files, mut projects, mut pushes) = (0, Vec::new(), Vec::new());
        for (_, repository) in kept {
            let (scratch, folder, before) = (self.home.join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/tern/turns/{}/{turn}/after", session.0);
            let remotes = self.remotes().remove(&(session.clone(), folder.clone()));
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let files = files::changed(&folder, &before, &after)?.len() as u32;
                let own = files::Branch::of_its_own(&folder);
                let (branch, head) = own.map(|own| (own.name, own.head)).unzip();
                let pushed = remotes.and_then(|remotes| remotes.pushed_since(&folder));
                anyhow::Ok((Left { after, files, branch, head }, pushed))
            });
            match compared.await {
                Ok(Ok((left, pushed))) => {
                    pushes.extend(pushed.map(|pushed| (repository.path.clone(), pushed)));
                    let differ = left.files;
                    let _ = self.store().keep_after(session, turn, repository.position, &left);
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
        pushes
    }

    fn offer_ci(&self, session: &SessionId, folder: PathBuf, pushed: files::Pushed) {
        match self.store().offer_ci(session, &ci::offered(pushed), &folder) {
            Ok(event) => self.tell(Change::Shell(event)),
            Err(why) => eprintln!("ternd: watching the CI of {} is not offered: {why:#}", folder.display()),
        }
    }

    pub(crate) fn answer_ci(self: &Arc<Self>, session: &SessionId, watch: bool) -> Result<()> {
        let Some((offered, folder)) = self.store().ci_offered(session)? else {
            bail!("Watching that CI is no longer offered.")
        };
        let watched = watch.then(|| ci::watching(offered.clone()));
        self.ci_heard(session, &offered.commit, watched.as_ref());
        if let Some(watched) = watched {
            self.follow(session.clone(), ci::Watch::new(watched, folder));
        }
        Ok(())
    }

    pub(crate) fn watch_ci(self: &Arc<Self>) {
        for (session, watched, folder) in self.store().watching_ci().unwrap_or_default() {
            self.follow(session, ci::Watch::new(watched, folder));
        }
    }

    fn follow(self: &Arc<Self>, session: SessionId, mut watch: ci::Watch) {
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Some(heard) = watch.next().await {
                let Some(host) = host.upgrade() else { return };
                let watched = host.store().ci(&session).ok().flatten();
                if watched.is_none_or(|now| now.commit != watch.commit()) {
                    return;
                }
                host.ci_heard(&session, watch.commit(), heard.as_ref());
            }
        });
    }

    fn ci_heard(&self, session: &SessionId, commit: &str, heard: Option<&Ci>) {
        let says = heard.filter(|heard| heard.state == CiState::Failed).map(ci::says);
        let failed = says.as_deref().map(|says| Failed { says, next: ci::FIX });
        match self.store().ci_heard(session, commit, heard, failed) {
            Ok(Some(event)) => self.tell(Change::Shell(event)),
            Ok(None) => {}
            Err(why) => eprintln!("ternd: what CI said was not kept: {why:#}"),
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
            Did::Step(text) => self.record(session, Item::Step { text: text.clone(), moment: false }, Some(&text)),
            Did::Said(text) => {
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(session, Item::Note { text }, says.as_deref())
            }
            Did::Picture(picture) => {
                let read = picture.read.as_deref();
                let kept = attached::keep_shown(&self.home, session, &picture.kind, &picture.bytes, read);
                kept.and_then(|file| file.map_or(Ok(()), |file| self.record(session, Item::Picture { file }, None)))
            }
            Did::Plan(items) => self.record(session, Item::Plan { items }, None),
            Did::AgentSession(id) => self.store().keep_agent_session(session, &id),
            Did::Named(name) => self.store().name(session, &name).map(|named| {
                if let Some(event) = named {
                    self.tell(Change::Shell(event));
                }
            }),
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
            Did::Steers(steers) => {
                if let Some(live) = self.live().get_mut(session) {
                    live.steers = steers;
                }
                Ok(())
            }
            Did::Tasks(listed) => {
                let outputs = listed.iter().map(|known| (known.task.id.clone(), known.output.clone()));
                if let Some(live) = self.live().get_mut(session) {
                    live.outputs = outputs.collect();
                }
                let tasks: Vec<Task> = listed.into_iter().map(|known| known.task).collect();
                self.keep_tasks(session, &tasks)
            }
            Did::Woke(why) => {
                let says = if why.trim().is_empty() { "Going on" } else { why.trim() };
                let woke = self.store().woke(session, &agent::opening(says));
                woke.map(|woke| woke.into_iter().for_each(|event| self.tell(Change::Shell(event))))
            }
            Did::Ran(shown) => self.folders(session).map(|mut folders| {
                self.terminals.agent_ran(session, &folders.swap_remove(0), &shown);
            }),
            Did::Point { of, point } => self.mark(session, of, &point),
            Did::Replayed(said) => self.replayed(session, &said),
            Did::Forks(forks) => self
                .store()
                .keep_forks(session, forks)
                .map(|kept| kept.into_iter().for_each(|event| self.tell(Change::Shell(event)))),
            Did::Rewound(outcome) => {
                if let Some(waiting) = self.rewinds().remove(session) {
                    let _ = waiting.send(outcome);
                }
                Ok(())
            }
            Did::Stopped => Ok(()),
            Did::Failed(why) => self.settle(session, SessionState::Stopped, &why).map(drop),
        };
    }

    fn rewinds(&self) -> MutexGuard<'_, HashMap<SessionId, oneshot::Sender<Result<(), String>>>> {
        self.rewinds.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn mark(&self, session: &SessionId, of: u64, point: &Point) -> Result<()> {
        if let Some((timed, event)) = self.store().mark_point(session, of, point)? {
            self.tell(Change::Item { session: session.clone(), timed });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn replayed(&self, session: &SessionId, said: &[(String, Point)]) -> Result<()> {
        let people: Vec<(u64, String)> = self
            .store()
            .conversation(session)?
            .into_iter()
            .filter_map(|timed| match timed.item {
                Item::Said { text, .. } => Some((timed.seq.0, text.trim().to_owned())),
                _ => None,
            })
            .collect();
        let mut from = 0;
        for (words, point) in said {
            let found = people[from..].iter().position(|(_, text)| !text.is_empty() && words.contains(text.as_str()));
            if let Some(found) = found {
                self.mark(session, people[from + found].0, point)?;
                from += found + 1;
            }
        }
        Ok(())
    }

    pub(crate) async fn fork(self: &Arc<Self>, session: &SessionId, before: Option<u64>) -> Result<Value> {
        let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
        if !known.forks {
            bail!("Its agent cannot fork a session.")
        }
        let cursor = match before {
            Some(before) => {
                let point = self.store().point(session, before)?.filter(|point| point.fork);
                Some(point.context("Its agent cannot go back to that message.")?.cursor)
            }
            None if matches!(known.state, SessionState::Running | SessionState::Waiting) => {
                bail!("It is still working. Fork from an earlier message, or wait for it to finish.")
            }
            None => None,
        };
        let agent_session = self.store().agent_session(session)?;
        let agent_session = agent_session.context("Its agent has not begun, so there is nothing to fork yet.")?;
        let (_, command) = self.taking_for(session).context("The agent of that session is no longer on this host.")?;
        let folder = self.folders(session)?.into_iter().next().context("a session has a folder to work in")?;
        let forked = agent::fork(&command, &folder, &agent_session, cursor.as_deref()).await?;
        let says = format!("Forked from \u{201c}{}\u{201d}", known.title);
        let made = self.store().fork(session, before, &forked, &says)?;
        let Event::Session { session: fork, .. } = &made else { bail!("a fork is a session") };
        let fork = fork.id.clone();
        self.tell(Change::Shell(made));
        Ok(json!({ "session": fork }))
    }

    pub(crate) async fn rewind(
        self: &Arc<Self>,
        session: &SessionId,
        to: u64,
        then: Option<Saying>,
        screen: Screen,
    ) -> Result<Value> {
        let known = self.store().summary(session)?.context("That session is no longer on this host.")?;
        if matches!(known.state, SessionState::Running | SessionState::Waiting) {
            bail!("It is still working. Stop it first, or wait for it to finish.")
        }
        let point = self.store().point(session, to)?.filter(|point| point.rewind);
        let cursor = point.context("Its agent cannot go back to that message.")?.cursor;
        let (done, outcome) = oneshot::channel();
        self.rewinds().insert(session.clone(), done);
        let turn = self.store().turn(session)?;
        self.hand(session, turn, Ask::Rewind { turn, cursor })?;
        let outcome = tokio::time::timeout(REWINDING, outcome).await;
        self.rewinds().remove(session);
        match outcome {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(why))) => bail!(why),
            Ok(Err(_)) | Err(_) => bail!("The agent did not say whether it went back. Try again."),
        }
        let (timed, event) = self.store().rewind(session, to)?;
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        match then {
            Some(said) => Ok(self.send(&Saying { session: Some(session.clone()), ..said }, screen)?.answer()),
            None => Ok(Value::Null),
        }
    }

    fn keep_tasks(&self, session: &SessionId, tasks: &[Task]) -> Result<()> {
        if let Some(event) = self.store().keep_tasks(session, tasks)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn steering(&self, session: &SessionId) -> Option<u64> {
        let turn = self.live().get(session).filter(|live| live.steers).map(|live| live.turn)?;
        let going = self.store().summary(session).ok()??.state;
        matches!(going, SessionState::Running | SessionState::Waiting).then_some(turn)
    }

    fn steered(&self, session: &SessionId, said: Item, hops: u32) -> Result<()> {
        let Some((timed, event)) = self.store().steer(session, &said, hops)? else {
            bail!("That session's turn ended as this was said: say it again.")
        };
        self.tell(Change::Item { session: session.clone(), timed });
        self.tell(Change::Shell(event));
        Ok(())
    }

    pub(crate) async fn find(
        &self,
        session: Option<&SessionId>,
        projects: &[ProjectId],
        query: String,
    ) -> Result<Value> {
        let folders = match session {
            Some(session) => self.store().folders(session)?,
            None => {
                let known = self.store().projects()?;
                projects
                    .iter()
                    .filter_map(|id| known.iter().find(|project| project.id == *id).map(|project| project.path.clone()))
                    .map(PathBuf::from)
                    .collect()
            }
        };
        let asked = query.clone();
        let files = tokio::task::spawn_blocking(move || files::find(&folders, &asked, FOUND)).await?;
        Ok(json!({ "found": Found { query, files } }))
    }

    pub(crate) async fn patched(&self, session: &SessionId, turn: Option<u64>) -> Result<Value> {
        let kept = self.store().kept(session, None)?;
        let mut turns: Vec<PatchedTurn> = Vec::new();
        for (number, _) in &kept {
            if turns.last().is_none_or(|known| known.turn != *number) {
                let said = self.store().said(session, *number).unwrap_or_default();
                turns.push(PatchedTurn { turn: *number, said });
            }
        }
        let latest = turns.first().map(|known| known.turn).context("That session has changed no files.")?;
        let chosen = turn.filter(|asked| turns.iter().any(|known| known.turn == *asked)).unwrap_or(latest);
        let places: Vec<_> = kept.into_iter().filter(|(number, _)| *number == chosen).map(|(_, place)| place).collect();
        let projects = tokio::task::spawn_blocking(move || {
            let patched = |place: crate::store::Kept| {
                let after = place.after.as_deref()?;
                let (text, cut) = files::patch(&place.path, &place.before, after).ok()?;
                Some(PatchedProject { at: place.position, name: place.name, text, cut })
            };
            places.into_iter().filter_map(patched).collect::<Vec<_>>()
        })
        .await?;
        Ok(json!({ "patched": Patched { session: session.clone(), turn: chosen, turns, projects } }))
    }

    pub(crate) fn draw(&self, session: &SessionId, title: &str, svg: &str) -> Result<Value> {
        let svg = svg.trim();
        if svg.len() > MOST_DRAWN {
            bail!("That picture is too big to show: keep the SVG under {} KB.", MOST_DRAWN / 1024)
        }
        let whole = svg.contains("<svg") && svg.ends_with("</svg>");
        if !whole {
            bail!("Give one whole SVG document, from <svg to </svg>.")
        }
        if svg.to_lowercase().contains("<script") {
            bail!("A picture here does not run scripts: draw it without them.")
        }
        let title = Some(title.trim()).filter(|title| !title.is_empty()).unwrap_or("A picture").to_owned();
        self.record(session, Item::Visual { title, svg: svg.to_owned() }, None)?;
        Ok(json!({ "told": "It shows in the session now, where the person reads your answer." }))
    }

    pub(crate) fn task_output(&self, session: &SessionId, task: &str) -> Result<Value> {
        let kept = self.live().get(session).map(|live| live.outputs.get(task).cloned());
        let kept = kept.context("What that task printed is no longer kept: its agent has stopped.")?;
        let Some(kept) = kept.context("That task is no longer listed.")? else {
            return Ok(json!({ "printed": { "session": session, "task": task, "text": "", "unseen": true } }));
        };
        let (text, cut) = agent::printed(&kept)?;
        Ok(json!({ "printed": { "session": session, "task": task, "text": text, "cut": cut } }))
    }

    pub(crate) fn stop_task(&self, session: &SessionId, task: &str) -> Result<()> {
        let asked = self.live().get(session).map(|live| live.asks.send(Ask::StopTask(task.to_owned())).is_ok());
        if asked != Some(true) {
            bail!("That task's agent is no longer running.")
        }
        Ok(())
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
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: false }, Some(text));
    }

    fn moment(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned(), moment: true }, None);
    }

    fn record(&self, session: &SessionId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((timed, event)) = self.store().append(session, &item, says)? {
            self.tell(Change::Item { session: session.clone(), timed });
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
        let text = format!("You chose \u{201c}{}\u{201d}", chosen.name);
        self.record(session, Item::Step { text, moment: true }, None)?;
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
