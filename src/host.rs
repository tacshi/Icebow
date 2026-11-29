//! What this device knows of its host, as signals a screen can show. The host owns the truth
//! (`docs/architecture.md`): this holds the last thing heard, and passes on what a person does.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use nsh_core::{file_dialog::OpenDialog, platform::Idiom, prelude::*, time::unix_ms};
use tern_client::{By, Client, Link, Step, Update};
use tern_link::{Given, Invitation};
use tern_proto::{
    AgentCommand, AgentOffer, AgentOption, Brought, Call, Chosen, Computer, Device, DeviceId, FolderListing,
    HandedFile, HostId, HostSettings, Opener, Permissions, Project, ProjectId, Saying, SessionId, SessionState,
    SessionSummary,
};

/// Where a host is, for the device this app is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// On this machine: the host that keeps this folder.
    Here(PathBuf),
    /// Elsewhere, over the link. `home` is the folder this device keeps for that host: its key
    /// there, and where the host was reached. `code` is a pairing code to use first.
    Elsewhere { home: PathBuf, code: Option<String> },
}

/// What this device calls itself to a host elsewhere. A computer says the name its owner gave
/// it. A phone's or a tablet's system keeps that name from an app, so it says what kind of
/// device it is: an iPad is not an iPhone. The kind is the window's, so this is called on the
/// thread that draws.
pub(crate) fn device_name() -> String {
    tern_link::machine_name().unwrap_or_else(|| {
        let tablet = || idiom() == Idiom::Pad;
        let kind = if cfg!(target_os = "ios") {
            if tablet() { "iPad" } else { "iPhone" }
        } else if cfg!(target_os = "android") {
            if tablet() { "Android tablet" } else { "Android phone" }
        } else {
            "Another computer"
        };
        kind.to_owned()
    })
}

impl Place {
    /// The folder that tells one host of this device's from another.
    pub(crate) fn home(&self) -> &PathBuf {
        match self {
            Place::Here(home) | Place::Elsewhere { home, .. } => home,
        }
    }

    /// How the connection is told to reach it.
    pub(crate) fn host(&self) -> tern_client::Host {
        match self {
            Place::Here(home) => tern_client::Host::Here(home.clone()),
            Place::Elsewhere { home, code } => {
                tern_client::Host::Linked { home: home.clone(), code: code.clone(), name: device_name() }
            }
        }
    }
}

/// Runs `session` on a thread of its own, since it waits on a host, and gives what it made back
/// on the thread that draws. `None` if the thread went without making anything.
pub(crate) async fn off_thread<T: Send + 'static>(session: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, made) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || drop(done.send(session())));
    made.await.ok()
}

/// What a person calls the folder a file was saved in: the folder's own name.
fn folder_name(file: &std::path::Path) -> String {
    file.parent()
        .and_then(|folder| folder.file_name())
        .map_or_else(|| "this device".to_owned(), |folder| folder.to_string_lossy().into_owned())
}

/// How long the host offers a pairing: it is shown no longer than that.
const OFFER_LASTS: Duration = Duration::from_secs(5 * 60);
/// How often "2 min ago" is looked at again.
const TICK: Duration = Duration::from_secs(20);
/// How long a sentence about what happened stays on screen.
const TROUBLE_SHOWS: Duration = Duration::from_secs(5);

/// What the person said to continue a session, and the words of it they pointed at, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    pub text: SharedString,
    pub about: Option<SharedString>,
    /// The other session whose agent said it, when an agent did and not the person.
    pub from: Option<SharedString>,
}

/// A result that is open: whose it is, and where the host serves it, once the host has said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub session: SessionId,
    pub address: Option<String>,
    /// Where else it can be opened on the host's own screen, and which a person chose last.
    pub openers: Vec<Opener>,
    pub opener: Option<String>,
}

/// Files of a session, open to be seen and saved: the ones it handed over, or the ones that were
/// attached to what was said in it. Whose they are, and what each one's address on the host
/// begins with, once the host has said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Files {
    pub session: SessionId,
    pub from: Option<String>,
    pub files: Vec<HandedFile>,
    /// Whether they are the ones that were attached, and not the ones handed over.
    pub attached: bool,
}

impl Files {
    /// What the host is asked for them by.
    fn asks(&self) -> Call {
        let session = self.session.clone();
        if self.attached { Call::Attached { session } } else { Call::Files { session } }
    }
}

/// What became of saving one of them on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Saved {
    Saving,
    /// Where it is now.
    At(PathBuf),
    Failed,
}

/// Where a person keeps what they save: their Downloads folder on a computer. A phone has no
/// such folder an app may write, so there it is one of the app's own.
pub(crate) fn downloads() -> PathBuf {
    // `TERN_DOWNLOADS` names another folder: what a test saves is not put among a person's own.
    if let Some(named) = std::env::var_os("TERN_DOWNLOADS") {
        return PathBuf::from(named);
    }
    let phone = cfg!(any(target_os = "ios", target_os = "android"));
    let user = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
    match (data_dir(), user) {
        (Some(own), _) if phone => own.join("Downloads"),
        (_, Some(user)) => user.join("Downloads"),
        (own, None) => own.unwrap_or_default().join("Downloads"),
    }
}

/// Another session that what is said next points at: the folder kept for its host, which tells
/// that host from the others, its id there, and its request. With them, where that host is
/// and what its computer is called, for when what is said goes to another host: that host's
/// agent is told of the session by what this device asks of the one that has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    pub home: PathBuf,
    pub session: SessionId,
    pub title: SharedString,
    pub place: Place,
    pub on: SharedString,
}

/// Files of this device as a host on the same machine is told of them: where each is.
fn where_they_are(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|file| file.to_string_lossy().into_owned()).collect()
}

/// What a screen says once the host it asked has updated its agents, from how they stood
/// `before` it asked and how they stand `now`: what went wrong, else what was brought.
fn updated(before: &[AgentOffer], now: &[AgentOffer]) -> String {
    let was = |agent: &AgentOffer| before.iter().find(|was| was.id == agent.id);
    let new_trouble =
        now.iter().find(|agent| !agent.trouble.is_empty() && was(agent).is_none_or(|was| was.trouble != agent.trouble));
    if let Some(agent) = new_trouble {
        return agent.trouble.clone();
    }
    let brought: Vec<String> = now
        .iter()
        .filter(|agent| !agent.version.is_empty() && was(agent).is_none_or(|was| was.version != agent.version))
        .map(|agent| format!("{} to {}", agent.name, agent.version))
        .collect();
    match brought.as_slice() {
        [] if now.iter().all(|agent| agent.version.is_empty()) => {
            "Tern has installed no agents here to update. Install one in Settings, under Agent.".to_owned()
        }
        [] => "The agents Tern installed are up to date.".to_owned(),
        brought => format!("Updated {}.", brought.join(" and ")),
    }
}

