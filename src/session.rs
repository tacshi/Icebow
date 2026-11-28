//! What this device knows of its host, as signals a screen can show. The host owns the truth
//! (`docs/architecture.md`): this holds the last thing heard, and passes on what a person does.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use mayfly_client::{By, Client, Link, Step, Update};
use mayfly_proto::{
    Call, Computer, Device, DeviceId, HandedFile, HostId, HostSettings, Opener, Project, ProjectId, WorkId, WorkState,
    WorkSummary,
};
use nsh_core::{file_dialog::OpenDialog, prelude::*, time::unix_ms};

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
/// it. A phone's system keeps that name from an app, so a phone says what kind of phone it is.
pub(crate) fn device_name() -> String {
    mayfly_link::machine_name().unwrap_or_else(|| {
        let kind = if cfg!(target_os = "ios") {
            "iPhone"
        } else if cfg!(target_os = "android") {
            "Android phone"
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
    fn host(&self) -> mayfly_client::Host {
        match self {
            Place::Here(home) => mayfly_client::Host::Here(home.clone()),
            Place::Elsewhere { home, code } => {
                mayfly_client::Host::Linked { home: home.clone(), code: code.clone(), name: device_name() }
            }
        }
    }
}

/// Runs `work` on a thread of its own, since it waits on a host, and gives what it made back
/// on the thread that draws. `None` if the thread went without making anything.
pub(crate) async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, made) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || drop(done.send(work())));
    made.await.ok()
}

/// What a person calls the folder a file was saved in: the folder's own name.
fn folder_name(file: &std::path::Path) -> String {
    file.parent()
        .and_then(|folder| folder.file_name())
        .map_or_else(|| "this device".to_owned(), |folder| folder.to_string_lossy().into_owned())
}

/// How often "2 min ago" is looked at again.
const TICK: Duration = Duration::from_secs(20);
/// How long a sentence about what happened stays on screen.
const TROUBLE_SHOWS: Duration = Duration::from_secs(5);

/// What the person said to continue a Work, and the words of it they pointed at, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    pub text: SharedString,
    pub about: Option<SharedString>,
}

/// A result that is open: whose it is, and where the host serves it, once the host has said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub work: WorkId,
    pub address: Option<String>,
    /// Where else it can be opened on the host's own screen, and which a person chose last.
    pub openers: Vec<Opener>,
    pub opener: Option<String>,
}

/// The files a Work handed over, open to be saved: whose they are, and what each one's address
/// on the host begins with, once the host has said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Files {
    pub work: WorkId,
    pub from: Option<String>,
    pub files: Vec<HandedFile>,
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
    // `MAYFLY_DOWNLOADS` names another folder: what a test saves is not put among a person's own.
    if let Some(named) = std::env::var_os("MAYFLY_DOWNLOADS") {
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

/// Another Work that what is said next points at: the folder kept for its host, which tells
/// that host from the others, its id there, and its request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    pub home: PathBuf,
    pub work: WorkId,
    pub title: SharedString,
}

/// What every host's session on a device shares. There is one Line however many hosts the
/// device sees, and one place where a sentence about what happened shows.
#[derive(Clone, Copy)]
pub(crate) struct Shared {
    /// What is typed in the Line.
    draft: Signal<String>,
    /// Words the open Work showed that the next thing said is about.
    quote: Signal<Option<String>>,
    /// A sentence about something that happened or did not, while it shows.
    trouble: Signal<Option<SharedString>>,
    /// The files that go with what is said next, where each is on this device.
    attached: Signal<Vec<PathBuf>>,
    /// The other Works what is said next points at.
    pointed: Signal<Vec<Pointed>>,
    /// Whether what was said is waiting on its files to reach a host elsewhere.
    sending: Signal<bool>,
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

    /// The other Works what is said next points at.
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

    /// Keeps only the Works pointed at that `keeps` says to.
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

/// A Work's latest turn.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Turn {
    pub said: Option<Said>,
    /// What the agent did, a sentence a step.
    pub steps: Vec<SharedString>,
}

