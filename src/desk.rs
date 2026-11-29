//! The hosts this device sees, each connected on its own (`Host`), their sessions as one list, and
//! which of them the Line speaks to. A computer that is a host sees itself first, and after it
//! each computer it paired with. A phone sees the hosts it paired with. Which there are is kept
//! in folders: the device's own for its first host, and one more for each other
//! (`tern_link::other`), which a computer's host also makes when another computer pairs with
//! it.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use tern_client::Link;
use tern_proto::{AgentCommand, Computer, HostId, SessionId, SessionSummary};

use crate::{
    host::{Host, Place, Pointed, Shared, device_name, off_thread},
    prefs::Prefs,
};

/// How many sessions an "@" offers at most.
const OFFERED: usize = 6;

/// What is typed after an "@" that what is typed ends with, if it ends with one being typed:
/// an "@" that begins a word, and no space since. An address has its "@" inside a word.
/// What follows a "/" that begins what is typed, while it is one word: what an agent's
/// command is being asked for by.
fn command_asked(draft: &str) -> Option<&str> {
    draft.strip_prefix('/').filter(|typed| !typed.contains(char::is_whitespace))
}

fn asked_for(draft: &str) -> Option<&str> {
    let at = draft.rfind('@')?;
    let (before, after) = (&draft[..at], &draft[at + 1..]);
    let begins = before.chars().next_back().is_none_or(char::is_whitespace);
    (begins && !after.contains(char::is_whitespace)).then_some(after)
}

/// One thing that goes with what is said next, as the Line shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Along {
    /// A file of this device's.
    File(PathBuf),
    /// Another session pointed at.
    Session(Pointed),
}

impl Along {
    /// What tells it from the others.
    pub(crate) fn key(&self) -> String {
        match self {
            Along::File(file) => format!("file {}", file.display()),
            Along::Session(at) => format!("session {} {}", at.home.display(), at.session.0),
        }
    }

    /// What it is called: a file's own name, or a session's request.
    pub(crate) fn name(&self) -> SharedString {
        match self {
            Along::File(file) => file
                .file_name()
                .map_or_else(|| file.to_string_lossy(), |name| name.to_string_lossy())
                .into_owned()
                .into(),
            Along::Session(at) => at.title.clone(),
        }
    }
}

/// A group of the inbox that folds away: the sessions looked at and left, and those put away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Folds {
    Settled,
    Archived,
}

/// One session among every computer's: the host it is on, and the session as that host last said.
#[derive(Clone, PartialEq)]
pub(crate) struct Listed {
    pub host: Host,
    pub session: SessionSummary,
}

impl Listed {
    /// What tells it from every other session on screen: two hosts may give two sessions one id.
    pub(crate) fn key(&self) -> (PathBuf, SessionId) {
        (self.host.place().home().clone(), self.session.id.clone())
    }
}

/// Where this device keeps its key and the hosts it paired with. A phone keeps them with the
/// app's own data, the one place it may write: its home folder is not its own to make folders
/// in, though a simulator lets it. `TERN_HOME` names another place on any device.
fn keeps(phone: bool) -> PathBuf {
    match data_dir() {
        Some(own) if phone && std::env::var_os("TERN_HOME").is_none() => own,
        _ => tern_link::home(),
    }
}

/// The program that is Tern's host, where this app can find it: what `TERN_DAEMON` names,
/// the one beside the app's own program, one on the path, or, in a build for development, the
/// one cargo built in this checkout.
fn daemon() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ternd.exe" } else { "ternd" };
    let there = |program: PathBuf| Some(program).filter(|program| program.is_file());
    if let Some(named) = std::env::var_os("TERN_DAEMON") {
        return there(PathBuf::from(named));
    }
    let beside = std::env::current_exe().ok().and_then(|app| there(app.parent()?.join(name)));
    let on_path = || std::env::split_paths(&std::env::var_os("PATH")?).find_map(|folder| there(folder.join(name)));
    let built = || {
        let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("debug").join(name);
        there(checkout).filter(|_| cfg!(debug_assertions))
    };
    beside.or_else(on_path).or_else(built)
}

