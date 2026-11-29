//! The host's Works and projects: starting Works, what happens to them, and telling whoever
//! listens.

use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tern_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOption, Brought, Call, Changes, ChoiceKind, Chosen, Computer, Device,
    DeviceId, Event, Handed, HandedFile, HostId, HostSettings, Item, Opener, Project, ProjectId, Request, Seq, WorkId,
    WorkState,
};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::{
    agent::{self, Agents, Ask, Did, KnownAgent, Start},
    attached::{self, Pointed},
    editors::Editor,
    files::{self, How, Line},
    projects,
    router::{self, Told},
    store::Store,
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

/// What a person said, and what they sent along with it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Said<'a> {
    pub text: &'a str,
    /// The projects a new Work runs in.
    pub projects: &'a [ProjectId],
    /// The Work it continues, if it continues one.
    pub work: Option<&'a WorkId>,
    /// Words the Work showed that it is about.
    pub about: Option<&'a str>,
    /// Files that go with it, by their paths on this host.
    pub files: &'a [String],
    /// Other Works of this host it points at.
    pub mentions: &'a [WorkId],
    /// Works of other hosts it points at, as the device was told of them there.
    pub brought: &'a [Brought],
    /// What is chosen for this Work alone among its agent's own options, from this turn on.
    pub chosen: &'a [Chosen],
}

/// Something a connected device may want to hear.
#[derive(Debug, Clone)]
pub(crate) enum Change {
    /// The Works list or the projects changed.
    Shell(Event),
    /// A Work's timeline grew.
    Item { work: WorkId, seq: Seq, item: Item },
    /// A device is no longer trusted: its connections end.
    Untrusted(DeviceId),
    /// The host's settings changed by themselves: an agent finished installing, or the host
    /// heard of a newer version of one.
    Settings,
}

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

/// Something the host itself asked the person on a Work, and where their answer goes.
struct Raised {
    request: String,
    answer: oneshot::Sender<String>,
}

