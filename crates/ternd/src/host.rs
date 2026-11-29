//! The host's sessions and projects: starting sessions, what happens to them, and telling whoever
//! listens.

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
    machine::editors::Editor,
    projects,
    router::{self, Told},
    store::{Store, Taken},
    vouch,
};

/// The most files handed to an editor at once: a turn that changed more opens these, in a
/// folder that has the rest.
const MOST_OPENED: usize = 12;
/// What the host remembers a person's choice of where to open results under.
const OPEN_IN: &str = "open_in";
/// The one place to open a result that is not the host's to start: the device opens it.
const BROWSER: &str = "browser";

/// The Changes page, as the router serves it. What it shows, it asks the host for.
const CHANGES: &str = include_str!("../../../apps-builtin/changes/index.html");

/// Whose screen something is shown on. What a host opens (the browser, an editor) opens on its
/// own screen, so only that screen is offered it: asked for from a device elsewhere, it would
/// open where nobody is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Screen {
    /// The host's own, at its socket.
    Own,
    /// A paired device's, over the link.
    Elsewhere,
}

/// What became of something said to the host: the session it started or went on with, and
/// either the turn it began, or what it is held as until the turn that runs there ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sent {
    pub session: SessionId,
    pub turn: Option<u64>,
    pub held: Option<String>,
}

impl Sent {
    /// As `sessions.send` answers it.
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

/// Something a connected device may want to hear.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// The sessions list or the projects changed.
    Shell(Event),
    /// A session's timeline grew.
    Item { session: SessionId, seq: Seq, item: Item },
    /// A device is no longer trusted: its connections end.
    Untrusted(DeviceId),
    /// The host's settings changed by themselves: an agent finished installing, or the host
    /// heard of a newer version of one.
    Settings,
    /// What a session's agent is saying now, so far, for the devices that watch it. Not kept:
    /// the item with the whole of it follows.
    Saying { session: SessionId, text: String },
}

/// How long a folder is looked in for a device before the host says it is waiting on its owner.
const LOOKING: Duration = Duration::from_secs(3);

/// How many times agents may pass work along, each to another session, before a person says
/// something again: so that agents cannot keep each other busy without end.
pub(crate) const MOST_HOPS: u32 = 3;

/// The longest name a device is given: one that fits its row in the list.
const DEVICE_NAME: usize = 40;

/// What the host remembers a person's choice of relays under.
const RELAYS: &str = "relays";
/// And their choice of agent, the command they wrote for one of their own, and the name they
/// gave the host.
const AGENT: &str = "agent";
const COMMAND: &str = "command";
const NAME: &str = "name";

/// The longest name a host is given: one that fits a bar.
const HOST_NAME: usize = 40;

/// What the host remembers under, with an agent's name after it: what that agent last said
/// it lets its owner choose (`OFFERS`), and, with an option's id after that, what the owner
/// chose for it (`OPTION`).
const OFFERS: &str = "offers:";
/// And with an agent's name after it, the commands it last said it takes.
const COMMANDS: &str = "commands:";
const OPTION: &str = "option:";

/// What the host remembers under, with a computer's id after it, that its agents may ask
/// that computer with no word to the person first.
const UNASKED: &str = "unasked:";
/// What the host remembers of a device another computer vouched for: under `vouched:` and the
/// device, which computer did and as which of its devices; under `vouched-for:`, that computer
/// and its device, the device here. Under `refused:`, a computer and its device this host's
/// owner removed after it was vouched for. Under `disown:`, a computer and a device of this
/// host's it is still to be told this host no longer trusts.
const VOUCHED: &str = "vouched:";
const VOUCHED_FOR: &str = "vouched-for:";
const REFUSED: &str = "refused:";
const DISOWN: &str = "disown:";
/// How long the host waits before it tries again to tell a computer it could not reach.
const DISOWN_AGAIN: Duration = Duration::from_secs(60);

/// How asking an agent what it offers, before any session of its, went.
#[derive(Debug, Clone)]
enum Probe {
    Asking,
    Heard,
    /// Why it did not say.
    Failed(String),
}

/// Something the host itself asked the person on a session, and where their answer goes.
struct Raised {
    request: String,
    answer: oneshot::Sender<String>,
}

/// A session's agent while its process is there to be asked.
struct Live {
    /// Which start of an agent this is, so one that ends late does not take a later one's place.
    id: u64,
    /// What a person calls it: empty for the stand-in.
    name: String,
    asks: mpsc::UnboundedSender<Ask>,
    /// The turn in hand. What an agent reports about an earlier one is dropped.
    turn: u64,
}