/// What every host a device sees shares. There is one Line however many hosts the
/// device sees, and one place where a sentence about what happened shows.
#[derive(Clone, Copy)]
pub(crate) struct Shared {
    /// What is typed in the Line.
    draft: Signal<String>,
    /// Words the open session showed that the next thing said is about.
    quote: Signal<Option<String>>,
    /// A sentence about something that happened or did not, while it shows.
    trouble: Signal<Option<SharedString>>,
    /// The files that go with what is said next, where each is on this device.
    attached: Signal<Vec<PathBuf>>,
    /// The other sessions what is said next points at.
    pointed: Signal<Vec<Pointed>>,
    /// Whether what was said is waiting on its files to reach a host elsewhere.
    sending: Signal<bool>,
    /// What is chosen among an agent's own options for the session that what is said next will
    /// start: a session that is open keeps its own, on its host.
    preferred: Signal<Vec<Chosen>>,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            draft: signal(String::new()),
            quote: signal(None),
            trouble: signal(None),
            attached: signal(Vec::new()),
            pointed: signal(Vec::new()),
            sending: signal(false),
            preferred: signal(Vec::new()),
        }
    }

    /// The files that go with what is said next.
    pub(crate) fn attached(&self) -> Vec<PathBuf> {
        self.attached.get()
    }

    /// Attaches files to what is said next. One already attached is not attached twice.
    pub(crate) fn attach(&self, files: Vec<PathBuf>) {
        self.attached.update(|attached| {
            for file in files {
                if !attached.contains(&file) {
                    attached.push(file);
                }
            }
        });
    }

    pub(crate) fn detach(&self, file: &std::path::Path) {
        self.attached.update(|attached| attached.retain(|kept| kept != file));
    }

    /// The other sessions what is said next points at.
    pub(crate) fn pointed(&self) -> Vec<Pointed> {
        self.pointed.get()
    }

    pub(crate) fn point(&self, at: Pointed) {
        self.pointed.update(|pointed| {
            if !pointed.contains(&at) {
                pointed.push(at);
            }
        });
    }

    /// Keeps only the sessions pointed at that `keeps` says to.
    pub(crate) fn keep_pointed(&self, keeps: impl Fn(&Pointed) -> bool) {
        self.pointed.update(|pointed| pointed.retain(|at| keeps(at)));
    }

    /// What is typed in the Line.
    pub(crate) fn draft(&self) -> Signal<String> {
        self.draft
    }

    /// The words the next thing said is about. The Line shows them and can drop them.
    pub(crate) fn quote(&self) -> Signal<Option<String>> {
        self.quote
    }

    /// A sentence about something that did not happen, while it shows.
    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.trouble.get()
    }
}

/// One line of what a session's agent did in a turn: something it did, as a sentence, or
/// something it said on its way, in its own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Did {
    pub text: SharedString,
    pub said: bool,
}

/// A session's latest turn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Turn {
    pub said: Option<Said>,
    /// What the agent did and said on its way, in the order it happened.
    pub steps: Vec<Did>,
}

/// One device's view of one host. `Copy`: made once by the screen that shows it, and the
/// connection ends with that screen.
#[derive(Clone, Copy)]
pub(crate) struct Host {
    link: Signal<Link>,
    sessions: Signal<Vec<SessionSummary>>,
    projects: Signal<Vec<Project>>,
    /// The projects the next new session will run in, in the order they were ticked.
    chosen: Signal<Vec<ProjectId>>,
    /// The agent the next new session will have, by its id: none for the one Settings has. A
    /// session keeps the agent it began with.
    agent: Signal<Option<String>>,
    /// Whether a folder is being added from here: the project it becomes is ticked when it arrives.
    adding: Signal<bool>,
    /// The host's folders as it last listed them, to pick one to add from a device elsewhere:
    /// `None` while a listing is asked for.
    listing: Signal<Option<FolderListing>>,
    steps: Signal<HashMap<SessionId, Vec<Step>>>,
    /// What each watched session's agent said last, in full.
    answers: Signal<HashMap<SessionId, SharedString>>,
    /// What each watched session's agent is saying now, so far, until what it said arrives
    /// whole.
    saying: Signal<HashMap<SessionId, String>>,
    open: Signal<Option<SessionId>>,
    /// Words the open session showed that the next thing said is about: the device's one Line's.
    quote: Signal<Option<String>>,
    /// The device's one place for a sentence about what happened.
    trouble: Signal<Option<SharedString>>,
    /// What goes with what is said next, which is the device's one Line's too: files, other
    /// Sessions pointed at, and whether what was said waits on its files to cross.
    attached: Signal<Vec<PathBuf>>,
    pointed: Signal<Vec<Pointed>>,
    sending: Signal<bool>,
    /// What is chosen among the agent's own options for the next new session.
    preferred: Signal<Vec<Chosen>>,
    /// The result that covers the sessions, if one is open.
    shown: Signal<Option<Shown>>,
    /// The files a session handed over, if they are open, and what became of saving each here.
    files: Signal<Option<Files>>,
    saved: Signal<HashMap<String, Saved>>,
    /// Where the host is: on this machine, or elsewhere over the link, as a phone's always is.
    place: Stored<Place>,
    elsewhere: bool,
    /// What the host says of itself and what its owner chose for it, once it has said.
    settings: Signal<Option<HostSettings>>,
    /// The agents' versions when this screen asked the host to update them, and whether the
    /// host has said since that it is at it: once it says it is done, this screen says how it
    /// went.
    updating: Signal<Option<(Vec<AgentOffer>, bool)>>,
    /// What the host's system allows the agents on it, as the host last said when asked.
    permissions: Signal<Option<Permissions>>,
    /// What the host calls itself, once it has said.
    host_name: Signal<Option<SharedString>>,
    /// The devices the host trusts, and which are connected now.
    devices: Signal<Vec<Device>>,
    /// The other computers the host can ask to do work, once it has been asked which.
    computers: Signal<Vec<Computer>>,
    /// A pairing the host offers here, still to be given to a new device.
    invited: Signal<Option<Invitation>>,
    /// The digits being typed on a device that has no host yet.
    pairing: Signal<String>,
    /// A pairing code that opened the app as a link, before the app knew whether it has a host.
    arrived: Signal<Option<String>>,
    /// Whether a pairing code has been given and its host has not answered yet.
    trying: Signal<bool>,
    now_ms: Signal<f64>,
    draft: Signal<String>,
    client: Stored<Client>,
    /// What this view of the host was made under, which lasts as long as it does. A task begun by a
    /// press would otherwise end with the view that was pressed, which is often gone at once:
    /// a row that redraws, a list that closes.
    owner: Owner,
}

