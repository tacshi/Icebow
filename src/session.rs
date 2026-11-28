//! What this device knows of its host, as signals a screen can show. The host owns the truth
//! (`docs/architecture.md`): this holds the last thing heard, and passes on what a person does.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use mayfly_client::{By, Client, Link, Step, Update};
use mayfly_proto::{Call, Device, DeviceId, Opener, Project, ProjectId, WorkId, WorkState, WorkSummary};
use nsh_core::{file_dialog::OpenDialog, prelude::*, time::unix_ms};

/// Where this device keeps its key and the host it paired with. A phone keeps them with the
/// app's own data, the one place it may write: its home folder is not its own to make folders
/// in, though a simulator lets it. `MAYFLY_HOME` names another place on any device.
fn keeps(phone: bool) -> PathBuf {
    match data_dir() {
        Some(own) if phone && std::env::var_os("MAYFLY_HOME").is_none() => own,
        _ => mayfly_link::home(),
    }
}

/// Which host this device keeps: the one on this machine, or, on a phone, one elsewhere that it
/// pairs with. A computer told to (`MAYFLY_REMOTE`) is a device of a host elsewhere too.
fn which() -> mayfly_client::Host {
    let phone = cfg!(any(target_os = "ios", target_os = "android"));
    let home = keeps(phone);
    if !phone && std::env::var_os("MAYFLY_REMOTE").is_none() {
        return mayfly_client::Host::Here(mayfly_link::socket(&home));
    }
    // A computer says the name its owner gave it. A phone's system keeps that name from an
    // app, so a phone says what kind of phone it is.
    let name = mayfly_link::machine_name().unwrap_or_else(|| {
        let kind = if cfg!(target_os = "ios") {
            "iPhone"
        } else if cfg!(target_os = "android") {
            "Android phone"
        } else {
            "Another computer"
        };
        kind.to_owned()
    });
    mayfly_client::Host::Linked { home, code: None, name }
}

/// How often "2 min ago" is looked at again.
const TICK: Duration = Duration::from_secs(20);
/// How long a refusal stays on screen.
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
    /// Words the open Work showed that the next thing said is about.
    quote: Signal<Option<String>>,
    /// Whether the settled Works are unfolded, and whether the inbox shows beside the open Work.
    unfolded: Signal<bool>,
    side: Signal<bool>,
    trouble: Signal<Option<SharedString>>,
    /// The result that covers the Works, if one is open.
    shown: Signal<Option<Shown>>,
    /// Whether the host is elsewhere, reached over the link: a phone's always is.
    elsewhere: bool,
    /// What the host calls itself, once it has said.
    host_name: Signal<Option<SharedString>>,
    /// The devices the host trusts, and which are connected now.
    devices: Signal<Vec<Device>>,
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
}

impl Session {
    /// Connects to the host on this computer and keeps listening.
    pub(crate) fn start() -> Self {
        let (heard, mut updates) = tokio::sync::mpsc::unbounded_channel();
        // The connection lives on a thread of its own; what it hears crosses to this one.
        let host = which();
        let elsewhere = matches!(host, mayfly_client::Host::Linked { .. });
        let client = Client::connect(host, move |update| {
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
            quote: signal(None),
            unfolded: signal(false),
            side: signal(true),
            trouble: signal(None),
            shown: signal(None),
            elsewhere,
            host_name: signal(None),
            devices: signal(Vec::new()),
            invited: signal(None),
            pairing: signal(String::new()),
            arrived: signal(None),
            trying: signal(false),
            now_ms: signal(unix_ms()),
            draft: signal(String::new()),
            client: stored(client),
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
        // A pairing code is a link of a scheme the app claims: a camera that reads one from a
        // host's screen opens the app with it.
        spawn(async move {
            loop {
                let link = next_url_scheme_open().await;
                session.opened(link);
            }
        });
        session
    }

    /// A pairing code opened the app. A device with no host pairs with it at once. A device
    /// that has a host keeps it: a code met on a page or a poster must not move a device to a
    /// host its owner never chose, so changing hosts starts with the host removing the device.
    fn opened(&self, code: String) {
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
        self.open.set(None);
        self.shown.set(None);
        self.quote.set(None);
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
            // Which relays a host uses is chosen in a terminal for now.
            Update::Relays(_) => {}
            Update::Refused(why) => {
                self.trying.set(false);
                // A result the host would not serve has nothing to show.
                if self.shown.with_untracked(|shown| shown.as_ref().is_some_and(|shown| shown.address.is_none())) {
                    self.shown.set(None);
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

    /// Asks the host for something. False if it is not there to hear.
    fn ask(&self, call: Call) -> bool {
        self.client.with(|client| client.ask(call))
    }

    /// Shows a sentence about something that did not happen, for a while.
    fn say(&self, trouble: impl Into<SharedString>) {
        let trouble = trouble.into();
        self.trouble.set(Some(trouble.clone()));
        let shown = self.trouble;
        spawn(async move {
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
        self.connected() && !self.open_work().is_some_and(going)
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
        self.leave();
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

    /// Whether a code was given and its host has not answered yet: a second or two.
    pub(crate) fn pairing_now(&self) -> bool {
        self.trying.get()
    }

    /// Gives the connection a pairing code. Its next try at a host uses it.
    fn try_code(&self, code: &str) {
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

    /// The Works that moved last, the latest first: at most `most` of them.
    pub(crate) fn recent_works(&self, most: usize) -> Vec<WorkSummary> {
        self.works.with(|works| works.iter().take(most).cloned().collect())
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
        spawn(async move {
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

    /// The words the next thing said is about. The Line shows them and can drop them.
    pub(crate) fn quote(&self) -> Signal<Option<String>> {
        self.quote
    }

    /// Whether the settled Works are unfolded.
    pub(crate) fn unfolded(&self) -> bool {
        self.unfolded.get()
    }

    pub(crate) fn fold(&self) {
        self.unfolded.update(|unfolded| *unfolded = !*unfolded);
    }

    /// Whether the inbox shows beside the open Work, where there is room for both.
    pub(crate) fn side(&self) -> bool {
        self.side.get()
    }

    pub(crate) fn toggle_side(&self) {
        self.side.update(|side| *side = !*side);
    }

    /// What is typed in the Line.
    pub(crate) fn draft(&self) -> Signal<String> {
        self.draft
    }

    /// The person sent `text`. With a Work open it continues that Work; with none, the host
    /// starts one in the projects ticked.
    pub(crate) fn send(&self, text: String) {
        let (open, chosen) = (self.open.get_untracked(), self.chosen.get_untracked());
        let projects = if open.is_some() { Vec::new() } else { chosen };
        let about = self.quote.get_untracked();
        self.quote.set(None);
        if !self.ask(Call::Send { text: text.clone(), projects, work: open, about }) {
            // The host went between the press and the send: the words go back in the Line.
            self.draft.set(text);
            self.say("The host did not hear that. It is still in the line.");
        }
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

    /// A sentence about something that did not happen, while it shows.
    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.trouble.get()
    }

    /// The time, as often as the screen needs it.
    pub(crate) fn now_ms(&self) -> f64 {
        self.now_ms.get()
    }
}