/// One device's view of one host. `Copy`: made once by the screen that shows it, and the
/// connection ends with that screen.
#[derive(Clone, Copy)]
pub(crate) struct Session {
    link: Signal<Link>,
    works: Signal<Vec<WorkSummary>>,
    projects: Signal<Vec<Project>>,
    /// The projects the next new Work will run in, in the order they were ticked.
    chosen: Signal<Vec<ProjectId>>,
    /// Whether a folder is being added from here: the project it becomes is ticked when it arrives.
    adding: Signal<bool>,
    steps: Signal<HashMap<WorkId, Vec<Step>>>,
    /// What each watched Work's agent said last, in full.
    answers: Signal<HashMap<WorkId, SharedString>>,
    open: Signal<Option<WorkId>>,
    /// Words the open Work showed that the next thing said is about: the device's one Line's.
    quote: Signal<Option<String>>,
    /// The device's one place for a sentence about what happened.
    trouble: Signal<Option<SharedString>>,
    /// What goes with what is said next, which is the device's one Line's too: files, other
    /// Works pointed at, and whether what was said waits on its files to cross.
    attached: Signal<Vec<PathBuf>>,
    pointed: Signal<Vec<Pointed>>,
    sending: Signal<bool>,
    /// The result that covers the Works, if one is open.
    shown: Signal<Option<Shown>>,
    /// The files a Work handed over, if they are open, and what became of saving each here.
    files: Signal<Option<Files>>,
    saved: Signal<HashMap<String, Saved>>,
    /// Where the host is: on this machine, or elsewhere over the link, as a phone's always is.
    place: Stored<Place>,
    elsewhere: bool,
    /// What the host says of itself and what its owner chose for it, once it has said.
    settings: Signal<Option<HostSettings>>,
    /// What the host calls itself, once it has said.
    host_name: Signal<Option<SharedString>>,
    /// The devices the host trusts, and which are connected now.
    devices: Signal<Vec<Device>>,
    /// The other computers the host can ask to do work, once it has been asked which.
    computers: Signal<Vec<Computer>>,
    /// A pairing code the host made here, still to be given to a new device.
    invited: Signal<Option<SharedString>>,
    /// A pairing code being typed or pasted on a device that has no host yet.
    pairing: Signal<String>,
    /// A pairing code that opened the app as a link, before the app knew whether it has a host.
    arrived: Signal<Option<String>>,
    /// Whether a pairing code has been given and its host has not answered yet.
    trying: Signal<bool>,
    now_ms: Signal<f64>,
    draft: Signal<String>,
    client: Stored<Client>,
    /// What the session was made under, which lasts as long as it does. A task begun by a
    /// press would otherwise end with the view that was pressed, which is often gone at once:
    /// a row that redraws, a list that closes.
    owner: Owner,
}

/// Two sessions are the same when they are of the same host: the folder kept for it says.
impl PartialEq for Session {
    fn eq(&self, other: &Self) -> bool {
        self.place().home() == other.place().home()
    }
}