/// Has the host's program keep the host on this machine running, as `ternd start` does: on a
/// Mac from now and at each login. `Err` says why not, in words for the person.
fn keep_host_running() -> Result<(), String> {
    let Some(program) = daemon() else {
        return Err("Tern could not find its host. Installing Tern again puts it back.".to_owned());
    };
    let mut start = std::process::Command::new(&program);
    start.arg("start").stdin(std::process::Stdio::null());
    // On Windows a program like ternd, started by an app with no console, is given a window of
    // its own, if only for a moment. Its console here is one nobody sees.
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut start, CREATE_NO_WINDOW);
    let told = start.output().map_err(|why| format!("Its program could not be run: {why}."))?;
    if told.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&told.stderr);
    let why = said.trim().trim_start_matches("ternd: ");
    Err(if why.is_empty() { "It stopped as soon as it started.".to_owned() } else { why.to_owned() })
}

/// Windows' flag for a process with a console but no window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// How long a host that was started has to answer before the start is said to have failed.
const HOST_ANSWERS: Duration = Duration::from_secs(30);

/// How starting the host on this machine goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Starting {
    /// Nothing is being started: there is a host, or one is about to be started.
    Idle,
    /// The host's program was asked to start it, and the host has not answered yet.
    Asked,
    /// It could not be started, for the reason given. It is tried again only at a press.
    Failed(String),
}

/// How often the device looks for a computer that paired with its host, or one that let it go.
const LOOKS: Duration = Duration::from_secs(2);
/// How long the device waits before it asks again to be vouched for at a computer, after
/// asking did not work: the computer may have been off.
const MEET_AGAIN: Duration = Duration::from_secs(300);

/// Every host this device sees. `Copy`: made once, by the screen that shows them.
#[derive(Clone, Copy)]
pub(crate) struct Desk {
    hosts: Signal<Vec<Host>>,
    /// The folder of the host the Line speaks to: the open session's, or with none open the one
    /// the next session will run on.
    shown: Signal<PathBuf>,
    /// The one Line and the one toast, which every host this device sees has in common.
    shared: Shared,
    /// Whether the settled sessions are unfolded, and whether the inbox shows beside the open session.
    /// The groups of the inbox that fold away and are unfolded now.
    unfolded: Signal<Vec<Folds>>,
    side: Signal<bool>,
    home: Stored<PathBuf>,
    /// Whether the first host is on this machine: a computer's, unless it was told to be only
    /// a device (`TERN_REMOTE`).
    own: bool,
    /// Whether a code for one more host is being tried.
    pairing: Signal<bool>,
    /// The computers this device last asked to be vouched for at, and when.
    met: Stored<HashMap<HostId, Instant>>,
    /// How starting the host on this machine goes, when there is none.
    starting: Signal<Starting>,
    prefs: Prefs,
    /// What the desk was made under: hosts it comes to see later, and tasks begun by a press, last as
    /// long as it does and not only as long as the view that asked.
    owner: Owner,
}

impl Desk {
    /// Connects to every host this device has, and keeps looking for more.
    pub(crate) fn start() -> Self {
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let home = keeps(phone);
        let own = !phone && std::env::var_os("TERN_REMOTE").is_none();
        let first = if own { Place::Here(home.clone()) } else { Place::Elsewhere { home: home.clone(), code: None } };
        let shared = Shared::new();
        let desk = Self {
            hosts: signal(vec![Host::start(first, shared)]),
            shown: signal(home.clone()),
            shared,
            unfolded: signal(Vec::new()),
            side: signal(true),
            home: stored(home.clone()),
            own,
            pairing: signal(false),
            met: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs: Prefs::start(home),
            owner: Owner::current(),
        };
        // Whenever the host on this machine cannot be found it is started, with nothing pressed:
        // a person never needs a terminal for it. A start that failed waits for the person.
        if own {
            effect(move || match desk.first().link() {
                Link::NoHost if desk.starting.get_untracked() == Starting::Idle => desk.start_host(),
                Link::Connected if desk.starting.get_untracked() != Starting::Idle => desk.starting.set(Starting::Idle),
                _ => {}
            });
        }
        // It keeps looking for a computer that paired with its host, or one that let it go; and
        // each computer that a host this device sees is paired with is one it sees too.
        desk.look();
        spawn(async move {
            loop {
                timer(LOOKS).await;
                desk.look();
                desk.meet();
            }
        });
        // A pairing code is a link of a scheme the app claims: a camera that reads one from a
        // host's screen opens the app with it. It is for the device's first host.
        spawn(async move {
            loop {
                let link = next_url_scheme_open().await;
                desk.first().opened(link);
            }
        });
        desk
    }