/// Two views are of the same host when the folder kept for it is the same.
impl PartialEq for Host {
    fn eq(&self, other: &Self) -> bool {
        self.place().home() == other.place().home()
    }
}

impl Host {
    /// Connects to the host at `place` and keeps listening. `shared` is what it has in common
    /// with the other hosts the device sees.
    pub(crate) fn start(place: Place, shared: Shared) -> Self {
        let (heard, mut updates) = tokio::sync::mpsc::unbounded_channel();
        // The connection lives on a thread of its own; what it hears crosses to this one.
        let elsewhere = matches!(place, Place::Elsewhere { .. });
        let client = Client::connect(place.host(), move |update| {
            let _ = heard.send(update);
        });
        let host = Self {
            link: signal(Link::Connecting),
            sessions: signal(Vec::new()),
            projects: signal(Vec::new()),
            chosen: signal(Vec::new()),
            agent: signal(None),
            adding: signal(false),
            listing: signal(None),
            steps: signal(HashMap::new()),
            answers: signal(HashMap::new()),
            saying: signal(HashMap::new()),
            open: signal(None),
            quote: shared.quote,
            trouble: shared.trouble,
            attached: shared.attached,
            pointed: shared.pointed,
            sending: shared.sending,
            preferred: shared.preferred,
            shown: signal(None),
            files: signal(None),
            saved: signal(HashMap::new()),
            place: stored(place),
            elsewhere,
            settings: signal(None),
            updating: signal(None),
            permissions: signal(None),
            host_name: signal(None),
            devices: signal(Vec::new()),
            computers: signal(Vec::new()),
            invited: signal(None),
            pairing: signal(String::new()),
            arrived: signal(None),
            trying: signal(false),
            now_ms: signal(unix_ms()),
            draft: shared.draft,
            client: stored(client),
            owner: Owner::current(),
        };
        spawn(async move {
            while let Some(update) = updates.recv().await {
                host.hear(update);
            }
        });
        spawn(async move {
            loop {
                timer(TICK).await;
                host.now_ms.set(unix_ms());
            }
        });
        host
    }

    /// Where this host is.
    pub(crate) fn place(&self) -> Place {
        self.place.get()
    }

    /// Who this host is as a device of the host on this machine, if the two are
    /// computers that paired both ways: its own screen, which sees this computer's sessions.
    pub(crate) fn screen(&self) -> Option<DeviceId> {
        tern_link::screen_of(self.place().home())
    }

    /// Forgets the host this device paired with, and keeps this view of it: it is back to
    /// having no host, and says where a pairing code goes.
    pub(crate) fn unpair(&self) {
        self.client.with(|client| client.forget());
    }

    /// Ends this view for good: a host elsewhere is forgotten, and nothing more is heard.
    /// The host goes on trusting this device until its owner removes it there.
    pub(crate) fn end(&self) {
        self.client.with(|client| {
            client.forget();
            client.close();
        });
        self.forget();
    }

    /// A pairing code opened the app. A device with no host pairs with it at once. A device
    /// that has a host keeps it: a code met on a page or a poster must not move a device to a
    /// host its owner never chose, so changing hosts starts with the host removing the device.
    pub(crate) fn opened(&self, code: String) {
        match self.link.get_untracked() {
            Link::Unpaired => self.try_code(&code),
            // Opened by the link itself: whether there is a host is not known yet.
            Link::Connecting => self.arrived.set(Some(code)),
            _ if self.elsewhere => self.say("This device already has a host, and keeps it."),
            _ => self.say("That pairing code is for another device. Open it there."),
        }
    }

    /// Drops what the host said. A device with no host has nothing of one to show: not the
    /// Sessions of the host that let it go, and not the open one among them.
    fn forget(&self) {
        self.sessions.set(Vec::new());
        self.projects.set(Vec::new());
        self.chosen.set(Vec::new());
        self.steps.set(HashMap::new());
        self.answers.set(HashMap::new());
        // The Line's quote is of the open session: another host's is not this one's to drop.
        if self.open.get_untracked().is_some() {
            self.quote.set(None);
        }
        self.open.set(None);
        self.shown.set(None);
        self.files.set(None);
        self.settings.set(None);
        self.permissions.set(None);
    }