impl Session {
    /// Connects to the host at `place` and keeps listening. `shared` is what it has in common
    /// with the device's other sessions.
    pub(crate) fn start(place: Place, shared: Shared) -> Self {
        let (heard, mut updates) = tokio::sync::mpsc::unbounded_channel();
        // The connection lives on a thread of its own; what it hears crosses to this one.
        let elsewhere = matches!(place, Place::Elsewhere { .. });
        let client = Client::connect(place.host(), move |update| {
            let _ = heard.send(update);
        });
        let session = Self {
            link: signal(Link::Connecting),
            works: signal(Vec::new()),
            projects: signal(Vec::new()),
            chosen: signal(Vec::new()),
            adding: signal(false),
            steps: signal(HashMap::new()),
            answers: signal(HashMap::new()),
            open: signal(None),
            quote: shared.quote,
            trouble: shared.trouble,
            attached: shared.attached,
            pointed: shared.pointed,
            sending: shared.sending,
            shown: signal(None),
            files: signal(None),
            saved: signal(HashMap::new()),
            place: stored(place),
            elsewhere,
            settings: signal(None),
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
                session.hear(update);
            }
        });
        spawn(async move {
            loop {
                timer(TICK).await;
                session.now_ms.set(unix_ms());
            }
        });
        session
    }

    /// Where this session's host is.
    pub(crate) fn place(&self) -> Place {
        self.place.get()
    }

    /// Who this session's host is as a device of the host on this machine, if the two are
    /// computers that paired both ways: its own screen, which sees this computer's Works.
    pub(crate) fn screen(&self) -> Option<DeviceId> {
        mayfly_link::screen_of(self.place().home())
    }

    /// Forgets the host this device paired with, and keeps the session: it is back to having
    /// no host, and says where a pairing code goes.
    pub(crate) fn unpair(&self) {
        self.client.with(|client| client.forget());
    }

    /// Ends the session for good: a host elsewhere is forgotten, and nothing more is heard.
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
    /// Works of the host that let it go, and not the open one among them.
    fn forget(&self) {
        self.works.set(Vec::new());
        self.projects.set(Vec::new());
        self.chosen.set(Vec::new());
        self.steps.set(HashMap::new());
        self.answers.set(HashMap::new());
        // The Line's quote is of the open Work: another host's is not this one's to drop.
        if self.open.get_untracked().is_some() {
            self.quote.set(None);
        }
        self.open.set(None);
        self.shown.set(None);
        self.files.set(None);
        self.settings.set(None);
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
                    self.ask(Call::Open { work: shown.work });
                }
                if back && let Some(files) = self.files.get_untracked() {
                    self.ask(Call::Files { work: files.work });
                }
                // What was chosen for a host is asked of it each time it is back: it may have
                // been changed on another screen, or by a newer host.
                if back {
                    self.ask(Call::Settings {});
                }
            }
            Update::Host(name) => self.host_name.set(Some(name.into())),
            Update::Works(works) => {
                self.now_ms.set(unix_ms());
                self.works.set(works);
            }
            Update::Projects(projects) => self.heard_projects(projects),
            Update::Steps { work, steps } => self.steps.update(|all| {
                all.insert(work, steps);
            }),
            Update::Message { work, text } => self.answers.update(|all| {
                all.insert(work, text.into());
            }),
            // What this device asked for opens by itself.
            Update::Started(work) => self.open.set(Some(work)),
            // The host says where the result this device opened is served.
            Update::Opened { work, url, openers, opener } => {
                let heard = Shown { work, address: Some(url), openers, opener };
                // Said again and unchanged, it is left alone: its page would load again.
                let news = |shown: &Option<Shown>| {
                    shown.as_ref().is_some_and(|shown| shown.work == heard.work && *shown != heard)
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
                self.devices.set(devices);
            }
            Update::Invited(code) => self.invited.set(Some(code.into())),
            // The host's settings follow, and say the same.
            Update::Relays(_) => {}
            Update::Settings(settings) => self.settings.set(Some(settings)),
            // Asked only by whoever pairs two computers, on a connection of its own.
            Update::Reach { .. } | Update::Joined { .. } => {}
            Update::Computers(computers) => self.computers.set(computers),
            // The host says which files, and where it serves them, for the files this device
            // has open.
            Update::Files { work, from, files } => {
                if self.files.with_untracked(|open| open.as_ref().is_some_and(|open| open.work == work)) {
                    self.files.set(Some(Files { work, from: Some(from), files }));
                }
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

    /// Runs `task` for as long as the session lasts, whatever becomes of the view that asked.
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

    /// Whether what is typed can be sent: there is a host, and the open Work, if any, has ended.
    /// A Work that is going takes nothing more until it ends or is stopped.
    pub(crate) fn can_send(&self) -> bool {
        let going = |work: WorkSummary| matches!(work.state, WorkState::Running | WorkState::Waiting);
        // What was said last is still on its way while its files cross.
        self.connected() && !self.sending.get() && !self.open_work().is_some_and(going)
    }

    /// The host's Works, newest activity first.
    pub(crate) fn works(&self) -> Vec<WorkSummary> {
        self.works.get()
    }

    pub(crate) fn has_works(&self) -> bool {
        self.works.with(|works| !works.is_empty())
    }

    /// The latest turn of `work`, as far as this device has heard: what the person said to
    /// continue it, if they did, and what the agent has done since. Empty until the Work has
    /// been opened here. Earlier turns are the host's to keep.
    pub(crate) fn turn(&self, work: &WorkId) -> Turn {
        self.steps.with(|all| {
            let steps = all.get(work).map(Vec::as_slice).unwrap_or_default();
            let from = steps.iter().rposition(|step| step.by == By::Person);
            let said = from
                .map(|at| Said { text: steps[at].text.clone().into(), about: steps[at].about.clone().map(Into::into) });
            let steps = steps[from.map_or(0, |at| at + 1)..].iter().map(|step| step.text.clone().into()).collect();
            Turn { said, steps }
        })
    }

    /// What `work`'s agent said when it last finished, in full, if this device has heard it.
    pub(crate) fn answer(&self, work: &WorkId) -> Option<SharedString> {
        self.answers.with(|all| all.get(work).cloned())
    }

    /// The Work that is open: the one the Line continues.
    pub(crate) fn open_work(&self) -> Option<WorkSummary> {
        let open = self.open.get()?;
        self.works.with(|works| works.iter().find(|work| work.id == open).cloned())
    }

    /// Closes the open Work: the list is back where one column had the Work in its place, and
    /// what is said next starts a new one.
    pub(crate) fn close_work(&self) {
        self.shown.set(None);
        self.files.set(None);
        self.leave();
    }

    /// What the host says of itself and what its owner chose for it, once it has said.
    pub(crate) fn settings(&self) -> Option<HostSettings> {
        self.settings.get()
    }

    /// Changes one thing chosen for the host: its own screen's to do.
    pub(crate) fn set(&self, key: &str, value: &str) {
        if !self.ask(Call::Set { key: key.to_owned(), value: value.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Opens the files a Work handed over, over the Works: the host is asked which they are
    /// and where it serves them.
    pub(crate) fn open_files(&self, work: &WorkId) {
        self.files.set(Some(Files { work: work.clone(), from: None, files: Vec::new() }));
        if !self.ask(Call::Files { work: work.clone() }) {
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
        let (session, name) = (*self, name.to_owned());
        self.saved.update(|saved| drop(saved.insert(name.clone(), Saved::Saving)));
        self.task(async move {
            let (asked, called) = (from, name.clone());
            let fetched = off_thread(move || mayfly_client::save(&asked, &called, &downloads())).await;
            let (now, says) = match fetched {
                Some(Ok(place)) => {
                    let says = format!("Saved {name} to {}.", folder_name(&place));
                    // A phone has no folder of downloads to look in: the system offers where
                    // the file goes from here.
                    if cfg!(any(target_os = "ios", target_os = "android")) {
                        drop(share(nsh_core::share::ShareRequest::new().file(&place)));
                    }
                    (Saved::At(place), says)
                }
                Some(Err(why)) => (Saved::Failed, why),
                None => (Saved::Failed, format!("{name} could not be saved.")),
            };
            session.saved.update(|saved| drop(saved.insert(name, now)));
            session.say(says);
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

    /// Opens a Work's Changes over the Works: the host is asked where it serves them.
    pub(crate) fn open_changes(&self, work: &WorkId) {
        self.shown.set(Some(Shown { work: work.clone(), address: None, openers: Vec::new(), opener: None }));
        if !self.ask(Call::Open { work: work.clone() }) {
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
        if !self.ask(Call::OpenIn { work: shown.work, opener: opener.to_owned() }) {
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

    /// Which host this session is of on the link, if its host is elsewhere and paired.
    pub(crate) fn host_id(&self) -> Option<HostId> {
        mayfly_link::host_of(self.place().home())
    }

    /// Asks the host which other computers its agents can ask to do work, and which of them
    /// they may ask with no word to the person first: Settings shows it.
    pub(crate) fn look_computers(&self) {
        self.ask(Call::Computers {});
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

    /// The pairing code made here and not yet used, if there is one.
    pub(crate) fn invited(&self) -> Option<SharedString> {
        self.invited.get()
    }

    /// Puts the pairing code where it can be pasted on the other device.
    pub(crate) fn copy_code(&self, code: SharedString) {
        drop(set_clipboard(code.to_string()));
        self.say("Copied. It works once, for five minutes.");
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

    /// The pairing code being given on this device, which has no host yet.
    pub(crate) fn pairing(&self) -> Signal<String> {
        self.pairing
    }

    /// Uses the code that was given: the host that made it is tried at once.
    pub(crate) fn pair(&self) {
        let code = self.pairing.get_untracked();
        if code.trim().is_empty() {
            return;
        }
        self.try_code(&code);
        self.pairing.set(String::new());
    }

    /// This device's camera read `text`. A pairing code is used as one that was typed is: its
    /// host is tried at once. Whether it was one: a camera reads other codes too, and those
    /// are passed over without a word.
    pub(crate) fn scanned(&self, text: &str) -> bool {
        let pairs = mayfly_link::Ticket::parse(text).is_ok();
        if pairs {
            self.try_code(text);
        }
        pairs
    }

    /// How pairing with this session's host stands, once that is known: paired and heard, or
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

    /// Back to the Works.
    pub(crate) fn close_result(&self) {
        self.shown.set(None);
    }

    /// The host's projects, each with whether the next new Work will run in it.
    pub(crate) fn projects(&self) -> Vec<(Project, bool)> {
        let chosen = self.chosen.get();
        self.projects.with(|all| all.iter().map(|project| (project.clone(), chosen.contains(&project.id))).collect())
    }

    /// The names of the projects the next new Work will run in, in the order they were ticked.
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
        let works = self.works.get();
        let last = |project: &Project| {
            works.iter().filter(|work| work.projects.contains(&project.name)).map(|work| work.updated_ms).max()
        };
        let mut all: Vec<(Option<u64>, usize, Project)> =
            self.projects.with(|all| all.iter().cloned().enumerate().map(|(at, p)| (last(&p), at, p)).collect());
        all.sort_by_key(|(last, at, _)| std::cmp::Reverse((*last, *at)));
        all.into_iter().take(most).map(|(_, _, project)| project).collect()
    }

    /// Has the next new Work run in `project`, and in it alone.
    pub(crate) fn work_in(&self, project: &ProjectId) {
        self.chosen.set(vec![project.clone()]);
    }

    /// Ticks or unticks a project for the next new Work.
    pub(crate) fn toggle_project(&self, project: &ProjectId) {
        self.chosen.update(|chosen| match chosen.iter().position(|id| id == project) {
            Some(at) => drop(chosen.remove(at)),
            None => chosen.push(project.clone()),
        });
    }

    /// Asks the person for a folder on this computer and has the host add it as a project.
    pub(crate) fn add_project(&self) {
        let session = *self;
        self.task(async move {
            let dialog = OpenDialog::folders().title("Add a folder to Mayfly").button_label("Add");
            match pick_paths(dialog).await {
                Ok(Some(folders)) => {
                    for folder in folders {
                        session.adding.set(true);
                        if !session.ask(Call::AddProject { path: folder.to_string_lossy().into_owned() }) {
                            session.say("The host did not hear that.");
                        }
                    }
                }
                Ok(None) => {}
                Err(why) => session.say(format!("The folder picker could not open: {why}")),
            }
        });
    }

    /// Has the host forget a project. Its folder is left as it is.
    pub(crate) fn remove_project(&self, project: &ProjectId) {
        if !self.ask(Call::RemoveProject { project: project.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn is_open(&self, work: &WorkId) -> bool {
        self.open.with(|open| open.as_ref() == Some(work))
    }

    /// One of the host's Works, as last heard.
    pub(crate) fn work(&self, work: &WorkId) -> Option<WorkSummary> {
        self.works.with(|works| works.iter().find(|known| known.id == *work).cloned())
    }

    /// Leaves the open Work. One that has ended is then settled: looked at, and left.
    fn leave(&self) {
        let Some(open) = self.open.get_untracked() else { return };
        let ended = self.works.with_untracked(|works| {
            works.iter().any(|work| {
                work.id == open && !work.settled && matches!(work.state, WorkState::Done | WorkState::Stopped)
            })
        });
        if ended {
            self.ask(Call::Settle { work: open });
        }
        self.quote.set(None);
        self.open.set(None);
    }

    /// Opens `work` and follows its steps, or closes it if it is the open one.
    pub(crate) fn toggle(&self, work: &WorkId) {
        let was_open = self.open.with_untracked(|open| open.as_ref() == Some(work));
        self.leave();
        if !was_open {
            self.ask(Call::Watch { work: work.clone(), cursor: None });
            self.open.set(Some(work.clone()));
        }
    }

    /// The person selected `words` in `work` and asked about them: they wait in the Line for
    /// the question.
    pub(crate) fn ask_about(&self, work: &WorkId, words: SharedString) {
        if !self.is_open(work) {
            self.toggle(work);
        }
        self.quote.set(Some(words.to_string()));
    }

    /// What the open Work's agent predicts will be said next, while that is worth offering: the
    /// Work has finished, and nothing in it is being asked about.
    pub(crate) fn prediction(&self) -> Option<SharedString> {
        if self.quote.with(Option::is_some) {
            return None;
        }
        let open = self.open_work()?;
        (open.state == WorkState::Done).then_some(open.next).flatten().map(Into::into)
    }

    /// The person sent `text`. With a Work open it continues that Work; with none, the host
    /// starts one in the projects ticked.
    /// What was attached goes with it, and so does each Work of this host that was pointed at.
    /// A host elsewhere is sent the files first, which takes a moment: until they are there
    /// the Line takes nothing more.
    pub(crate) fn send(&self, text: String) {
        let (open, chosen) = (self.open.get_untracked(), self.chosen.get_untracked());
        let projects = if open.is_some() { Vec::new() } else { chosen };
        let about = self.quote.get_untracked();
        let (files, pointed) = (self.attached.get_untracked(), self.pointed.get_untracked());
        let home = self.place().home().clone();
        let mentions: Vec<WorkId> = pointed.iter().filter(|at| at.home == home).map(|at| at.work.clone()).collect();
        self.quote.set(None);
        self.attached.set(Vec::new());
        self.pointed.set(Vec::new());
        let session = *self;
        // What could not be sent goes back in the Line as it was.
        let back = {
            let (text, files) = (text.clone(), files.clone());
            move |why: SharedString| {
                session.draft.set(text);
                session.attached.set(files);
                session.pointed.set(pointed);
                session.say(why);
            }
        };
        let said = move |files: Vec<String>| Call::Send { text, projects, work: open, about, files, mentions };
        // On this machine the host reads the files where they are.
        if files.is_empty() || !self.elsewhere {
            let files = files.iter().map(|file| file.to_string_lossy().into_owned()).collect();
            if !self.ask(said(files)) {
                back("The host did not hear that. It is still in the line.".into());
            }
            return;
        }
        let host = self.place().host();
        self.sending.set(true);
        self.say(if files.len() == 1 { "Sending the file\u{2026}" } else { "Sending the files\u{2026}" });
        self.task(async move {
            let sent = off_thread(move || mayfly_client::attach(&host, &files)).await;
            session.sending.set(false);
            match sent {
                Some(Ok(files)) => {
                    if !session.ask(said(files)) {
                        back("The host did not hear that. It is still in the line.".into());
                    }
                }
                Some(Err(why)) => back(why.into()),
                None => back("The files could not be sent.".into()),
            }
        });
    }

    /// The person answered what `work`'s agent asked to be allowed, with one of its choices. If
    /// another device answered first, the host says so.
    pub(crate) fn choose(&self, work: &WorkId, request: &str, choice: &str) {
        if !self.ask(Call::Choose { work: work.clone(), request: request.to_owned(), choice: choice.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn stop(&self, work: &WorkId) {
        if !self.ask(Call::Stop { work: work.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    /// The time, as often as the screen needs it.
    pub(crate) fn now_ms(&self) -> f64 {
        self.now_ms.get()
    }
}