    /// Starts the host on this machine: what happens by itself when there is none, and again
    /// when the person asks after a start failed. The host goes on running after this app has
    /// closed: that is what a host is for. The screen finds it by itself once it answers.
    pub(crate) fn start_host(&self) {
        let (starting, own) = (self.starting, self.first());
        starting.set(Starting::Asked);
        let asks = async move {
            let cut_short = || Err("Starting it was cut short.".to_owned());
            let started = off_thread(keep_host_running).await.unwrap_or_else(cut_short);
            if let Err(why) = started {
                starting.set(Starting::Failed(why));
                return;
            }
            timer(HOST_ANSWERS).await;
            if starting.get_untracked() == Starting::Asked && !own.connected() {
                starting.set(Starting::Failed("It was started, and has not answered.".to_owned()));
            }
        };
        self.owner.run(|| drop(spawn(asks)));
    }

    /// Why the host on this machine could not be started, if the last try failed.
    pub(crate) fn start_failed(&self) -> Option<String> {
        self.starting.with(|starting| match starting {
            Starting::Failed(why) => Some(why.clone()),
            Starting::Idle | Starting::Asked => None,
        })
    }

    /// This device's own choices.
    pub(crate) fn prefs(&self) -> Prefs {
        self.prefs
    }

    /// The host this device sees first: its own, on a computer that is one, or else the first
    /// it paired with.
    pub(crate) fn first(&self) -> Host {
        self.hosts.with_untracked(|all| all[0])
    }

    /// The host on this machine, if this device is its screen.
    pub(crate) fn own(&self) -> Option<Host> {
        self.own.then(|| self.first())
    }

    /// The devices that see the host on this machine, without the screens of the computers
    /// this one sees too: each of those is listed once, as a computer.
    pub(crate) fn devices(&self) -> Vec<tern_proto::Device> {
        let Some(own) = self.own() else { return Vec::new() };
        let computers: Vec<_> = self.hosts.with(|all| all.iter().filter_map(Host::screen).collect());
        own.devices().into_iter().filter(|device| !computers.contains(&device.id)).collect()
    }

    /// Every host this device sees, the first first.
    pub(crate) fn hosts(&self) -> Vec<Host> {
        self.hosts.get()
    }

    /// Whether this device sees more than one host: only then is a session said to be on one.
    pub(crate) fn several(&self) -> bool {
        self.hosts.with(|all| all.len() > 1)
    }

    /// The host the Line speaks to.
    pub(crate) fn current(&self) -> Host {
        let shown = self.shown.get();
        self.hosts.with(|all| all.iter().copied().find(|host| *host.place().home() == shown).unwrap_or(all[0]))
    }

    /// Has the Line speak to another host. With a session open the Line is that session's, so this
    /// is for when none is.
    pub(crate) fn show(&self, host: &Host) {
        self.shown.set(host.place().home().clone());
    }

    /// What goes with what is said next: the files attached, then the sessions pointed at.
    pub(crate) fn along(&self) -> Vec<Along> {
        let files = self.shared.attached().into_iter().map(Along::File);
        files.chain(self.shared.pointed().into_iter().map(Along::Session)).collect()
    }

    /// Takes off one of them, by its key.
    pub(crate) fn take_off(&self, key: &str) {
        for thing in self.along().into_iter().filter(|thing| thing.key() == key) {
            match thing {
                Along::File(file) => self.shared.detach(&file),
                Along::Session(gone) => self.shared.keep_pointed(|at| *at != gone),
            }
        }
    }

    /// Attaches files of this device to what is said next: dropped on the Line, or chosen.
    pub(crate) fn attach(&self, files: Vec<PathBuf>) {
        self.shared.attach(files);
    }

    /// Asks the person for files with the system's own chooser, and attaches what they choose.
    pub(crate) fn choose_files(&self) {
        let desk = *self;
        let chooses = async move {
            let asks = nsh_core::file_dialog::OpenDialog::files().multiple(true).title("Attach files");
            match pick_paths(asks.button_label("Attach")).await {
                Ok(Some(files)) => desk.attach(files),
                Ok(None) => {}
                Err(why) => desk.current().say(format!("The file chooser could not open: {why}")),
            }
        };
        self.owner.run(|| drop(spawn(chooses)));
    }