pub(crate) struct Host {
    home: PathBuf,
    store: Mutex<Store>,
    changes: broadcast::Sender<Change>,
    live: Mutex<HashMap<SessionId, Live>>,
    starts: AtomicU64,
    /// A command named for this run that starts an agent, speaking ACP: used unless the host's
    /// owner chose an agent.
    given: Option<Vec<String>>,
    /// The agents this host can start by name: which are installed, and its own copies.
    agents: Arc<Agents>,
    /// How long the stand-in takes over each step.
    pace: Duration,
    /// Where each session's Changes page is served to each kind of screen, once one has opened it.
    doors: Mutex<HashMap<(SessionId, Screen), router::Door>>,
    /// Where the files each session handed over are served, once a device has asked for them.
    handed: Mutex<HashMap<SessionId, router::Door>>,
    /// The editors a result can be opened in on this host.
    editors: Vec<Editor>,
    /// Who this host is on the link, once it answers there.
    linked: OnceLock<tern_link::Linked>,
    /// The devices connected now, each with how many connections it has.
    here: Mutex<HashMap<DeviceId, u32>>,
    /// The command that starts Tern's own tools for an agent, if agents here are given any.
    tool: Option<Vec<String>>,
    /// What the host itself has asked the person, on the sessions that wait for it.
    raised: Mutex<HashMap<SessionId, Raised>>,
    /// The agents, by name, the host has started on their own while it runs, to hear what they
    /// offer before any session of theirs, and how that went.
    probes: Mutex<HashMap<String, Probe>>,
    /// Whether the host is telling other computers which of its devices it no longer trusts.
    disowning: AtomicBool,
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
        // Agents are children of the daemon: a session that was running when it stopped is not now.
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

    /// The host's own program, which it starts for an agent as Tern's tools: what the system
    /// allows a program the host starts is checked by it (`permissions`).
    pub(crate) fn program(&self) -> Option<&Path> {
        self.tool.as_ref()?.first().map(Path::new)
    }

    /// The host answers on the link from now on, as `linked` says.
    pub(crate) fn linked(&self, linked: tern_link::Linked) {
        let _ = self.linked.set(linked);
    }

    /// Which relays a person chose for this host, as they wrote it, if they have.
    pub(crate) fn relays(&self) -> Option<String> {
        self.store().setting(RELAYS).ok().flatten()
    }

    /// Keeps a person's choice of relays for this host. It is used when the host next starts.
    pub(crate) fn set_relays(&self, relays: &str) -> Result<()> {
        let chosen = tern_link::Relays::named(relays).map_err(anyhow::Error::msg)?;
        self.store().set(RELAYS, chosen.name())
    }

    /// What this host calls itself to its devices: the name its owner gave it here, or else its
    /// machine's.
    pub(crate) fn name(&self) -> Option<String> {
        self.store().setting(NAME).ok().flatten().or_else(tern_link::machine_name)
    }

    /// What a person calls the agent a command starts: a known agent's name where the command
    /// names its program, or else the program's own name without where it is, and on Windows
    /// without what makes it a program (`claude`, not `claude.cmd`).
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

    /// Which agent the host's owner chose for every session: [`AGENT_AUTO`], [`AGENT_CUSTOM`] or
    /// an agent's id.
    fn choice(&self) -> String {
        self.store().setting(AGENT).ok().flatten().unwrap_or_else(|| AGENT_AUTO.to_owned())
    }

    /// What takes a session's turns when the host's owner chose none for it: what a person
    /// calls it, and the command that starts it. `None` when nothing would start.
    fn taking(&self) -> Option<(String, Vec<String>)> {
        self.taking_by(&self.choice())
    }

    /// What takes `session`'s turns: the agent it began with, or the host's choice for a
    /// session from before sessions kept theirs.
    fn taking_for(&self, session: &SessionId) -> Option<(String, Vec<String>)> {
        let kept = self.store().agent_choice(session).ok().flatten();
        self.taking_by(&kept.unwrap_or_else(|| self.choice()))
    }

    /// What a choice of agent comes to now: one by its id, the command its owner wrote, or,
    /// left to the host, the command named for this run, else the first agent found here.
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

    /// The agent a new session keeps for all its turns: the one `asked` names, by its id or its
    /// name, which must be installed here; or with none asked, the host's choice made firm, so
    /// that a later change in Settings leaves the session with the agent it began with, whose
    /// own session it can pick up again. Left to the host, that is the first agent found, unless
    /// this run names a command or there is none yet.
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

    /// What the agent that takes the turns lets its owner choose: what the host shows in
    /// Settings, for every session.
    fn options(&self) -> Vec<AgentOption> {
        self.taking().map(|(agent, _)| self.options_of(&agent)).unwrap_or_default()
    }