/// A Work's agent while its process is there to be asked.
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
    live: Mutex<HashMap<WorkId, Live>>,
    starts: AtomicU64,
    /// A command named for this run that starts an agent, speaking ACP: used unless the host's
    /// owner chose an agent.
    given: Option<Vec<String>>,
    /// The agents this host can start by name: which are installed, and its own copies.
    agents: Arc<Agents>,
    /// How long the stand-in takes over each step.
    pace: Duration,
    /// Where each Work's Changes page is served to each kind of screen, once one has opened it.
    doors: Mutex<HashMap<(WorkId, Screen), router::Door>>,
    /// Where the files each Work handed over are served, once a device has asked for them.
    handed: Mutex<HashMap<WorkId, router::Door>>,
    /// The editors a result can be opened in on this host.
    editors: Vec<Editor>,
    /// Who this host is on the link, once it answers there.
    linked: OnceLock<tern_link::Linked>,
    /// The devices connected now, each with how many connections it has.
    here: Mutex<HashMap<DeviceId, u32>>,
    /// The command that starts Tern's own tools for an agent, if agents here are given any.
    tool: Option<Vec<String>>,
    /// What the host itself has asked the person, on the Works that wait for it.
    raised: Mutex<HashMap<WorkId, Raised>>,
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
        // Agents are children of the daemon: a Work that was running when it stopped is not now.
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
        }))
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn live(&self) -> MutexGuard<'_, HashMap<WorkId, Live>> {
        self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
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

    /// What takes a Work's turns now: what a person calls it, and the command that starts it.
    /// What the host's owner chose comes first; left to the host, the command named for this
    /// run, or else the first agent found here. `None` when nothing would start.
    fn taking(&self) -> Option<(String, Vec<String>)> {
        let chosen = self.store().setting(AGENT).ok().flatten().unwrap_or_else(|| AGENT_AUTO.to_owned());
        match chosen.as_str() {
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

    /// What the agent that takes the turns lets its owner choose, as it last said, each with
    /// what the owner chose for it. None until a Work of that agent's has started.
    fn options(&self) -> Vec<AgentOption> {
        let Some((agent, _)) = self.taking() else { return Vec::new() };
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

    /// Keeps what the agent that takes the turns said it lets its owner choose.
    fn keep_options(&self, said: &[AgentOption]) -> Result<()> {
        let Some((agent, _)) = self.taking() else { return Ok(()) };
        self.store().set(&format!("{OFFERS}{agent}"), &serde_json::to_string(said)?)
    }

    /// The commands the agent that takes the turns last said it takes. None until a Work of
    /// that agent's has started.
    fn commands(&self) -> Vec<AgentCommand> {
        let Some((agent, _)) = self.taking() else { return Vec::new() };
        let said = self.store().setting(&format!("{COMMANDS}{agent}")).ok().flatten();
        said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default()
    }

    /// Keeps the commands the agent that takes the turns says it takes.
    fn keep_commands(&self, said: &[AgentCommand]) -> Result<()> {
        let Some((agent, _)) = self.taking() else { return Ok(()) };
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
        let system = match std::env::consts::OS {
            "macos" => "macOS",
            "windows" => "Windows",
            "linux" => "Linux",
            other => other,
        };
        HostSettings {
            name: self.name().unwrap_or_default(),
            agents: self.agents.offers(),
            updating: self.agents.updating(),
            agent: kept(AGENT).unwrap_or_else(|| AGENT_AUTO.to_owned()),
            command: kept(COMMAND).unwrap_or_default(),
            taking: self.taking().map(|(name, _)| name),
            options: self.options(),
            commands: self.commands(),
            relays: self.relays().unwrap_or_else(|| tern_link::Relays::Public.name().to_owned()),
            build: env!("CARGO_PKG_VERSION").to_owned(),
            system: system.to_owned(),
            home: self.home.to_string_lossy().into_owned(),
        }
    }

    /// A screen is looking at the settings: where the host has not heard for a while what
    /// there is to install of its agents, it finds out, and tells every device if that changes
    /// what they say.
    pub(crate) fn look_for_agents(self: &Arc<Self>) {
        let host = self.clone();
        self.agents.look(move || host.tell(Change::Settings));
    }

    /// Installs the host's own copy of the agent known as `id`, or updates it, in the
    /// background. Every device is told the settings again once it has ended.
    pub(crate) fn install_agent(self: &Arc<Self>, id: &str) -> Result<()> {
        let host = self.clone();
        self.agents.install(id, move || host.tell(Change::Settings))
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
    /// `relays`. An agent takes the turns of Works that start or go on after this; a name is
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
            Some(Computer { unasked: self.unasked(&id), id, name })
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

    /// Stops trusting a device: its connections end, and it must pair again to come back.
    pub(crate) fn remove_device(&self, device: &DeviceId) -> Result<()> {
        if !self.store().untrust(device)? {
            bail!("That device is not paired with this host.")
        }
        self.tell(Change::Untrusted(device.clone()));
        self.tell_devices();
        Ok(())
    }

    /// Whether `port` is one a result is served on: the only ports a device may reach.
    pub(crate) fn serves(&self, port: u16) -> bool {
        let doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let handed = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        doors.values().chain(handed.values()).any(|door| door.port() == port)
    }

    /// Where a Work's agent puts a file to hand it to the person. It is made if it is not there.
    fn outbox(&self, work: &WorkId) -> Result<PathBuf> {
        let outbox = self.home.join("handed").join(&work.0);
        std::fs::create_dir_all(&outbox).with_context(|| format!("could not make {}", outbox.display()))?;
        Ok(outbox)
    }

    /// Where what another computer handed back to a Work is put, for its agent to use. It is
    /// made if it is not there.
    pub(crate) fn inbox(&self, work: &WorkId) -> Result<PathBuf> {
        let inbox = self.home.join("received").join(&work.0);
        std::fs::create_dir_all(&inbox).with_context(|| format!("could not make {}", inbox.display()))?;
        Ok(inbox)
    }

    /// The files a Work has handed over, by name: the files in its outbox, and nothing inside
    /// a folder there.
    pub(crate) fn handed_files(&self, work: &WorkId) -> Vec<HandedFile> {
        let Ok(kept) = std::fs::read_dir(self.home.join("handed").join(&work.0)) else { return Vec::new() };
        let file = |entry: std::fs::DirEntry| {
            let about = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some(HandedFile { name, bytes: about.len(), at: String::new(), place: String::new() })
        };
        let mut files: Vec<HandedFile> = kept.flatten().filter_map(file).collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    /// Looks at what a Work has handed over, when a turn of its has ended, and says so on the
    /// Work if that has changed.
    fn look_handed(&self, work: &WorkId) {
        let files = self.handed_files(work);
        let handed = files.first().map(|first| Handed {
            files: files.len() as u32,
            bytes: files.iter().map(|file| file.bytes).sum(),
            name: first.name.clone(),
        });
        if let Ok(Some(event)) = self.store().handed(work, handed.as_ref()) {
            self.tell(Change::Shell(event));
        }
    }

    /// Where a Work's files are served: what each one's address begins with. A file it
    /// handed over is asked for by its name, and one that was attached to it by the folder
    /// it is kept in and its name. The first asking opens a door for them, which stays for
    /// as long as the host runs.
    fn files_door(self: &Arc<Self>, work: &WorkId) -> Result<String> {
        let mut doors = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(door) = doors.get(work) {
            return Ok(door.files());
        }
        let (host, of) = (Arc::downgrade(self), work.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let host = host.upgrade()?;
            let name = asked.get("name").filter(|_| path == router::GET)?;
            match name.split_once('/') {
                // Only a file the Work handed over, by its own name.
                None => {
                    host.handed_files(&of).iter().any(|file| file.name == *name).then_some(())?;
                    Some(Told::File(host.home.join("handed").join(&of.0).join(name)))
                }
                // Only a file that was attached to this Work, where the host keeps it.
                Some((at, name)) => {
                    let attached = host.attached_files(&of);
                    attached.iter().any(|file| file.at == at && file.name == name).then_some(())?;
                    attached::kept_file(&host.home, at, name).map(Told::File)
                }
            }
        };
        let door = router::open("", Arc::new(told))?;
        let files = door.files();
        doors.insert(work.clone(), door);
        Ok(files)
    }

    /// Where the files a Work handed over are served.
    pub(crate) fn open_files(self: &Arc<Self>, work: &WorkId) -> Result<String> {
        if self.handed_files(work).is_empty() {
            bail!("That Work has handed over no files.")
        }
        self.files_door(work)
    }

    /// The files that were attached to what was said in a Work, in the order they were.
    pub(crate) fn attached_files(&self, work: &WorkId) -> Vec<HandedFile> {
        self.store().attached(work).unwrap_or_default()
    }

    /// Where the files attached in a Work are served, for any device that sees the Work.
    pub(crate) fn open_attached(self: &Arc<Self>, work: &WorkId) -> Result<String> {
        if self.attached_files(work).is_empty() {
            bail!("Nothing was attached in that Work.")
        }
        self.files_door(work)
    }

    /// One of the agent's own options and a value for it, as a Work may choose them: an
    /// option the agent offers, and a value it offers for it, or none to go back to what the
    /// host's owner chose.
    fn offered(&self, option: &str, value: &str) -> Result<()> {
        let options = self.options();
        let Some(known) = options.iter().find(|known| known.id == option) else {
            bail!("The agent on this host has not offered that to choose.")
        };
        if !value.is_empty() && !known.choices.iter().any(|choice| choice.value == value) {
            bail!("{} cannot be set to that.", known.name)
        }
        Ok(())
    }

    /// Chooses one of the agent's own options for one Work alone, from its next turn on.
    pub(crate) fn prefer(&self, work: &WorkId, option: &str, value: &str) -> Result<()> {
        self.offered(option, value)?;
        let value = Some(value).filter(|value| !value.is_empty());
        if let Some(event) = self.store().prefer(work, option, value)? {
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

    pub(crate) fn items_after(&self, work: &WorkId, cursor: Option<Seq>) -> Result<Vec<(Seq, Item)>> {
        self.store().items_after(work, cursor)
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

    pub(crate) fn remove_project(&self, project: &ProjectId) -> Result<()> {
        let Some(removed) = self.store().remove_project(project)? else { bail!("That project is not on this host.") };
        self.tell(Change::Shell(removed));
        Ok(())
    }

    /// A Work the person pointed at, as much of it as another Work's agent is told.
    fn pointed(&self, work: &WorkId) -> Result<Pointed> {
        let store = self.store();
        let Event::Snapshot { works, .. } = store.snapshot()? else { bail!("a snapshot is a snapshot") };
        let known = works.into_iter().find(|known| known.id == *work);
        let known = known.context("A Work that was pointed at is not on this host.")?;
        let (mut more, mut last) = (Vec::new(), None);
        for (_, item) in store.items_after(work, None)? {
            match item {
                Item::Said { text, .. } => more.push(text),
                Item::Message { text } => last = Some(text),
                Item::Step { .. } | Item::Note { .. } | Item::Unknown => {}
            }
        }
        let unfinished = (known.state != WorkState::Done).then_some(known.says);
        Ok(Pointed { title: known.title, folders: store.folders(work)?, more, last, unfinished })
    }

    /// What this host would tell an agent of one of its Works, for a device to carry to
    /// another host whose Work points at it.
    pub(crate) fn describe(&self, work: &WorkId) -> Result<Value> {
        let pointed = self.pointed(work)?;
        Ok(json!({ "title": pointed.title, "told": pointed.told() }))
    }

    /// One part of a file a device sends ahead, to attach to what it says next.
    pub(crate) fn attach(&self, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
        attached::put(&self.home, id, name, at, data)
    }

    /// The person said something. With a Work, that Work continues; with none, a Work starts in
    /// the projects named. Either way an agent takes the turn, and is given what was sent
    /// along: the words of the Work that were pointed at, the files attached, and a few lines
    /// about each other Work pointed at. `screen` is whose screen it was said on, which
    /// decides what files it may name.
    pub(crate) fn send(self: &Arc<Self>, said: &Said<'_>, screen: Screen) -> Result<WorkId> {
        let text = said.text.trim();
        if text.is_empty() {
            bail!("There was nothing to do: the request was empty.")
        }
        let about = said.about.map(str::trim).filter(|words| !words.is_empty());
        // What goes along is settled before the Work is touched: a file that is not there, or
        // a Work that is not this host's, stops it here.
        for chosen in said.chosen {
            self.offered(&chosen.id, &chosen.value)?;
        }
        let pointed: Vec<Pointed> = said.mentions.iter().map(|work| self.pointed(work)).collect::<Result<_>>()?;
        // Said to a Work while a turn of it runs, it waits for the turn to end, all of it as it
        // came: its files are taken when it is sent.
        if let Some(work) = said.work
            && self.hold(work, said, screen)?
        {
            return Ok(work.clone());
        }
        let files = attached::taken(&self.home, said.files, screen == Screen::Own)?;
        let work = match said.work {
            Some(work) => self.again(work, text, about)?,
            None => self.begin(text, said.projects)?,
        };
        for chosen in said.chosen {
            self.prefer(&work, &chosen.id, &chosen.value)?;
        }
        // What was attached is the Work's from now on: any device that sees it may look.
        let kept: Vec<HandedFile> = files.iter().filter_map(|file| attached::listed_file(&self.home, file)).collect();
        if let Some(event) = self.store().attach(&work, &kept)? {
            self.tell(Change::Shell(event));
        }
        // It is said in the Work too, in the host's words: a person sees what went with it.
        let names: Vec<String> =
            files.iter().filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect();
        if !names.is_empty() {
            self.step(&work, &format!("Attached {}", attached::listed(&names)));
        }
        // A Work of another computer is said to be there: its folders are not on this one.
        let here = pointed.iter().map(|work| format!("\u{201c}{}\u{201d}", work.title));
        let there =
            said.brought.iter().map(|work| format!("\u{201c}{}\u{201d} on {}", work.title.trim(), work.on.trim()));
        let titles: Vec<String> = here.chain(there).collect();
        if !titles.is_empty() {
            self.step(&work, &format!("Pointed at {}", attached::listed(&titles)));
        }
        // The agent reads what was pointed at as a quotation, then what was said about it,
        // then each other Work that was pointed at.
        let quoted = |words: &str| words.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
        let mut asked = match about {
            Some(words) => format!("About this, from what you showed me:\n\n{}\n\n{text}", quoted(words)),
            None => text.to_owned(),
        };
        for other in &pointed {
            asked = format!("{asked}\n\n{}", other.told());
        }
        for other in said.brought {
            asked = format!("{asked}\n\n{}", attached::elsewhere(&other.text, &other.on));
        }
        self.ask(&work, &asked, files)?;
        Ok(work)
    }

    /// Holds what was said to a Work, if a turn of it runs, to be sent when the turn ends.
    /// False if none runs, and it is to be sent now.
    fn hold(&self, work: &WorkId, said: &Said<'_>, screen: Screen) -> Result<bool> {
        let sent = Call::Send {
            text: said.text.to_owned(),
            projects: Vec::new(),
            work: Some(work.clone()),
            about: said.about.map(str::to_owned),
            files: said.files.to_vec(),
            mentions: said.mentions.to_vec(),
            brought: said.brought.to_vec(),
            chosen: said.chosen.to_vec(),
        };
        let sent = json!({ "own": screen == Screen::Own, "call": sent });
        let Some(event) = self.store().hold(work, said.text.trim(), sent)? else { return Ok(false) };
        self.tell(Change::Shell(event));
        Ok(true)
    }

    /// Takes back something said to a Work that waits to be sent.
    pub(crate) fn withdraw(&self, work: &WorkId, held: &str) -> Result<()> {
        let Some(event) = self.store().withdraw(work, held)? else { bail!("That is no longer waiting to be sent.") };
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// Sends the first thing held for a Work whose turn has ended, as it would have been sent
    /// when it was said. False if there was nothing to send, or the Work still runs.
    pub(crate) fn release(self: &Arc<Self>, work: &WorkId) -> Result<bool> {
        let Some((sent, event)) = self.store().unhold(work)? else { return Ok(false) };
        self.tell(Change::Shell(event));
        let screen = if sent["own"].as_bool() == Some(true) { Screen::Own } else { Screen::Elsewhere };
        let Ok(Call::Send { text, work: Some(continued), about, files, mentions, brought, chosen, .. }) =
            serde_json::from_value(sent["call"].clone())
        else {
            bail!("What was held for that Work could not be read.")
        };
        let said = Said {
            text: &text,
            projects: &[],
            work: Some(&continued),
            about: about.as_deref(),
            files: &files,
            mentions: &mentions,
            brought: &brought,
            chosen: &chosen,
        };
        self.send(&said, screen).map(|_| true)
    }

    /// A person has looked at an ended Work and left it. Saying so twice is not a mistake.
    pub(crate) fn settle_seen(&self, work: &WorkId) -> Result<()> {
        if let Some(event) = self.store().settled(work)? {
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    fn begin(&self, text: &str, projects: &[ProjectId]) -> Result<WorkId> {
        let agent = self.taking().map(|(name, _)| name).unwrap_or_default();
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
        let started = store.start(text, "Starting", &chosen, &agent)?;
        drop(store);
        let Event::Work { work, .. } = &started else { bail!("a new Work is a Work") };
        let id = work.id.clone();
        self.tell(Change::Shell(started));
        Ok(id)
    }

    fn again(&self, work: &WorkId, said: &str, about: Option<&str>) -> Result<WorkId> {
        // An agent that is there keeps the Work's turns; else whichever would start now.
        let live = self.live().get(work).map(|agent| agent.name.clone());
        let agent = live.or_else(|| self.taking().map(|(name, _)| name)).unwrap_or_default();
        let Some((seq, item, event)) = self.store().again(work, said, about, "Starting", &agent)? else {
            bail!("That Work is still going. Stop it first, or wait for it to finish.")
        };
        self.tell(Change::Item { work: work.clone(), seq, item });
        self.tell(Change::Shell(event));
        Ok(work.clone())
    }

    /// Where a Work's agent works: its projects' folders, or a folder of its own if it has none.
    fn folders(&self, work: &WorkId) -> Result<Vec<PathBuf>> {
        let folders = self.store().folders(work)?;
        if !folders.is_empty() {
            return Ok(folders);
        }
        let own = self.home.join("scratch").join(&work.0);
        std::fs::create_dir_all(&own).with_context(|| format!("could not make {}", own.display()))?;
        Ok(vec![own])
    }

    /// Hands what was said, and the files that go with it, to the Work's agent, starting one if
    /// none is there.
    fn ask(self: &Arc<Self>, work: &WorkId, text: &str, files: Vec<PathBuf>) -> Result<()> {
        // A turn is known by its place in the Work, which outlasts any one agent's process.
        let turn = self.store().turn(work)?;
        // What was chosen for the agent's own options goes with every turn: for this Work
        // alone where something was, and otherwise what the owner chose for every Work.
        let own = self.store().preferred(work)?;
        let chosen: Vec<(String, String)> = self
            .options()
            .into_iter()
            .filter_map(|option| {
                let offers = |value: &String| option.choices.iter().any(|choice| choice.value == *value);
                let for_this = own.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone());
                let value = for_this.filter(offers).or(Some(option.chosen).filter(|value| !value.is_empty()))?;
                Some((option.id, value))
            })
            .collect();
        let mut live = self.live();
        if let Some(agent) = live.get_mut(work) {
            agent.turn = turn;
            let ask = Ask::Turn { turn, text: text.to_owned(), files: files.clone(), chosen: chosen.clone() };
            if agent.asks.send(ask).is_ok() {
                return Ok(());
            }
        }
        // Tern's own tools are told which host they are for, and which Work's agent calls.
        let tool = self.tool.clone().map(|mut tool| {
            tool.extend(["--home".to_owned(), self.home.to_string_lossy().into_owned()]);
            tool.extend(["--work".to_owned(), work.0.clone()]);
            tool
        });
        let start = Start {
            folders: self.folders(work)?,
            session: self.store().session(work)?,
            outbox: self.outbox(work)?,
            inbox: self.inbox(work)?,
            attached: attached::folder(&self.home),
            tool,
        };
        let (asks, asked) = mpsc::unbounded_channel();
        let id = self.starts.fetch_add(1, Ordering::Relaxed);
        let _ = asks.send(Ask::Turn { turn, text: text.to_owned(), files, chosen });
        let (name, command) = self.taking().unzip();
        live.insert(work.clone(), Live { id, name: name.unwrap_or_default(), asks, turn });
        drop(live);
        let (host, work) = (self.clone(), work.clone());
        tokio::spawn(async move {
            host.attend(&work, id, command, start, asked).await;
            // The agent's process has gone. The Work continues with a new one when asked.
            let mut live = host.live();
            if live.get(&work).is_some_and(|agent| agent.id == id) {
                live.remove(&work);
            }
        });
        Ok(())
    }

    /// Stands between a Work and its agent for as long as the agent's process lasts. What the
    /// person says reaches the agent once the Work's repositories have been kept as they are,
    /// and when the agent says a turn is over they are kept again and compared. So what a turn
    /// changed is known without the agent telling, and one thing at a time: a turn does not
    /// begin while the one before is still being looked at.
    async fn attend(
        self: &Arc<Self>,
        work: &WorkId,
        id: u64,
        command: Option<Vec<String>>,
        start: Start,
        mut asked: mpsc::UnboundedReceiver<Ask>,
    ) {
        let (to_agent, asks) = mpsc::unbounded_channel();
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let agent = agent::work(command, self.pace, start, asks, report);
        tokio::pin!(agent);
        // Whether the agent is still there to be asked, and whether anyone can still ask.
        let (mut there, mut open) = (true, true);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, text, files, chosen }) => {
                        self.keep_before(work, turn).await;
                        let _ = to_agent.send(Ask::Turn { turn, text, files, chosen });
                    }
                    Some(other) => drop(to_agent.send(other)),
                    None => open = false,
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        if matches!(did, Did::Finished(_) | Did::Stopped | Did::Failed(_)) {
                            self.keep_after(work, turn).await;
                            self.look_handed(work);
                        }
                        self.did(work, id, turn, did);
                    }
                    // The agent has gone, and all it said has been heard.
                    None => break,
                },
            }
        }
    }

    /// Keeps each of the Work's repositories as it is, before `turn` touches it. One that
    /// cannot be kept is left out of the turn's Changes, and the turn goes on.
    async fn keep_before(&self, work: &WorkId, turn: u64) {
        let places = self.store().places(work).unwrap_or_default();
        for mut place in places.into_iter().filter(|place| files::is_repository(&place.path)) {
            let (scratch, folder) = (self.home.join("tmp"), place.path.clone());
            let name = format!("refs/tern/turns/{}/{turn}/before", work.0);
            match tokio::task::spawn_blocking(move || files::record(&scratch, &folder, &name)).await {
                Ok(Ok(commit)) => {
                    place.before = commit;
                    let _ = self.store().keep_before(work, turn, &place);
                }
                Ok(Err(why)) => eprintln!("ternd: {} was not kept before a turn: {why:#}", place.path.display()),
                Err(_) => {}
            }
        }
    }

    /// Keeps the same repositories as `turn` left them and compares. If files differ, the Work
    /// has Changes, and every device hears of it.
    async fn keep_after(&self, work: &WorkId, turn: u64) {
        let kept = self.store().kept(work, Some(turn)).unwrap_or_default();
        let (mut files, mut projects) = (0, Vec::new());
        for (_, repository) in kept {
            let (scratch, folder, before) = (self.home.join("tmp"), repository.path.clone(), repository.before.clone());
            let name = format!("refs/tern/turns/{}/{turn}/after", work.0);
            let compared = tokio::task::spawn_blocking(move || {
                let after = files::record(&scratch, &folder, &name)?;
                let differ = files::changed(&folder, &before, &after)?.len() as u32;
                anyhow::Ok((after, differ))
            });
            match compared.await {
                Ok(Ok((after, differ))) => {
                    let _ = self.store().keep_after(work, turn, repository.position, &after, differ);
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
            && let Ok(Some(event)) = self.store().changes(work, &Changes { turn, files, projects })
        {
            self.tell(Change::Shell(event));
        }
    }

    /// Where this Work's Changes page is served to `screen`. The first asking opens a door for
    /// it, which stays for as long as the host runs. The two kinds of screen have a door each,
    /// since the page offers them different things.
    pub(crate) fn open_changes(self: &Arc<Self>, work: &WorkId, screen: Screen) -> Result<String> {
        if self.store().kept(work, None)?.is_empty() {
            bail!("That Work has changed no files.")
        }
        let mut doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let shown = (work.clone(), screen);
        if let Some(door) = doors.get(&shown) {
            return Ok(door.address());
        }
        let (host, of) = (Arc::downgrade(self), work.clone());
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

    /// Opens what the Work's latest turn changed in `opener`, and remembers that choice for the
    /// host. An editor is started here, on the files as they are now, each where it first
    /// differs. The browser is the device's own to open. It waits for git.
    pub(crate) fn open_in(&self, work: &WorkId, opener: &str, screen: Screen) -> Result<()> {
        if !self.openers(screen).iter().any(|offered| offered.id == opener) {
            bail!("This host cannot open things there.")
        }
        self.store().set(OPEN_IN, opener)?;
        let Some(editor) = self.editors.iter().find(|editor| editor.id == opener) else { return Ok(()) };
        let kept = self.store().kept(work, None)?;
        let Some(latest) = kept.first().map(|(turn, _)| *turn) else { bail!("That Work has changed no files.") };
        for (_, repository) in kept.into_iter().filter(|(turn, _)| *turn == latest) {
            let Some(after) = repository.after.as_deref() else { continue };
            let changed = files::changed(&repository.path, &repository.before, after)?;
            let still_there = changed.iter().filter(|file| file.how != How::Removed).take(MOST_OPENED);
            let landings: Vec<_> = still_there.map(|file| Self::landing(&repository, after, &file.path)).collect();
            editor.open(&repository.path, &landings)?;
        }
        Ok(())
    }

    /// What a Work's Changes page asks: which files each turn changed, and how one differs.
    /// Under `/api/do/` it asks for something to be done: a file opened in the person's editor.
    fn told(&self, work: &WorkId, screen: Screen, path: &str, asked: &HashMap<String, String>) -> Option<String> {
        match path {
            "/api/turns" => {
                let kept = self.store().kept(work, None).ok()?;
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
                        let said = self.store().said(work, turn).unwrap_or_default();
                        json!({ "turn": turn, "said": said, "projects": projects })
                    })
                    .collect();
                // The editor a file would open in, for the page to offer it by name.
                let editor = self.editor(screen).map(|editor| json!({ "id": editor.id, "name": editor.name }));
                let title = self.store().said(work, 1).ok()?;
                Some(json!({ "title": title, "turns": turns, "editor": editor }).to_string())
            }
            "/api/do/open" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(work, Some(turn)).ok()?;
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
                let kept = self.store().kept(work, Some(turn)).ok()?;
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

    /// What an agent reported about a turn becomes the Work's record.
    fn did(self: &Arc<Self>, work: &WorkId, agent: u64, turn: u64, did: Did) {
        if !self.live().get(work).is_some_and(|live| live.id == agent && live.turn == turn) {
            return;
        }
        // A Work that is over takes no more, so none of these can fail in a way worth telling.
        let _ = match did {
            Did::Step(text) => self.record(work, Item::Step { text: text.clone() }, Some(&text)),
            // Its words on the way are kept whole, and the Work's sentence is their opening.
            Did::Said(text) => {
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(work, Item::Note { text }, says.as_deref())
            }
            Did::Session(session) => self.store().keep_session(work, &session),
            Did::Offers(options) => self.keep_options(&options),
            Did::Commands(commands) => self.keep_commands(&commands),
            // What was said while it ran is sent now, a turn at a time.
            Did::Finished(message) => {
                let says = agent::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                self.record(work, Item::Message { text: message.clone() }, None)
                    .and_then(|()| self.settle(work, WorkState::Done, says).map(drop))
                    .and_then(|()| self.release(work).map(drop))
            }
            // The Work waits, and every device shows what is asked.
            Did::Asked(request) => {
                let says = format!("Waiting for you. {}", request.title);
                self.store().ask(work, &request, &says).map(|asked| match asked {
                    Some(event) => self.tell(Change::Shell(event)),
                    // The Work already waits on something else: one thing is asked at a time,
                    // and the agent is told no to this, with its own word for it.
                    None => self.decline(work, &request),
                })
            }
            // An offer to the person, kept on the Work for whichever device they pick up.
            Did::Next(next) => self.store().predict(work, next.as_deref()).map(|predicted| {
                if let Some(event) = predicted {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Stopped => Ok(()),
            Did::Failed(why) => self.settle(work, WorkState::Stopped, &why).map(drop),
        };
    }

    /// Tells a Work's agent no to something it asked to be allowed, where it offered a no.
    fn decline(&self, work: &WorkId, request: &Request) {
        let no = |kind| request.choices.iter().find(|offered| offered.kind == kind);
        let Some(no) = no(ChoiceKind::RejectOnce).or_else(|| no(ChoiceKind::RejectAlways)) else { return };
        if let Some(agent) = self.live().get(work) {
            let _ = agent.asks.send(Ask::Answer { request: request.id.clone(), choice: no.id.clone() });
        }
    }

    /// Whether a Work was stopped, by a person or because it could not go on, as it stands now.
    pub(crate) fn was_stopped(&self, work: &WorkId) -> bool {
        let Ok(Event::Snapshot { works, .. }) = self.store().snapshot() else { return false };
        works.iter().any(|known| known.id == *work && known.state == WorkState::Stopped)
    }

    /// Whether a Work's agent is there now, with a turn of the Work in hand or just ended.
    pub(crate) fn attended(&self, work: &WorkId) -> bool {
        self.live().contains_key(work)
    }

    /// The host itself asks the person something on a running Work, as its agent would: the
    /// Work waits, and every device shows the request. What comes back is their answer, one
    /// of the request's own choices by its id, or nothing if the Work ends first. It cannot
    /// be asked of a Work that is not running: one that has ended, or waits on something else.
    pub(crate) fn raise(&self, work: &WorkId, request: Request) -> Result<oneshot::Receiver<String>> {
        let says = format!("Waiting for you. {}", request.title);
        let (answer, answered) = oneshot::channel();
        // Kept before the Work is seen to wait, so an answer cannot arrive unexpected.
        let mut raised = self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(event) = self.store().ask(work, &request, &says)? else {
            bail!("That Work is not running, or already waits for the person.")
        };
        raised.insert(work.clone(), Raised { request: request.id, answer });
        drop(raised);
        self.tell(Change::Shell(event));
        Ok(answered)
    }

    /// Adds a step of the host's own to a running Work: something done for its agent.
    pub(crate) fn step(&self, work: &WorkId, text: &str) {
        let _ = self.record(work, Item::Step { text: text.to_owned() }, Some(text));
    }

    /// Adds an item to a running Work's timeline, with the sentence it now shows if it has one.
    fn record(&self, work: &WorkId, item: Item, says: Option<&str>) -> Result<()> {
        if let Some((seq, event)) = self.store().append(work, &item, says)? {
            self.tell(Change::Item { work: work.clone(), seq, item });
            self.tell(Change::Shell(event));
        }
        Ok(())
    }

    /// The Work is over, one way or another. False if it already was.
    fn settle(&self, work: &WorkId, state: WorkState, says: &str) -> Result<bool> {
        // What the host asked the person on it will not be answered now: whoever waits for
        // the answer hears that there is none.
        self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(work);
        let ended = self.store().settle(work, state, says)?;
        Ok(ended.map(|event| self.tell(Change::Shell(event))).is_some())
    }

    /// A person answered what a Work's agent asked, with one of the agent's choices. The first
    /// answer is the answer: a later one, from any device, is told so.
    pub(crate) fn choose(&self, work: &WorkId, request: &str, choice: &str) -> Result<()> {
        let Some((chosen, event)) = self.store().answer(work, request, choice)? else {
            bail!("That has already been answered.")
        };
        self.tell(Change::Shell(event));
        self.record(work, Item::Step { text: format!("You chose \u{201c}{}\u{201d}", chosen.name) }, None)?;
        // What the host itself asked is the host's to hear, and no business of the agent's.
        let mut raised = self.raised.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let own = raised.get(work).is_some_and(|raised| raised.request == request);
        let own = own.then(|| raised.remove(work)).flatten();
        drop(raised);
        if let Some(own) = own {
            let _ = own.answer.send(choice.to_owned());
            return Ok(());
        }
        let asked = self.live().get(work).map(|agent| agent.asks.clone());
        let heard = asked.is_some_and(|asks| {
            asks.send(Ask::Answer { request: request.to_owned(), choice: choice.to_owned() }).is_ok()
        });
        if !heard {
            // Its agent went between the asking and the answer: there is nobody to tell.
            self.settle(work, WorkState::Stopped, "The agent that asked is no longer there. Say more to go on.")?;
        }
        Ok(())
    }

    /// The person stopped a Work.
    pub(crate) fn stop(&self, work: &WorkId) -> Result<()> {
        if !self.settle(work, WorkState::Stopped, "Stopped by you.")? {
            bail!("That Work is not running.")
        }
        if let Some(agent) = self.live().get(work) {
            let _ = agent.asks.send(Ask::Stop);
        }
        Ok(())
    }
}