    /// The sessions an "@" being typed may mean: those of any host this device sees whose request
    /// has what is typed after it, the ones that moved last first. Not the session that is open,
    /// and not one already pointed at.
    pub(crate) fn offers(&self) -> Vec<Listed> {
        let draft = self.draft().get();
        let Some(asked) = asked_for(&draft).map(str::to_lowercase) else { return Vec::new() };
        let pointed = self.shared.pointed();
        let offered = |listed: &Listed| {
            let home = listed.host.place().home().clone();
            let taken = pointed.iter().any(|at| at.home == home && at.session == listed.session.id);
            let shown = !listed.session.archived && !listed.host.is_open(&listed.session.id);
            !taken && shown && listed.session.title.to_lowercase().contains(&asked)
        };
        self.sessions().into_iter().filter(offered).take(OFFERED).collect()
    }

    /// What a computer is called to an agent on another: the name its owner gave it.
    fn called(&self, host: &Host) -> SharedString {
        let own = || host.settings().map(|settings| settings.name).filter(|name| !name.is_empty());
        match host.elsewhere() {
            true => host.host_name().unwrap_or_else(|| "another computer".into()),
            false => own().unwrap_or_else(device_name).into(),
        }
    }

    /// Points what is said next at one of the sessions offered: the "@" and what was typed after
    /// it leave the Line, and the session goes with what is said.
    pub(crate) fn point_at(&self, offered: &Listed) {
        let draft = self.draft().get_untracked();
        if asked_for(&draft).is_some() {
            let kept = draft.rfind('@').map_or(draft.as_str(), |at| &draft[..at]);
            self.draft().set(kept.to_owned());
        }
        let place = offered.host.place();
        self.shared.point(Pointed {
            home: place.home().clone(),
            session: offered.session.id.clone(),
            title: offered.session.title.clone().into(),
            on: untracked(|| self.called(&offered.host)),
            place,
        });
    }

    /// The commands of the agent that takes the turns where the Line speaks, that what is typed
    /// after a "/" at its start may mean: those whose names begin with it.
    pub(crate) fn commands(&self) -> Vec<AgentCommand> {
        let draft = self.draft().get();
        let Some(asked) = command_asked(&draft).map(str::to_lowercase) else { return Vec::new() };
        let all = self.current().settings().map(|settings| settings.commands).unwrap_or_default();
        all.into_iter().filter(|command| command.name.to_lowercase().starts_with(&asked)).take(OFFERED).collect()
    }

    /// Puts the agent's command `name` at the start of the Line, for what goes after it.
    pub(crate) fn use_command(&self, name: &str) {
        self.draft().set(format!("/{name} "));
    }

    /// Takes the first thing offered over the Line, if anything is: what Return does while a
    /// "/" offers commands or an "@" offers sessions.
    pub(crate) fn take_first(&self) -> bool {
        if let Some(command) = untracked(|| self.commands()).into_iter().next() {
            self.use_command(&command.name);
            return true;
        }
        self.point_at_first()
    }

    /// Points at the first session offered, if any is: what Return does while an "@" offers some.
    pub(crate) fn point_at_first(&self) -> bool {
        let first = untracked(|| self.offers()).into_iter().next();
        first.map(|offered| self.point_at(&offered)).is_some()
    }

    /// Every host's sessions as one list, the one that moved last first.
    pub(crate) fn sessions(&self) -> Vec<Listed> {
        let of = |host: Host| host.sessions().into_iter().map(move |session| Listed { host, session });
        let mut all: Vec<Listed> = self.hosts.get().into_iter().flat_map(of).collect();
        // Each host's own order is kept among sessions that moved in the same moment.
        all.sort_by_key(|listed| std::cmp::Reverse(listed.session.updated_ms));
        all
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.hosts.get().iter().any(Host::has_sessions)
    }

    /// The sessions that moved last on any host, the latest first: at most `most` of them.
    pub(crate) fn recent_sessions(&self, most: usize) -> Vec<Listed> {
        let mut all = self.sessions();
        all.retain(|listed| !listed.session.archived);
        all.truncate(most);
        all
    }