    /// What the agent called `agent` lets its owner choose, as it last said, each with what the
    /// owner chose for it. None until the host has asked it, or a session of that agent's has
    /// started.
    fn options_of(&self, agent: &str) -> Vec<AgentOption> {
        let store = self.store();
        let said = store.setting(&format!("{OFFERS}{agent}")).ok().flatten();
        let mut options: Vec<AgentOption> = said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default();
        for option in &mut options {
            let chosen = store.setting(&format!("{OPTION}{agent}:{}", option.id)).ok().flatten();
            // A choice the agent no longer offers is not one.
            option.chosen =
                chosen.filter(|value| option.choices.iter().any(|choice| choice.value == *value)).unwrap_or_default();
        }
        options
    }

    /// Keeps what the agent called `agent` said it lets its owner choose.
    fn keep_options(&self, agent: &str, said: &[AgentOption]) -> Result<()> {
        self.store().set(&format!("{OFFERS}{agent}"), &serde_json::to_string(said)?)
    }

    /// The commands the agent called `agent` last said it takes. None until the host has asked
    /// it, or a session of that agent's has started.
    fn commands_of(&self, agent: &str) -> Vec<AgentCommand> {
        let said = self.store().setting(&format!("{COMMANDS}{agent}")).ok().flatten();
        said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default()
    }

    /// Keeps the commands the agent called `agent` says it takes.
    fn keep_commands(&self, agent: &str, said: &[AgentCommand]) -> Result<()> {
        self.store().set(&format!("{COMMANDS}{agent}"), &serde_json::to_string(said)?)
    }

    /// Keeps what the owner chose for one of them: a value the agent offers for it, or none
    /// to leave it as the agent has it.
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

    /// What this host says of itself and what its owner chose for it.
    pub(crate) fn settings(&self) -> HostSettings {
        let kept = |key: &str| self.store().setting(key).ok().flatten();
        // How asking the agent that takes the turns what it offers stands, if the host has.
        let probe = self.taking().and_then(|(name, _)| self.probes().get(&name).cloned());
        let system = match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            "linux" => "Linux",
            other => other,
        };
        // Each agent with what it offers, as the host heard it: a session of its shows these.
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