    fn hear(&self, update: Update) {
        match update {
            Update::Link(link) => {
                let back = link == Link::Connected;
                let known = link != Link::Connecting;
                let let_go = link == Link::Unpaired;
                self.link.set(link);
                if let_go {
                    self.forget();
                    // The pairing screen is next: where the system asks the person whether Tern
                    // may look on the network, it asks now, before a code is typed.
                    tern_link::ask_leave_to_look();
                }
                // However a code fared, it is no longer being tried.
                self.trying.set(false);
                // A code that opened the app waited until this was known.
                if known && let Some(code) = self.arrived.get_untracked() {
                    self.arrived.set(None);
                    self.opened(code);
                }
                // A host that is back may not have heard where the open result was asked for,
                // and one that restarted serves it somewhere new: it is asked again.
                if back && let Some(shown) = self.shown.get_untracked() {
                    self.ask(Call::Open { session: shown.session });
                }
                if back && let Some(files) = self.files.get_untracked() {
                    self.ask(files.asks());
                }
                // What was chosen for a host is asked of it each time it is back: it may have
                // been changed on another screen, or by a newer host. So are the computers it is
                // paired with, which this device may not see yet.
                if back {
                    self.ask(Call::Settings {});
                    self.ask(Call::Computers {});
                }
            }
            Update::Host(name) => self.host_name.set(Some(name.into())),
            Update::Sessions(sessions) => {
                self.now_ms.set(unix_ms());
                // A host learns what its agent lets its owner choose as the agent works: when
                // one more session has ended, what the host says of itself is asked for again.
                let ended = |sessions: &Vec<SessionSummary>| {
                    sessions
                        .iter()
                        .filter(|session| matches!(session.state, SessionState::Done | SessionState::Stopped))
                        .count()
                };
                let more = ended(&sessions) > self.sessions.with_untracked(ended);
                // What an agent was writing when its turn was stopped is not finished, and goes.
                let writing = |id: &SessionId| {
                    sessions.iter().any(|session| session.id == *id && session.state == SessionState::Running)
                };
                if self.saying.with_untracked(|all| all.keys().any(|id| !writing(id))) {
                    self.saying.update(|all| all.retain(|id, _| writing(id)));
                }
                self.sessions.set(sessions);
                if more {
                    self.ask(Call::Settings {});
                }
            }
            Update::Projects(projects) => self.heard_projects(projects),
            // What the agent was writing is now whole: a step of the session, or its last
            // message.
            Update::Steps { session, steps } => batch(|| {
                self.saying.update(|all| drop(all.remove(&session)));
                self.steps.update(|all| drop(all.insert(session, steps)));
            }),
            Update::Message { session, text, .. } => batch(|| {
                self.saying.update(|all| drop(all.remove(&session)));
                self.answers.update(|all| drop(all.insert(session, text.into())));
            }),
            Update::Saying { session, text } => self.saying.update(|all| drop(all.insert(session, text))),
            // What this device asked for opens by itself.
            Update::Started(session) => self.open.set(Some(session)),
            // Which turn it began is for an agent's errands: the session shows its turns itself.
            Update::Sent { .. } => {}
            Update::Folders(listing) => self.listing.set(Some(listing)),
            // The host says where the result this device opened is served.
            Update::Opened { session, url, openers, opener } => {
                let heard = Shown { session, address: Some(url), openers, opener };
                // Said again and unchanged, it is left alone: its page would load again.
                let news = |shown: &Option<Shown>| {
                    shown.as_ref().is_some_and(|shown| shown.session == heard.session && *shown != heard)
                };
                if self.shown.with_untracked(news) {
                    self.shown.set(Some(heard));
                }
            }
            Update::Devices(devices) => {
                // A code is for one device: once another device is there, it has been used.
                if devices.len() > self.devices.with_untracked(Vec::len) {
                    self.invited.set(None);
                }
                // Another device or computer paired with the host, or left it: it may be paired
                // with another computer now.
                let ids = |devices: &Vec<tern_proto::Device>| {
                    devices.iter().map(|device| device.id.clone()).collect::<Vec<_>>()
                };
                if self.devices.with_untracked(ids) != ids(&devices) {
                    self.ask(Call::Computers {});
                }
                self.devices.set(devices);
            }
            Update::Invited(offered) => self.offered(offered),
            // The host's settings follow, and say the same.
            Update::Relays(_) => {}
            Update::Settings(settings) => {
                self.heard_updating(&settings);
                self.settings.set(Some(*settings));
            }
            // Asked again while a screen shows them, and mostly the same: only a change is shown.
            Update::Permissions(stand) => {
                if self.permissions.with_untracked(|now| now.as_ref() != Some(&stand)) {
                    self.permissions.set(Some(stand));
                }
            }
            // Asked only by whoever pairs two computers, on a connection of its own.
            Update::Reach { .. } | Update::Joined { .. } => {}
            Update::Computers(computers) => self.computers.set(computers),
            // The host says which files, and where it serves them, for the files this device
            // has open.
            Update::Files { session, from, files } => {
                self.heard_files(Files { session, from: Some(from), files, attached: false })
            }
            Update::Attached { session, from, files } => {
                self.heard_files(Files { session, from: Some(from), files, attached: true });
            }
            Update::Refused(why) => {
                self.trying.set(false);
                // A result the host would not serve has nothing to show.
                if self.shown.with_untracked(|shown| shown.as_ref().is_some_and(|shown| shown.address.is_none())) {
                    self.shown.set(None);
                }
                if self.files.with_untracked(|files| files.as_ref().is_some_and(|files| files.from.is_none())) {
                    self.files.set(None);
                }
                self.say(why);
            }
        }
    }

    /// The host said which files, and where it serves them: taken if those are the files
    /// this device has open.
    fn heard_files(&self, heard: Files) {
        let open = |open: &Option<Files>| {
            open.as_ref().is_some_and(|open| open.session == heard.session && open.attached == heard.attached)
        };
        if self.files.with_untracked(open) {
            self.files.set(Some(heard));
        }
    }

    fn heard_projects(&self, projects: Vec<Project>) {
        // A folder added from here is what the person means to work in next.
        if self.adding.get_untracked() {
            let known = self.projects.get_untracked();
            let new = projects.iter().find(|project| !known.iter().any(|known| known.id == project.id));
            if let Some(new) = new {
                self.chosen.update(|chosen| chosen.push(new.id.clone()));
                self.adding.set(false);
            }
        }
        // A project that is gone cannot be worked in.
        self.chosen.update(|chosen| chosen.retain(|id| projects.iter().any(|project| project.id == *id)));
        self.projects.set(projects);
    }