    /// Opens `session` of the host whose folder on this device is `home`, as pressing its row
    /// does, unless it is open already.
    pub(crate) fn open(&self, home: &std::path::Path, session: &SessionId) {
        let host = self.hosts.get_untracked().into_iter().find(|host| host.place().home() == home);
        if let Some(host) = host.filter(|host| !host.open_session().is_some_and(|open| open.id == *session)) {
            self.toggle(&host, session);
        }
    }

    /// Opens `session` of `host`, or closes it if it is the open one. One session is open at a time
    /// whatever the number of hosts, and the Line then speaks to its host.
    pub(crate) fn toggle(&self, host: &Host, session: &SessionId) {
        // As one change: the pane goes from one session to the other, with no moment of neither.
        batch(|| {
            for other in self.hosts.get_untracked() {
                if other != *host {
                    other.close_session();
                }
            }
            self.show(host);
            host.toggle(session);
        });
    }

    /// What is typed in the Line.
    pub(crate) fn draft(&self) -> Signal<String> {
        self.shared.draft()
    }

    /// The words the next thing said is about.
    pub(crate) fn quote(&self) -> Signal<Option<String>> {
        self.shared.quote()
    }

    /// A sentence about something that happened or did not, while it shows.
    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.shared.trouble()
    }

    /// Whether the settled sessions are unfolded.
    pub(crate) fn unfolded(&self, group: Folds) -> bool {
        self.unfolded.with(|unfolded| unfolded.contains(&group))
    }

    /// Unfolds `group`, or folds it again.
    pub(crate) fn fold(&self, group: Folds) {
        self.unfolded.update(|unfolded| match unfolded.iter().position(|open| *open == group) {
            Some(at) => drop(unfolded.remove(at)),
            None => unfolded.push(group),
        });
    }

    /// Whether the inbox shows beside the open session, where there is room for both.
    pub(crate) fn side(&self) -> bool {
        self.side.get()
    }

    pub(crate) fn toggle_side(&self) {
        self.side.update(|side| *side = !*side);
    }

    fn has(&self, folder: &PathBuf) -> bool {
        self.hosts.with_untracked(|all| all.iter().any(|host| host.place().home() == folder))
    }

    /// Looks at the folders kept for other hosts. One this device is paired with and does not
    /// see yet is seen from now on: a computer that paired with this one's host while the app
    /// ran.
    /// A host that has let this device go leaves the list, and its folder goes with it.
    fn look(&self) {
        for folder in self.home.with(|home| tern_link::others(home)) {
            if tern_link::paired(&folder) && !self.has(&folder) {
                let shared = self.shared;
                let host = self.owner.run(|| Host::start(Place::Elsewhere { home: folder, code: None }, shared));
                self.hosts.update(|all| all.push(host));
            }
        }
        let let_go: Vec<Host> = self
            .hosts
            .with_untracked(|all| all.iter().skip(1).copied().filter(|host| host.paired() == Some(false)).collect());
        for host in let_go {
            let name = host.host_name_kept().unwrap_or_else(|| "A computer".into());
            self.remove(&host);
            self.current().say(format!("{name} no longer shares its sessions with this device."));
        }
    }

    /// The computers the hosts this device sees are paired with and it does not see yet: a host
    /// that trusts this device is asked to vouch for it at each, and it sees that computer from
    /// then on. A device paired with one of a person's computers comes to see them all. The
    /// host on this machine is not asked: its computers are this device's already. Each look
    /// meets them, so a computer that did not take the device is asked again a while later.
    fn meet(&self) {
        let hosts = self.hosts.get_untracked();
        let mut seen: Vec<HostId> = hosts.iter().filter_map(Host::host_id).collect();
        seen.extend(self.home.with(|home| tern_link::own_host(home)));
        for host in hosts {
            if !matches!(host.place(), Place::Elsewhere { .. }) {
                continue;
            }
            for computer in host.computers() {
                let asked = self.met.with(|met| met.get(&computer.id).copied());
                if seen.contains(&computer.id) || asked.is_some_and(|asked| asked.elapsed() < MEET_AGAIN) {
                    continue;
                }
                seen.push(computer.id.clone());
                self.met.with(|met| met.insert(computer.id.clone(), Instant::now()));
                self.introduce(host, computer, asked.is_none());
            }
        }
    }

    /// Asks `via` to vouch for this device at `computer`, and sees that computer once it has.
    /// The `first` time it does not work, the person is told why; after that it is asked again
    /// without a word.
    fn introduce(&self, via: Host, computer: Computer, first: bool) {
        let (desk, home, own, by, called) = (*self, self.home.get(), self.own, via.place().host(), device_name());
        let vouches = via.host_name_kept().unwrap_or_else(|| "The computer this device sees".into());
        let meets = async move {
            let name = computer.name.clone();
            let met = off_thread(move || tern_client::introduce(&home, &by, &computer, &called, own)).await;
            match met {
                Some(Ok(_)) => {
                    desk.look();
                    desk.current().say(format!("This device now sees {name} too."));
                }
                Some(Err(why)) if first => {
                    desk.current().say(format!("{vouches} could not add {name} to this device: {why}"))
                }
                _ => {}
            }
        };
        self.owner.run(|| drop(spawn(meets)));
    }

    /// Stops seeing a host that is not this device's first: its connection ends, and what was
    /// kept for it is deleted. The host goes on trusting this device until it is removed there.
    pub(crate) fn remove(&self, host: &Host) {
        let folder = host.place().home().clone();
        if *self.first().place().home() == folder {
            return;
        }
        // A computer that paired both ways is one computer to a person: its own screen stops
        // seeing this one's sessions as this one stops seeing its.
        if let (Some(own), Some(screen)) = (self.own(), host.screen()) {
            own.remove_device(&screen);
        }
        host.end();
        self.hosts.update(|all| all.retain(|kept| *kept.place().home() != folder));
        // Only ever a folder this app made for a host, under its own.
        if self.home.with(|home| folder.starts_with(home.join("hosts"))) {
            let _ = std::fs::remove_dir_all(&folder);
        }
        if self.shown.get_untracked() == folder {
            self.shown.set(self.first().place().home().clone());
        }
    }

    /// Stops seeing a host elsewhere. A device's first host is forgotten and its place kept:
    /// the device is then back to having none, and says where a pairing code goes. Any other
    /// leaves the list.
    pub(crate) fn forget(&self, host: &Host) {
        if *host == self.first() {
            host.unpair();
        } else {
            self.remove(host);
        }
    }

    /// Pairs this device with one more host, by the code that host's own screen shows. A
    /// computer that is a host brings its own: the two then see each other's sessions. A device
    /// with no host yet takes it as its first. How it went is said on whichever host is on
    /// screen, and `joined` is told once it has worked. The Line stays where it was: the new
    /// host's sessions join the list, and its folders the Line's places, where one is chosen.
    pub(crate) fn add(&self, code: &str, joined: impl FnOnce() + 'static) {
        let first = self.first();
        if !self.own && !first.has_host() {
            self.show(&first);
            return first.try_code(code);
        }
        let (desk, code, home, hosts, called) =
            (*self, code.trim().to_owned(), self.home.get(), self.own, device_name());
        self.pairing.set(true);
        let pairs = async move {
            let answer = off_thread(move || tern_client::join(&home, &code, &called, hosts)).await;
            desk.pairing.set(false);
            match answer {
                Some(Ok(paired)) => {
                    desk.look();
                    let name = paired.name.unwrap_or_else(|| "The other computer".to_owned());
                    let says = if hosts {
                        format!("{name} and this computer now see each other\u{2019}s sessions.")
                    } else {
                        format!("This device now sees {name}.")
                    };
                    desk.current().say(says);
                    joined();
                }
                Some(Err(why)) => desk.current().say(why),
                None => desk.current().say("That computer could not be added."),
            }
        };
        self.owner.run(|| drop(spawn(pairs)));
    }

    /// Whether a code was given for one more host and it has not answered yet.
    pub(crate) fn pairing(&self) -> bool {
        self.pairing.get()
    }
}

#[cfg(test)]
mod tests {
    use super::asked_for;

    #[test]
    fn an_at_that_begins_a_word_and_ends_what_is_typed_asks_for_a_session() {
        assert_eq!(asked_for("@"), Some(""));
        assert_eq!(asked_for("Do the same as @Buil"), Some("Buil"));
        assert_eq!(asked_for("line one\n@ti"), Some("ti"));
        // An address has its "@" inside a word, and a space ends the asking.
        assert_eq!(asked_for("write to ada@example.com"), None);
        assert_eq!(asked_for("@Build the"), None);
        assert_eq!(asked_for("no at here"), None);
    }
}