    /// A screen is looking at the settings: where the host has not heard for a while what
    /// there is to install of its agents, it finds out, and tells every device if that changes
    /// what they say.
    pub(crate) fn look_for_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.look(move || host.tell(Change::Settings));
        self.probe_agents();
    }

    /// Finds out what each agent installed here lets its owner choose, and the commands it
    /// takes, where the host has heard nothing of either, so that a session can be given any of
    /// them with its options shown: as T3 Code does, each is started on its own in a folder of
    /// the host's, an agent session opened and nothing asked, and stopped. The agent that takes
    /// the turns is asked again where the last asking failed, since it may have been signed in
    /// since; any other once while the host runs. Every device is told the settings once one
    /// has said.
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

    /// Asks the agent called `name`, which `command` starts, what it offers, unless the host
    /// has heard it or is asking it now, or `again` is false and it has been asked.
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

    /// Installs the host's own copy of the agent known as `id`, or updates it, in the
    /// background. Every device is told the settings again once it has ended, and the agent,
    /// if it now takes the turns, is asked what it offers.
    pub(crate) fn install_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let host = self.clone();
        self.agents.install(id, move || {
            host.tell(Change::Settings);
            host.probe_agents();
        })
    }

    /// Finds out now which of the agents the host installed have newer versions and updates
    /// those, in the background. Every device is told the settings again once it is done.
    pub(crate) fn update_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.update(move || host.tell(Change::Settings));
    }

    /// Keeps the agents the host installed up to date by itself from now on, telling every
    /// device the settings each time it has looked. It stops when the host does.
    pub(crate) fn keep_agents_up_to_date(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        self.agents.keep_up_to_date(move || {
            if let Some(host) = host.upgrade() {
                host.tell(Change::Settings);
            }
        });
    }

    /// Keeps one thing the host's owner chose for it: its `name` (none gives its machine's
    /// back), which `agent` takes turns, the `command` of an agent of their own, or its
    /// `relays`. An agent takes the turns of sessions that start or go on after this; a name is
    /// said to devices as they next connect; relays are used when the host next starts.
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
            // One of the agent's own options, by its id.
            _ if key.starts_with(OPTION) => self.choose_option(&key[OPTION.len()..], value),
            _ => bail!("This host has no setting called {key}. It may need updating."),
        }
    }

    /// The other computers this host is paired with, in the order they were paired: each is
    /// one its agents can ask to do work.
    pub(crate) fn computers(&self) -> Vec<Computer> {
        let computer = |folder: std::path::PathBuf| {
            let id = tern_link::host_of(&folder)?;
            let name = tern_link::host_name(&folder).unwrap_or_else(|| "Another computer".to_owned());
            Some(Computer { unasked: self.unasked(&id), reach: tern_link::reach_of(&folder), id, name })
        };
        tern_link::others(&self.home).into_iter().filter_map(computer).collect()
    }

    /// Whether this host's agents may ask `computer` with no word to the person first.
    pub(crate) fn unasked(&self, computer: &HostId) -> bool {
        self.store().setting(&format!("{UNASKED}{}", computer.0)).ok().flatten().is_some()
    }

    /// Keeps whether they may: the person said so in answer to being asked, or takes it back
    /// in Settings.
    pub(crate) fn set_unasked(&self, computer: &HostId, unasked: bool) -> Result<()> {
        let key = format!("{UNASKED}{}", computer.0);
        if unasked { self.store().set(&key, "yes") } else { self.store().unset(&key) }
    }

    /// Who this host is on the link, where it can be reached now, and what it is called: what
    /// a long code says, without the secret.
    pub(crate) async fn reach(&self) -> Result<Value> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        Ok(json!({ "host": linked.host, "reach": linked.reach().await, "name": self.name() }))
    }

    /// Where this host can be reached from anywhere now, once it can say all of it, for a
    /// device on the link to keep (`tern_link::Linked::whereabouts`). None if it takes no
    /// devices.
    pub(crate) fn whereabouts(&self) -> Option<impl Future<Output = Option<Vec<String>>> + Send + 'static> {
        let linked = self.linked.get()?.clone();
        Some(async move { linked.whereabouts().await })
    }

    /// The device asking is the screen of a host of its own. That host is kept among the
    /// other computers this one's own screen sees, and what comes back is who that screen
    /// will be when it dials there, for the other host to trust.
    pub(crate) fn join(&self, asking: &DeviceId, host: &HostId, reach: &[String], name: &str) -> Result<DeviceId> {
        if self.linked.get().is_some_and(|linked| linked.host == *host) {
            bail!("That is this computer itself.")
        }
        let folder = tern_link::other(&self.home, host);
        std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
        let screen = tern_link::pair_with(&folder, host, reach, name.trim())?;
        // The device asking is that host's own screen: one computer with it, to a person.
        tern_link::keep_screen(&folder, asking);
        // The host's own screen looks again at which computers it has.
        self.tell_devices();
        Ok(screen)
    }

    /// Trusts a device by its key and the name it goes by, with no code.
    pub(crate) fn trust_device(&self, device: &DeviceId, name: &str) -> Result<()> {
        self.store().trust(device, name.trim())?;
        self.tell_devices();
        Ok(())
    }

    /// Offers a new device a pairing, for five minutes: the digits for one on this host's
    /// network, and the long code for a computer anywhere. A new device that brings either is
    /// trusted from then on.
    pub(crate) async fn invite(&self) -> Result<Value> {
        let Some(linked) = self.linked.get() else { bail!("This host does not take other devices.") };
        let invitation = linked.invite().await;
        Ok(json!({ "code": invitation.code.digits(), "long": invitation.long.to_text() }))
    }

    pub(crate) fn trusts(&self, device: &DeviceId) -> bool {
        self.store().trusts(device).unwrap_or(false)
    }

    /// The devices this host trusts, and which are connected now.
    pub(crate) fn devices(&self) -> Result<Vec<Device>> {
        let here = self.here.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut devices = self.store().devices()?;
        for device in &mut devices {
            device.here = here.contains_key(&device.id);
        }
        Ok(devices)
    }

    /// Tells the host's own screen the devices as they now are.
    fn tell_devices(&self) {
        if let (Ok(devices), Ok(seq)) = (self.devices(), self.store().place()) {
            self.tell(Change::Shell(Event::Devices { seq, devices }));
        }
    }

    /// A trusted device connected (`came`) or one of its connections ended.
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

    /// Gives a device the name its owner knows it by. An empty one gives back the name the
    /// device said for itself.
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

    /// Stops trusting a device, as this host's owner asked: its connections end, and it must
    /// pair again to come back. One another computer vouched for is not taken again from that
    /// computer. The computers this host vouched for it at are told.
    pub(crate) fn remove_device(self: &Arc<Self>, device: &DeviceId) -> Result<()> {
        let vouched = self.store().setting(&format!("{VOUCHED}{}", device.0))?;
        if let Some((computer, of)) = vouched.as_deref().and_then(|vouched| vouched.split_once(' ')) {
            self.store().set(&format!("{REFUSED}{computer}:{of}"), "")?;
        }
        self.untrust(device)
    }

    /// No longer trusts `device`, and tells the computers this host is paired with, which may
    /// trust it because this host vouched for it.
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

    /// Forgets which computer vouched for `device`, if one did.
    fn forget_vouched(&self, device: &DeviceId) -> Result<()> {
        let mut store = self.store();
        if let Some(vouched) = store.setting(&format!("{VOUCHED}{}", device.0))? {
            let (computer, of) = vouched.split_once(' ').unwrap_or_default();
            store.unset(&format!("{VOUCHED_FOR}{computer}:{of}"))?;
            store.unset(&format!("{VOUCHED}{}", device.0))?;
        }
        Ok(())
    }

    /// Asks `computer`, one this host is paired with, to trust `device`, called `name`: the key
    /// a device of this host's, `of`, will use there. Once that computer has, the device sees it.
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

    /// The computer whose screen here is `by` vouches for `device`, called `name`, which it
    /// trusts as `of`: this host trusts it too. Not one this host's owner removed after it was
    /// vouched for: they pair it here with a code if they want it back.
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

    /// The computer whose screen here is `by` no longer trusts its device `of`: nor does this
    /// host trust the device it vouched for as `of`.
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

    /// Tells the computers this host is paired with which of its devices it no longer trusts,
    /// as it kept to tell them, and tries again later where one could not be reached. One no
    /// longer paired with is not told.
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
                    // One kept after the look and before the flag fell is told now, not later.
                    if !left(&host) || host.disowning.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    continue;
                }
                tokio::time::sleep(DISOWN_AGAIN).await;
            }
        });
    }

    /// Whether `port` is one a result is served on: the only ports a device may reach.
    pub(crate) fn serves(&self, port: u16) -> bool {
        let doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let handed = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        doors.values().chain(handed.values()).any(|door| door.port() == port)
    }

    /// Where a session's agent puts a file to hand it to the person. It is made if it is not there.
    fn outbox(&self, session: &SessionId) -> Result<PathBuf> {
        let outbox = self.home.join("handed").join(&session.0);
        std::fs::create_dir_all(&outbox).with_context(|| format!("could not make {}", outbox.display()))?;
        Ok(outbox)
    }

    /// Where what another computer handed back to a session is put, for its agent to use. It is
    /// made if it is not there.
    pub(crate) fn inbox(&self, session: &SessionId) -> Result<PathBuf> {
        let inbox = self.home.join("received").join(&session.0);
        std::fs::create_dir_all(&inbox).with_context(|| format!("could not make {}", inbox.display()))?;
        Ok(inbox)
    }

    /// The files a session has handed over, by name: the files in its outbox, and nothing inside
    /// a folder there.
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

    /// Looks at what a session has handed over, when a turn of its has ended, and says so on the
    /// Session if that has changed.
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

    /// Where a session's files are served: what each one's address begins with. A file it
    /// handed over is asked for by its name, and one that was attached to it by the folder
    /// it is kept in and its name. The first asking opens a door for them, which stays for
    /// as long as the host runs.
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
                // Only a file the session handed over, by its own name.
                None => {
                    host.handed_files(&of).iter().any(|file| file.name == *name).then_some(())?;
                    Some(Told::File(host.home.join("handed").join(&of.0).join(name)))
                }
                // Only a file that was attached to this session, where the host keeps it.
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

    /// Where the files a session handed over are served.
    pub(crate) fn open_files(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if self.handed_files(session).is_empty() {
            bail!("That session has handed over no files.")
        }
        self.files_door(session)
    }

    /// The files that were attached to what was said in a session, in the order they were.
    pub(crate) fn attached_files(&self, session: &SessionId) -> Vec<HandedFile> {
        self.store().attached(session).unwrap_or_default()
    }

    /// Where the files attached in a session are served, for any device that sees the session.
    pub(crate) fn open_attached(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if self.attached_files(session).is_empty() {
            bail!("Nothing was attached in that session.")
        }
        self.files_door(session)
    }

    /// One of the agent's own options and a value for it, as a session may choose them: an
    /// option the agent called `agent` offers, and a value it offers for it, or none to go back
    /// to what the host's owner chose.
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

    /// Chooses one of the agent's own options for one session alone, from its next turn on.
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
        // Nobody listening is fine: a device that connects later asks for what it missed.
        let _ = self.changes.send(change);
    }

    /// Changes from now on. Take this before a snapshot, so nothing falls between the two.
    pub(crate) fn listen(&self) -> broadcast::Receiver<Change> {
        self.changes.subscribe()
    }

    pub(crate) fn snapshot(&self) -> Result<Event> {
        self.store().snapshot()
    }

    /// One session as the list shows it, if it is on this host.
    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        self.store().summary(session)
    }

    /// How many agents passed the work along before the session's latest turn, since a person
    /// last said something.
    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        self.store().hops(session)
    }

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<(Seq, Item)>> {
        self.store().items_after(session, cursor)
    }

    /// A folder on this host becomes a project. Nothing in it is read or changed.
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

    /// The folders in `path` on this host, or with none the places to begin from, for a device to
    /// pick one to add. Looked at off the threads that answer, and given up on after a while: a
    /// Mac may be asking its owner on its own screen whether Tern may look there.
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

    /// A session the person pointed at, as much of it as another session's agent is told.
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

    /// What this host would tell an agent of one of its sessions, for a device to carry to
    /// another host whose session points at it.
    pub(crate) fn describe(&self, session: &SessionId) -> Result<Value> {
        let pointed = self.pointed(session)?;
        Ok(json!({ "title": pointed.title, "told": pointed.told() }))
    }

    /// One part of a file a device sends ahead, to attach to what it says next.
    pub(crate) fn attach(&self, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
        attached::put(&self.home, id, name, at, data)
    }

    /// The person said something, or another session's agent did. With a session, that session
    /// continues; with none, a session starts in the projects and folders named. Either way an
    /// agent takes the turn, and is given what was sent along: the words of the session that were
    /// pointed at, the files attached, a few lines about each other session pointed at, and who
    /// asked, if an agent did. `screen` is whose screen it was said on, which decides what files
    /// it may name.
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
        // What goes along is settled before the session is touched: an agent that is not here, a
        // file that is not there, or a session that is not this host's, stops it here.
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
        // Said to a session while a turn of it runs, it waits for the turn to end, all of it as it
        // came: its files are taken when it is sent.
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
                // A folder named by its path is a project from now on, if it was not one.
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
        // What was attached is the session's from now on: any device that sees it may look.
        let kept: Vec<HandedFile> = files.iter().filter_map(|file| attached::listed_file(&self.home, file)).collect();
        if let Some(event) = self.store().attach(&session, &kept)? {
            self.tell(Change::Shell(event));
        }
        // It is said in the session too, in the host's words: a person sees what went with it.
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();
        if !names.is_empty() {
            self.step(&session, &format!("Attached {}", attached::listed(&names)));
        }
        // A session of another computer is said to be there: its folders are not on this one.
        let here = pointed.iter().map(|session| format!("\u{201c}{}\u{201d}", session.title));
        let there = said
            .brought
            .iter()
            .map(|session| format!("\u{201c}{}\u{201d} on {}", session.title.trim(), session.on.trim()));
        let titles: Vec<String> = here.chain(there).collect();
        if !titles.is_empty() {
            self.step(&session, &format!("Pointed at {}", attached::listed(&titles)));
        }
        // The agent reads what was pointed at as a quotation, then what was said about it,
        // then each other session that was pointed at.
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

    /// Holds what was said to a session, if a turn of it runs, to be sent when the turn ends: what
    /// it is held as. `None` if none runs, and it is to be sent now.
    fn hold(&self, session: &SessionId, said: &Saying, screen: Screen) -> Result<Option<String>> {
        let sent = Call::Send(Saying { projects: Vec::new(), session: Some(session.clone()), ..said.clone() });
        let sent = json!({ "own": screen == Screen::Own, "call": sent });
        let Some((held, event)) = self.store().hold(session, said.text.trim(), sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
    }

    /// Takes back something said to a session that waits to be sent.
    pub(crate) fn withdraw(&self, session: &SessionId, held: &str) -> Result<()> {
        let Some(event) = self.store().withdraw(session, held)? else { bail!("That is no longer waiting to be sent.") };
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// Sends the first thing held for a session whose turn has ended, as it would have been sent
    /// when it was said. False if there was nothing to send, or the session still runs.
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

    /// A person has looked at an ended session and left it. Saying so twice is not a mistake.
    pub(crate) fn settle_seen(&self, session: &SessionId) -> Result<()> {
        if let Some(event) = self.store().settled(session)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// Puts an ended session away, out of the list on every device, or brings it back. Saying
    /// so twice is not a mistake.
    pub(crate) fn archive(&self, session: &SessionId, archived: bool) -> Result<()> {
        if let Some(event) = self.store().archive(session, archived)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// The project of the folder at `path` on this host, which is made one if it is not yet.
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

    /// A new session of `text`, in `projects`, whose turns the agent chosen as `choice` takes,
    /// the first `hops` agents from a person.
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

    /// `session` goes on with what was `said`, the turn `hops` agents from a person.
    fn again(&self, session: &SessionId, said: Item, hops: u32) -> Result<SessionId> {
        // An agent that is there keeps the session's turns; else the session's own starts.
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

    /// Where a session's agent works: its projects' folders, or a folder of its own if it has none.
    fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let folders = self.store().folders(session)?;
        if !folders.is_empty() {
            return Ok(folders);
        }
        let own = self.home.join("scratch").join(&session.0);
        std::fs::create_dir_all(&own).with_context(|| format!("could not make {}", own.display()))?;
        Ok(vec![own])
    }

    /// Hands what was said, and the files that go with it, to the session's agent, starting one if
    /// none is there.
    fn ask(self: &Arc<Self>, session: &SessionId, text: &str, files: Vec<PathBuf>) -> Result<()> {
        // A turn is known by its place in the session, which outlasts any one agent's process.
        let turn = self.store().turn(session)?;
        let taking = self.taking_for(session);
        let agent = taking.as_ref().map(|(name, _)| name.clone()).unwrap_or_default();
        // What was chosen for the agent's own options goes with every turn: for this session
        // alone where something was, and otherwise what the owner chose for every session.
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
        // Tern's own tools are told which host they are for, and which session's agent calls.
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
            // The agent's process has gone. The session continues with a new one when asked.
            let mut live = host.live();
            if live.get(&session).is_some_and(|agent| agent.id == id) {
                live.remove(&session);
            }
        });
        Ok(())
    }

    /// Stands between a session and its agent for as long as the agent's process lasts. What the
    /// person says reaches the agent once the session's repositories have been kept as they are,
    /// and when the agent says a turn is over they are kept again and compared. So what a turn
    /// changed is known without the agent telling, and one thing at a time: a turn does not
    /// begin while the one before is still being looked at.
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
        // Whether the agent is still there to be asked, and whether anyone can still ask.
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
                    // The agent has gone, and all it said has been heard.
                    None => break,
                },
            }
        }
    }

    /// Keeps each of the session's repositories as it is, before `turn` touches it. One that
    /// cannot be kept is left out of the turn's Changes, and the turn goes on.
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

    /// Keeps the same repositories as `turn` left them and compares. If files differ, the session
    /// has Changes, and every device hears of it.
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

    /// Where this session's Changes page is served to `screen`. The first asking opens a door for
    /// it, which stays for as long as the host runs. The two kinds of screen have a door each,
    /// since the page offers them different things.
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

    /// Where else a result can be opened from `screen`: on the host's own, the browser, then
    /// the editors found here.
    pub(crate) fn openers(&self, screen: Screen) -> Vec<Opener> {
        if screen == Screen::Elsewhere {
            return Vec::new();
        }
        let browser = Opener { id: BROWSER.to_owned(), name: "Browser".to_owned() };
        let editors = self.editors.iter().map(|editor| Opener { id: editor.id.clone(), name: editor.name.clone() });
        std::iter::once(browser).chain(editors).collect()
    }

    /// Which of them a person chose last, if it is still one of them.
    pub(crate) fn opener(&self, screen: Screen) -> Option<String> {
        let chosen = self.store().setting(OPEN_IN).ok().flatten()?;
        self.openers(screen).iter().any(|offered| offered.id == chosen).then_some(chosen)
    }

    /// The editor a file opens in from `screen`: the one chosen last, or else the first found.
    fn editor(&self, screen: Screen) -> Option<&Editor> {
        if screen == Screen::Elsewhere {
            return None;
        }
        let chosen = self.opener(screen);
        self.editors.iter().find(|editor| Some(&editor.id) == chosen.as_ref()).or(self.editors.first())
    }

    /// Where `file` of a repository first differs after a turn, for an editor to land on.
    fn landing(repository: &crate::store::Kept, after: &str, file: &str) -> (PathBuf, Option<u32>) {
        let line = files::diff(&repository.path, &repository.before, after, file)
            .ok()
            .and_then(|(shown, _)| files::first_change(&shown));
        (repository.path.join(file), line)
    }

    /// Opens what the session's latest turn changed in `opener`, and remembers that choice for the
    /// host. An editor is started here, on the files as they are now, each where it first
    /// differs. The browser is the device's own to open. It waits for git.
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

    /// What a session's Changes page asks: which files each turn changed, and how one differs.
    /// Under `/api/do/` it asks for something to be done: a file opened in the person's editor.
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
                // The editor a file would open in, for the page to offer it by name.
                let editor = self.editor(screen).map(|editor| json!({ "id": editor.id, "name": editor.name }));
                let title = self.store().said(session, 1).ok()?;
                Some(json!({ "title": title, "turns": turns, "editor": editor }).to_string())
            }
            "/api/do/open" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(session, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let after = repository.after.as_deref()?;
                // Only a file that turn changed, and that is still there to open.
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

    /// What an agent reported about a turn becomes the session's record.
    fn did(self: &Arc<Self>, session: &SessionId, agent: u64, turn: u64, did: Did) {
        if !self.live().get(session).is_some_and(|live| live.id == agent && live.turn == turn) {
            return;
        }
        // A session that is over takes no more, so none of these can fail in a way worth telling.
        let _ = match did {
            Did::Step(text) => self.record(session, Item::Step { text: text.clone() }, Some(&text)),
            // Its words on the way are kept whole, and the session's sentence is their opening.
            Did::Said(text) => {
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(session, Item::Note { text }, says.as_deref())
            }
            Did::AgentSession(id) => self.store().keep_agent_session(session, &id),
            // What it offers is kept under its name, for every session of that agent's. The
            // stand-in offers nothing.
            Did::Offers(options) => self.speaking(session).map_or(Ok(()), |agent| self.keep_options(&agent, &options)),
            Did::Commands(commands) => {
                self.speaking(session).map_or(Ok(()), |agent| self.keep_commands(&agent, &commands))
            }
            // What was said while it ran is sent now, a turn at a time.
            Did::Finished(message) => {
                let says = agent::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                self.record(session, Item::Message { text: message.clone(), turn }, None)
                    .and_then(|()| self.settle(session, SessionState::Done, says).map(drop))
                    .and_then(|()| self.release(session).map(drop))
            }
            // The session waits, and every device shows what is asked.
            Did::Asked(request) => {
                let says = format!("Waiting for you. {}", request.title);
                self.store().ask(session, &request, &says).map(|asked| match asked {
                    Some(event) => self.tell(Change::Shell(event)),
                    // The session already waits on something else: one thing is asked at a time,
                    // and the agent is told no to this, with its own word for it.
                    None => self.decline(session, &request),
                })
            }
            // An offer to the person, kept on the session for whichever device they pick up.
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

    /// What a person calls the agent of `session` that is there now: `None` for the stand-in, or
    /// with none there.
    fn speaking(&self, session: &SessionId) -> Option<String> {
        self.live().get(session).map(|live| live.name.clone()).filter(|name| !name.is_empty())
    }

    /// Tells a session's agent no to something it asked to be allowed, where it offered a no.
    fn decline(&self, session: &SessionId, request: &Request) {
        let no = |kind| request.choices.iter().find(|offered| offered.kind == kind);
        let Some(no) = no(ChoiceKind::RejectOnce).or_else(|| no(ChoiceKind::RejectAlways)) else { return };
        if let Some(agent) = self.live().get(session) {
            let _ = agent.asks.send(Ask::Answer { request: request.id.clone(), choice: no.id.clone() });
        }
    }

    /// Whether a session was stopped, by a person or because it could not go on, as it stands now.
    pub(crate) fn was_stopped(&self, session: &SessionId) -> bool {
        let Ok(Event::Snapshot { sessions, .. }) = self.store().snapshot() else { return false };
        sessions.iter().any(|known| known.id == *session && known.state == SessionState::Stopped)
    }

    /// Whether a session's agent is there now, with a turn of the session in hand or just ended.
    pub(crate) fn attended(&self, session: &SessionId) -> bool {
        self.live().contains_key(session)
    }

    /// The host itself asks the person something on a running session, as its agent would: the
    /// Session waits, and every device shows the request. What comes back is their answer, one
    /// of the request's own choices by its id, or nothing if the session ends first. It cannot
    /// be asked of a session that is not running: one that has ended, or waits on something else.
    pub(crate) fn raise(&self, session: &SessionId, request: Request) -> Result<oneshot::Receiver<String>> {
        let says = format!("Waiting for you. {}", request.title);
        let (answer, answered) = oneshot::channel();
        // Kept before the session is seen to wait, so an answer cannot arrive unexpected.
        let mut raised = self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(event) = self.store().ask(session, &request, &says)? else {
            bail!("That session is not running, or already waits for the person.")
        };
        raised.insert(session.clone(), Raised { request: request.id, answer });
        drop(raised);
        self.tell(Change::Shell(event));
        Ok(answered)
    }

    /// Adds a step of the host's own to a running session: something done for its agent.
    pub(crate) fn step(&self, session: &SessionId, text: &str) {
        let _ = self.record(session, Item::Step { text: text.to_owned() }, Some(text));
    }

    /// Adds an item to a running session's timeline, with the sentence it now shows if it has one.
    fn record(&self, session: &SessionId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((seq, event)) = self.store().append(session, &item, says)? {
            self.tell(Change::Item { session: session.clone(), seq, item });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// The session is over, one way or another. False if it already was.
    fn settle(&self, session: &SessionId, state: SessionState, says: &str) -> Result<bool> {
        // What the host asked the person on it will not be answered now: whoever waits for
        // the answer hears that there is none.
        self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
        let ended = self.store().settle(session, state, says)?;
        Ok(ended.map(|event| self.tell(Change::Shell(event))).is_some())
    }

    /// A person answered what a session's agent asked, with one of the agent's choices. The first
    /// answer is the answer: a later one, from any device, is told so.
    pub(crate) fn choose(&self, session: &SessionId, request: &str, choice: &str) -> Result<()> {
        let Some((chosen, event)) = self.store().answer(session, request, choice)? else {
            bail!("That has already been answered.")
        };
        self.tell(Change::Shell(event));
        self.record(session, Item::Step { text: format!("You chose \u{201c}{}\u{201d}", chosen.name) }, None)?;
        // What the host itself asked is the host's to hear, and no business of the agent's.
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
            // Its agent went between the asking and the answer: there is nobody to tell.
            self.settle(session, SessionState::Stopped, "The agent that asked is no longer there. Say more to go on.")?;
        }
        Ok(())
    }

    /// The person stopped a session.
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