    /// Runs `task` for as long as this view of the host lasts, whatever becomes of the screen that asked.
    fn task(&self, task: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| drop(spawn(task)));
    }

    /// Asks the host for something. False if it is not there to hear.
    fn ask(&self, call: Call) -> bool {
        self.client.with(|client| client.ask(call))
    }

    /// Shows a sentence about something that happened or did not, for a while.
    pub(crate) fn say(&self, trouble: impl Into<SharedString>) {
        let trouble = trouble.into();
        self.trouble.set(Some(trouble.clone()));
        let shown = self.trouble;
        self.task(async move {
            timer(TROUBLE_SHOWS).await;
            // A later sentence has its own time.
            if shown.with_untracked(|now| now.as_ref() == Some(&trouble)) {
                shown.set(None);
            }
        });
    }

    pub(crate) fn link(&self) -> Link {
        self.link.get()
    }

    /// Whether the host can hear this device now.
    pub(crate) fn connected(&self) -> bool {
        self.link.with(|link| *link == Link::Connected)
    }

    /// Whether this device has a host, reachable just now or not. A device that has not paired
    /// has none.
    pub(crate) fn has_host(&self) -> bool {
        self.link.with(|link| *link != Link::Unpaired)
    }

    /// Whether what is typed can be sent: there is a host, and the open session, if any, has ended.
    /// A session that is going takes nothing more until it ends or is stopped.
    pub(crate) fn can_send(&self) -> bool {
        // What was said last is still on its way while its files cross. What is said to a session
        // that is going waits there for its turn to end.
        self.connected() && !self.sending.get()
    }

    /// The host's sessions, newest activity first.
    pub(crate) fn sessions(&self) -> Vec<SessionSummary> {
        self.sessions.get()
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.sessions.with(|sessions| !sessions.is_empty())
    }

    /// The latest turn of `session`, as far as this device has heard: what the person said to
    /// continue it, if they did, and what the agent has done since. Empty until the session has
    /// been opened here. Earlier turns are the host's to keep.
    pub(crate) fn turn(&self, session: &SessionId) -> Turn {
        self.steps.with(|all| {
            let steps = all.get(session).map(Vec::as_slice).unwrap_or_default();
            let from = steps.iter().rposition(|step| step.by == By::Person);
            let said = from.map(|at| Said {
                text: steps[at].text.clone().into(),
                about: steps[at].about.clone().map(Into::into),
                from: steps[at].from.clone().map(Into::into),
            });
            let did = |step: &Step| Did { text: step.text.clone().into(), said: step.by == By::AgentSaid };
            let mut steps: Vec<Did> = steps[from.map_or(0, |at| at + 1)..].iter().map(did).collect();
            // What the agent is writing now stands last, in its own words, as it grows.
            if let Some(writing) = self.saying.with(|all| all.get(session).cloned()) {
                steps.push(Did { text: writing.into(), said: true });
            }
            Turn { said, steps }
        })
    }

    /// What `session`'s agent said when it last finished, in full, if this device has heard it.
    pub(crate) fn answer(&self, session: &SessionId) -> Option<SharedString> {
        self.answers.with(|all| all.get(session).cloned())
    }

    /// The session that is open: the one the Line continues.
    pub(crate) fn open_session(&self) -> Option<SessionSummary> {
        let open = self.open.get()?;
        self.sessions.with(|sessions| sessions.iter().find(|session| session.id == open).cloned())
    }

    /// Closes the open session: the list is back where one column had the session in its place, and
    /// what is said next starts a new one.
    pub(crate) fn close_session(&self) {
        self.shown.set(None);
        self.files.set(None);
        self.leave();
    }

    /// What the host says of itself and what its owner chose for it, once it has said.
    pub(crate) fn settings(&self) -> Option<HostSettings> {
        self.settings.get()
    }

    /// Asks the host again what was chosen for it: some of it the host learns as it works
    /// (what its agent lets its owner choose), so a screen that shows it asks when it opens.
    pub(crate) fn look_settings(&self) {
        self.ask(Call::Settings {});
    }

    /// Changes one thing chosen for the host: its own screen's to do.
    pub(crate) fn set(&self, key: &str, value: &str) {
        if !self.ask(Call::Set { key: key.to_owned(), value: value.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// What the host's system allows the agents on it, as the host last said.
    pub(crate) fn permissions(&self) -> Option<Permissions> {
        self.permissions.get()
    }

    /// Asks the host what its system allows its agents now. That changes in the system's own
    /// settings, where the host hears nothing of it: a screen that shows it asks again while it
    /// does.
    pub(crate) fn look_permissions(&self) {
        self.ask(Call::Permissions {});
    }

    /// Asks the host's system for one of those, by its id, on the host's own screen: its own
    /// screen's to do.
    pub(crate) fn allow(&self, permission: &str) {
        if !self.ask(Call::Allow { permission: permission.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Asks the host to find out which of the agents it installed have newer versions and to
    /// bring those: its own screen's to do. Once it is done, this screen says how that went.
    pub(crate) fn update_agents(&self) {
        let before = self.settings.with_untracked(|settings| settings.as_ref().map(|settings| settings.agents.clone()));
        if self.ask(Call::UpdateAgents {}) {
            self.updating.set(Some((before.unwrap_or_default(), false)));
        } else {
            self.say("The host did not hear that.");
        }
    }

    /// Hears how the host's updating of its agents stands, and once it has been at it and is
    /// done, says how that went.
    fn heard_updating(&self, settings: &HostSettings) {
        let Some((before, seen)) = self.updating.get_untracked() else { return };
        let busy = settings.updating || settings.agents.iter().any(|agent| agent.installing);
        if busy {
            self.updating.set(Some((before, true)));
        } else if seen {
            self.updating.set(None);
            self.say(updated(&before, &settings.agents));
        }
    }

    /// Installs the host's own copy of an agent it knows, by its id, or updates the copy: its
    /// own screen's to do. The host says the settings again once it is done.
    pub(crate) fn install(&self, agent: &str) {
        if !self.ask(Call::InstallAgent { agent: agent.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Opens files of a session over the sessions, the ones it handed over or the ones that were
    /// `attached` in it: the host is asked which they are and where it serves them.
    pub(crate) fn open_files(&self, session: &SessionId, attached: bool) {
        let open = Files { session: session.clone(), from: None, files: Vec::new(), attached };
        let asks = open.asks();
        self.files.set(Some(open));
        if !self.ask(asks) {
            self.files.set(None);
            self.say("The host did not hear that.");
        }
    }

    /// The files that are open, if any are.
    pub(crate) fn files(&self) -> Option<Files> {
        self.files.get()
    }

    pub(crate) fn close_files(&self) {
        self.files.set(None);
    }

    /// What became of saving the file called `name` here, if that was asked.
    pub(crate) fn saved(&self, name: &str) -> Option<Saved> {
        self.saved.with(|saved| saved.get(name).cloned())
    }

    /// Saves one of the open files on this device, where its owner keeps downloads. A file of
    /// that name already there is left alone: this one is saved beside it.
    pub(crate) fn save(&self, name: &str) {
        let Some(from) = self.files.with_untracked(|files| files.as_ref().and_then(|files| files.from.clone())) else {
            return;
        };
        let (host, name) = (*self, name.to_owned());
        self.saved.update(|saved| drop(saved.insert(name.clone(), Saved::Saving)));
        self.task(async move {
            let (asked, called) = (from, name.clone());
            let fetched = off_thread(move || tern_client::save(&asked, &called, &downloads())).await;
            // An attached file is asked for with its folder before its name: only the name is said.
            let called = name.rsplit('/').next().unwrap_or(&name).to_owned();
            let (now, says) = match fetched {
                Some(Ok(place)) => {
                    let says = format!("Saved {called} to {}.", folder_name(&place));
                    // A phone has no folder of downloads to look in: the system offers where
                    // the file goes from here.
                    if cfg!(any(target_os = "ios", target_os = "android")) {
                        drop(share(nsh_core::share::ShareRequest::new().file(&place)));
                    }
                    (Saved::At(place), says)
                }
                Some(Err(why)) => (Saved::Failed, why),
                None => (Saved::Failed, format!("{called} could not be saved.")),
            };
            host.saved.update(|saved| drop(saved.insert(name, now)));
            host.say(says);
        });
    }

    /// Shows a saved file where it is, in the system's file manager. A phone has none: there
    /// the system offers again where the file goes.
    pub(crate) fn show_saved(&self, name: &str) {
        let Some(Saved::At(place)) = self.saved(name) else { return };
        if cfg!(any(target_os = "ios", target_os = "android")) {
            drop(share(nsh_core::share::ShareRequest::new().file(place)));
        } else {
            drop(reveal_path(place));
        }
    }

    /// Opens a session's Changes over the sessions: the host is asked where it serves them.
    pub(crate) fn open_changes(&self, session: &SessionId) {
        self.shown.set(Some(Shown { session: session.clone(), address: None, openers: Vec::new(), opener: None }));
        if !self.ask(Call::Open { session: session.clone() }) {
            self.shown.set(None);
            self.say("The host did not hear that.");
        }
    }

    /// The result that is open, if one is.
    pub(crate) fn shown(&self) -> Option<Shown> {
        self.shown.get()
    }

    /// Opens the result that is open somewhere else: `opener` is one the host offered. The
    /// browser is this device's to open, with the address it has; an editor is the host's to
    /// start. Either way the host remembers the choice.
    pub(crate) fn open_in(&self, opener: &str) {
        let Some(shown) = self.shown.get_untracked() else { return };
        if opener == "browser"
            && let Some(address) = shown.address
        {
            drop(open_url(address));
        }
        self.shown.update(|shown| {
            if let Some(shown) = shown {
                shown.opener = Some(opener.to_owned());
            }
        });
        if !self.ask(Call::OpenIn { session: shown.session, opener: opener.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Whether the host is elsewhere, not on this machine.
    pub(crate) fn elsewhere(&self) -> bool {
        self.elsewhere
    }

    /// What this device's host calls itself, while the device has a host and has heard.
    pub(crate) fn host_name(&self) -> Option<SharedString> {
        self.host_name.get().filter(|_| self.has_host())
    }

    /// The devices the host trusts, in the order they paired.
    pub(crate) fn devices(&self) -> Vec<Device> {
        self.devices.get()
    }

    /// Who this host is on the link, if it is elsewhere and paired.
    pub(crate) fn host_id(&self) -> Option<HostId> {
        tern_link::host_of(self.place().home())
    }

    /// Asks the host which other computers its agents can ask to do work, and which of them
    /// they may ask with no word to the person first: Settings shows it.
    pub(crate) fn look_computers(&self) {
        self.ask(Call::Computers {});
    }

    /// The other computers the host is paired with, as far as this device has heard.
    pub(crate) fn computers(&self) -> Vec<Computer> {
        self.computers.get()
    }

    /// Whether the host's agents may ask `computer` with no word to the person first, as far
    /// as this device has heard.
    pub(crate) fn unasked(&self, computer: &HostId) -> bool {
        self.computers.with(|all| all.iter().any(|known| known.id == *computer && known.unasked))
    }

    /// Has the host's agents ask the person again before they ask `computer`.
    pub(crate) fn ask_first(&self, computer: &HostId) {
        if !self.ask(Call::Unasked { host: computer.clone(), unasked: false }) {
            self.say("The host did not hear that.");
        }
    }

    /// Asks the host for a pairing code, to give a new device.
    pub(crate) fn invite(&self) {
        if !self.ask(Call::Invite {}) {
            self.say("The host did not hear that.");
        }
    }

    /// The host offers a pairing: shown until a new device uses it, or for the five minutes it
    /// works. Then it is gone from here too.
    fn offered(&self, offered: Invitation) {
        self.invited.set(Some(offered.clone()));
        let invited = self.invited;
        spawn(async move {
            timer(OFFER_LASTS).await;
            if invited.get_untracked().as_ref() == Some(&offered) {
                invited.set(None);
            }
        });
    }

    /// The pairing offered here and not yet used, if there is one.
    pub(crate) fn invited(&self) -> Option<Invitation> {
        self.invited.get()
    }

    /// Puts the long code where it can be pasted on a computer somewhere else.
    pub(crate) fn copy_long(&self, long: &tern_link::Ticket) {
        drop(set_clipboard(long.to_text()));
        self.say("Copied. Paste it into Tern on the other computer. It works once, for five minutes.");
    }

    /// Gives a device the name its owner knows it by.
    pub(crate) fn name_device(&self, device: &DeviceId, name: String) {
        if !self.ask(Call::NameDevice { device: device.clone(), name }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn remove_device(&self, device: &DeviceId) {
        if !self.ask(Call::RemoveDevice { device: device.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    /// The digits being typed on this device, which has no host yet.
    pub(crate) fn pairing(&self) -> Signal<String> {
        self.pairing
    }

    /// Uses the digits that were typed: the host showing them is looked for at once.
    pub(crate) fn pair(&self) {
        let code = self.pairing.get_untracked();
        if code.trim().is_empty() || self.trying.get_untracked() {
            return;
        }
        self.try_code(&code);
        self.pairing.set(String::new());
    }

    /// This device was handed `text` whole: its camera read it, or it was pasted. A pairing
    /// code is used as digits that were typed are: its host is tried at once. Whether it was
    /// one: a camera reads other codes too, and those are passed over without a word.
    pub(crate) fn given(&self, text: &str) -> bool {
        let pairs = Given::parse(text).is_ok();
        if pairs {
            self.try_code(text);
        }
        pairs
    }

    /// How pairing with this host stands, once that is known: paired and heard, or
    /// not paired, which is so when a code came to nothing or the host let this device go.
    pub(crate) fn paired(&self) -> Option<bool> {
        match self.link.get_untracked() {
            Link::Connected => Some(true),
            Link::Unpaired if !self.trying.get_untracked() => Some(false),
            _ => None,
        }
    }

    /// What the host called itself when last heard, whether or not it is paired still.
    pub(crate) fn host_name_kept(&self) -> Option<SharedString> {
        self.host_name.get_untracked()
    }

    /// Whether a code was given and its host has not answered yet: a second or two.
    pub(crate) fn pairing_now(&self) -> bool {
        self.trying.get()
    }

    /// Gives the connection a pairing code. Its next try at a host uses it.
    pub(crate) fn try_code(&self, code: &str) {
        self.client.with(|client| client.pair(code));
        self.trying.set(true);
    }

    /// Back to the sessions.
    pub(crate) fn close_result(&self) {
        self.shown.set(None);
    }

    /// The host's projects, each with whether the next new session will run in it.
    pub(crate) fn projects(&self) -> Vec<(Project, bool)> {
        let chosen = self.chosen.get();
        self.projects.with(|all| all.iter().map(|project| (project.clone(), chosen.contains(&project.id))).collect())
    }

    /// The names of the projects the next new session will run in, in the order they were ticked.
    pub(crate) fn chosen_names(&self) -> Vec<SharedString> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let name = |id: &ProjectId| {
                all.iter().find(|project| project.id == *id).map(|project| project.name.clone().into())
            };
            chosen.iter().filter_map(name).collect()
        })
    }

    /// The projects worked in last, the most lately first, and after them those not worked in
    /// yet, the newest first: at most `most` of them.
    pub(crate) fn recent_projects(&self, most: usize) -> Vec<Project> {
        let sessions = self.sessions.get();
        let last = |project: &Project| {
            sessions
                .iter()
                .filter(|session| session.projects.contains(&project.name))
                .map(|session| session.updated_ms)
                .max()
        };
        let mut all: Vec<(Option<u64>, usize, Project)> =
            self.projects.with(|all| all.iter().cloned().enumerate().map(|(at, p)| (last(&p), at, p)).collect());
        all.sort_by_key(|(last, at, _)| std::cmp::Reverse((*last, *at)));
        all.into_iter().take(most).map(|(_, _, project)| project).collect()
    }

    /// Has the next new session run in `project`, and in it alone.
    pub(crate) fn work_in(&self, project: &ProjectId) {
        self.chosen.set(vec![project.clone()]);
    }

    /// Ticks or unticks a project for the next new session.
    pub(crate) fn toggle_project(&self, project: &ProjectId) {
        self.chosen.update(|chosen| match chosen.iter().position(|id| id == project) {
            Some(at) => drop(chosen.remove(at)),
            None => chosen.push(project.clone()),
        });
    }

    /// Asks the person for a folder on this computer and has the host add it as a project.
    pub(crate) fn add_project(&self) {
        let host = *self;
        self.task(async move {
            let dialog = OpenDialog::folders().title("Add a folder to Tern").button_label("Add");
            match pick_paths(dialog).await {
                Ok(Some(folders)) => {
                    for folder in folders {
                        host.add_folder(folder.to_string_lossy().into_owned());
                    }
                }
                Ok(None) => {}
                Err(why) => host.say(format!("The folder picker could not open: {why}")),
            }
        });
    }

    /// The host's folders as it last listed them, or `None` while a listing is asked for.
    pub(crate) fn listing(&self) -> Option<FolderListing> {
        self.listing.get()
    }

    /// Asks the host for the folders in `path`, one of its own, or with none for the places to
    /// begin from: how a device elsewhere finds one of its folders to add.
    pub(crate) fn browse(&self, path: Option<String>) {
        self.listing.set(None);
        if !self.ask(Call::Folders { path }) {
            self.say("The host did not hear that.");
        }
    }

    /// Has the host add its folder at `path` as a project, which is ticked when it arrives.
    pub(crate) fn add_folder(&self, path: String) {
        self.adding.set(true);
        if !self.ask(Call::AddProject { path }) {
            self.say("The host did not hear that.");
        }
    }

    /// Has the host forget a project. Its folder is left as it is.
    pub(crate) fn remove_project(&self, project: &ProjectId) {
        if !self.ask(Call::RemoveProject { project: project.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn is_open(&self, session: &SessionId) -> bool {
        self.open.with(|open| open.as_ref() == Some(session))
    }

    /// One of the host's sessions, as last heard.
    pub(crate) fn session(&self, session: &SessionId) -> Option<SessionSummary> {
        self.sessions.with(|sessions| sessions.iter().find(|known| known.id == *session).cloned())
    }

    /// Leaves the open session. One that has ended is then settled: looked at, and left.
    fn leave(&self) {
        let Some(open) = self.open.get_untracked() else { return };
        let ended = self.sessions.with_untracked(|sessions| {
            sessions.iter().any(|session| {
                session.id == open
                    && !session.settled
                    && matches!(session.state, SessionState::Done | SessionState::Stopped)
            })
        });
        if ended {
            self.ask(Call::Settle { session: open });
        }
        self.quote.set(None);
        self.open.set(None);
    }

    /// Opens `session` and follows its steps, or closes it if it is the open one.
    pub(crate) fn toggle(&self, session: &SessionId) {
        let was_open = self.open.with_untracked(|open| open.as_ref() == Some(session));
        self.leave();
        if !was_open {
            self.ask(Call::Watch { session: session.clone(), cursor: None });
            self.open.set(Some(session.clone()));
        }
    }

    /// The person selected `words` in `session` and asked about them: they wait in the Line for
    /// the question.
    pub(crate) fn ask_about(&self, session: &SessionId, words: SharedString) {
        if !self.is_open(session) {
            self.toggle(session);
        }
        self.quote.set(Some(words.to_string()));
    }

    /// What the open session's agent predicts will be said next, while that is worth offering: the
    /// Session has finished, and nothing in it is being asked about.
    pub(crate) fn prediction(&self) -> Option<SharedString> {
        if self.quote.with(Option::is_some) {
            return None;
        }
        let open = self.open_session()?;
        (open.state == SessionState::Done).then_some(open.next).flatten().map(Into::into)
    }

    /// The person sent `text`. With a session open it continues that session; with none, the host
    /// starts one in the projects ticked.
    /// What was attached goes with it, and so does each session that was pointed at. A host
    /// elsewhere is sent the files first, and a session of another host is asked of that host
    /// first: both take a moment, and until they are done the Line takes nothing more.
    pub(crate) fn send(&self, text: String) {
        let (open, chosen) = (self.open.get_untracked(), self.chosen.get_untracked());
        let projects = if open.is_some() { Vec::new() } else { chosen };
        let about = self.quote.get_untracked();
        let (files, pointed) = (self.attached.get_untracked(), self.pointed.get_untracked());
        let home = self.place().home().clone();
        // A session of this host is pointed at by its id. One of another host is told by what
        // that host says of it, carried here by this device.
        let (here, there): (Vec<&Pointed>, Vec<&Pointed>) = pointed.iter().partition(|at| at.home == home);
        let mentions: Vec<SessionId> = here.into_iter().map(|at| at.session.clone()).collect();
        let there: Vec<(tern_client::Host, SessionId, String)> =
            there.into_iter().map(|at| (at.place.host(), at.session.clone(), at.on.to_string())).collect();
        // What was chosen for a new session starts with it, and is then the session's own.
        let preferred = if open.is_none() { self.preferred.get_untracked() } else { Vec::new() };
        self.quote.set(None);
        self.attached.set(Vec::new());
        self.pointed.set(Vec::new());
        self.preferred.set(Vec::new());
        let host = *self;
        // What could not be sent goes back in the Line as it was.
        let back = {
            let (text, files, preferred) = (text.clone(), files.clone(), preferred.clone());
            move |why: SharedString| {
                host.draft.set(text);
                host.attached.set(files);
                host.pointed.set(pointed);
                host.preferred.set(preferred);
                host.say(why);
            }
        };
        // A new session goes to the agent chosen for it; one that goes on keeps its own.
        let agent = if open.is_none() { self.agent.get_untracked() } else { None };
        let said = move |files: Vec<String>, brought: Vec<Brought>| {
            Call::Send(Saying {
                text,
                projects,
                session: open,
                about,
                files,
                mentions,
                brought,
                chosen: preferred,
                agent,
                ..Saying::default()
            })
        };
        // On this machine the host reads the files where they are.
        let crosses = self.elsewhere && !files.is_empty();
        if !crosses && there.is_empty() {
            if !self.ask(said(where_they_are(&files), Vec::new())) {
                back("The host did not hear that. It is still in the line.".into());
            }
            return;
        }
        let address = self.place().host();
        self.sending.set(true);
        if crosses {
            self.say(if files.len() == 1 { "Sending the file\u{2026}" } else { "Sending the files\u{2026}" });
        }
        self.task(async move {
            let fetched = off_thread(move || {
                let files = if crosses { tern_client::attach(&address, &files)? } else { where_they_are(&files) };
                let told = |(other, session, on): &(tern_client::Host, SessionId, String)| {
                    let (title, text) = tern_client::describe(other, session)?;
                    Ok(Brought { title, on: on.clone(), text })
                };
                let brought = there.iter().map(told).collect::<Result<Vec<_>, String>>()?;
                Ok::<_, String>((files, brought))
            })
            .await;
            host.sending.set(false);
            match fetched {
                Some(Ok((files, brought))) => {
                    if !host.ask(said(files, brought)) {
                        back("The host did not hear that. It is still in the line.".into());
                    }
                }
                Some(Err(why)) => back(why.into()),
                None => back("That could not be sent.".into()),
            }
        });
    }

    /// What is chosen among the agent's own options for the session the Line speaks of: the open
    /// Session's own, as its host has them, or with none open what the next new session will start
    /// with.
    /// The agents installed on the host, in the order it prefers them, as it last said.
    pub(crate) fn agents(&self) -> Vec<AgentOffer> {
        let all = self.settings().map(|settings| settings.agents).unwrap_or_default();
        all.into_iter().filter(|agent| agent.found).collect()
    }

    /// The agent the next new session will have, by its id, where one other than Settings' was
    /// chosen for it.
    pub(crate) fn next_agent(&self) -> Option<String> {
        self.agent.get()
    }

    /// Chooses the agent the next new session will have, or with none the one Settings has.
    /// What was chosen among another agent's options does not go with it.
    pub(crate) fn choose_agent(&self, agent: Option<String>) {
        if self.agent.get_untracked() != agent {
            self.preferred.set(Vec::new());
            self.agent.set(agent);
        }
    }

    /// The agent that takes what is said next, as the host says it, where that is not the one
    /// that takes the turns for every session: the open session's own, or the one chosen for the
    /// next. `None` for the one Settings has, whose options the settings carry themselves.
    fn taker(&self) -> Option<AgentOffer> {
        let settings = self.settings()?;
        let usual = settings.taking;
        let mut agents = settings.agents.into_iter().filter(|agent| Some(&agent.name) != usual.as_ref());
        match self.open_session() {
            Some(open) => agents.find(|agent| agent.name == open.agent),
            None => self.agent.get().and_then(|chosen| agents.find(|agent| agent.id == chosen)),
        }
    }

    /// What the agent that takes what is said next lets its owner choose, as the host last heard.
    pub(crate) fn agent_options(&self) -> Vec<AgentOption> {
        match self.taker() {
            Some(taker) => taker.options,
            None => self.settings().map(|settings| settings.options).unwrap_or_default(),
        }
    }

    /// The commands that agent takes after a "/", as the host last heard.
    pub(crate) fn agent_commands(&self) -> Vec<AgentCommand> {
        match self.taker() {
            Some(taker) => taker.commands,
            None => self.settings().map(|settings| settings.commands).unwrap_or_default(),
        }
    }

    pub(crate) fn preferred(&self) -> Vec<Chosen> {
        match self.open_session() {
            Some(open) => open.chosen,
            None => self.preferred.get(),
        }
    }

    /// Chooses one of the agent's own options for that session alone: `value` is one the agent
    /// offers, or empty to go back to what was chosen for every session in Settings.
    pub(crate) fn prefer(&self, option: &str, value: &str) {
        if let Some(session) = self.open.get_untracked() {
            let asks = Call::Prefer { session, option: option.to_owned(), value: value.to_owned() };
            if !self.ask(asks) {
                self.say("The host did not hear that.");
            }
            return;
        }
        self.preferred.update(|preferred| {
            preferred.retain(|kept| kept.id != option);
            if !value.is_empty() {
                preferred.push(Chosen { id: option.to_owned(), value: value.to_owned() });
            }
        });
    }

    /// The person answered what `session`'s agent asked to be allowed, with one of its choices. If
    /// another device answered first, the host says so.
    pub(crate) fn choose(&self, session: &SessionId, request: &str, choice: &str) {
        if !self.ask(Call::Choose { session: session.clone(), request: request.to_owned(), choice: choice.to_owned() })
        {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn stop(&self, session: &SessionId) {
        if !self.ask(Call::Stop { session: session.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Settles a session that is done, as looking at it and leaving does, from the list.
    pub(crate) fn settle(&self, session: &SessionId) {
        if !self.ask(Call::Settle { session: session.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Puts an ended session away, out of the list on every device, or brings it back.
    pub(crate) fn archive(&self, session: &SessionId, archived: bool) {
        if !self.ask(Call::Archive { session: session.clone(), archived }) {
            self.say("The host did not hear that.");
        }
    }

    /// Takes back something said to a session that waits to be sent, by its id.
    pub(crate) fn withdraw(&self, session: &SessionId, held: &str) {
        if !self.ask(Call::Withdraw { session: session.clone(), held: held.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Sends the first thing that waits to be sent to a session that was stopped.
    pub(crate) fn release(&self, session: &SessionId) {
        if !self.ask(Call::Release { session: session.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    /// The time, as often as the screen needs it.
    pub(crate) fn now_ms(&self) -> f64 {
        self.now_ms.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, version: &str) -> AgentOffer {
        AgentOffer {
            id: name.to_lowercase(),
            name: name.to_owned(),
            version: version.to_owned(),
            ..AgentOffer::default()
        }
    }

    #[test]
    fn once_the_host_has_updated_its_agents_the_screen_says_what_it_brought_or_what_went_wrong() {
        let before = [agent("Claude", "0.113.0"), agent("Codex", "2.12.1")];
        assert_eq!(updated(&before, &before), "The agents Tern installed are up to date.");
        let now = [agent("Claude", "0.114.0"), agent("Codex", "2.13.0")];
        assert_eq!(updated(&before, &now), "Updated Claude to 0.114.0 and Codex to 2.13.0.");
        let failed = [AgentOffer { trouble: "Tern could not download Claude.".into(), ..agent("Claude", "0.113.0") }];
        assert_eq!(updated(&before, &failed), "Tern could not download Claude.");
        // Trouble it had before it was asked is not news.
        assert_eq!(updated(&failed, &failed), "The agents Tern installed are up to date.");
        let none = [agent("Claude", ""), agent("Codex", "")];
        assert!(updated(&none, &none).starts_with("Tern has installed no agents here"));
    }
}
