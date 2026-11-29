//! The hosts this device sees, each with a session of its own, their Works as one list, and
//! which of them the Line speaks to. A computer that is a host sees itself first, and after it
//! each computer it paired with. A phone sees the hosts it paired with. Which there are is kept
//! in folders: the device's own for its first host, and one more for each other
//! (`tern_link::other`), which a computer's host also makes when another computer pairs with
//! it.

use std::{path::PathBuf, time::Duration};

use nsh_core::prelude::*;
use tern_client::Link;
use tern_proto::{AgentCommand, WorkId, WorkSummary};

use crate::{
    prefs::Prefs,
    session::{Place, Pointed, Session, Shared, device_name, off_thread},
};

/// How many Works an "@" offers at most.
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
    /// Another Work pointed at.
    Work(Pointed),
}

impl Along {
    /// What tells it from the others.
    pub(crate) fn key(&self) -> String {
        match self {
            Along::File(file) => format!("file {}", file.display()),
            Along::Work(at) => format!("work {} {}", at.home.display(), at.work.0),
        }
    }

    /// What it is called: a file's own name, or a Work's request.
    pub(crate) fn name(&self) -> SharedString {
        match self {
            Along::File(file) => file
                .file_name()
                .map_or_else(|| file.to_string_lossy(), |name| name.to_string_lossy())
                .into_owned()
                .into(),
            Along::Work(at) => at.title.clone(),
        }
    }
}

/// One Work among every computer's: the host it is on, and the Work as that host last said.
#[derive(Clone, PartialEq)]
pub(crate) struct Listed {
    pub host: Session,
    pub work: WorkSummary,
}

impl Listed {
    /// What tells it from every other Work on screen: two hosts may give two Works one id.
    pub(crate) fn key(&self) -> (PathBuf, WorkId) {
        (self.host.place().home().clone(), self.work.id.clone())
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

/// Every host this device sees. `Copy`: made once, by the screen that shows them.
#[derive(Clone, Copy)]
pub(crate) struct Desk {
    sessions: Signal<Vec<Session>>,
    /// The folder of the host the Line speaks to: the open Work's, or with none open the one
    /// the next Work will run on.
    shown: Signal<PathBuf>,
    /// The one Line and the one toast, which every session has in common.
    shared: Shared,
    /// Whether the settled Works are unfolded, and whether the inbox shows beside the open Work.
    unfolded: Signal<bool>,
    side: Signal<bool>,
    home: Stored<PathBuf>,
    /// Whether the first host is on this machine: a computer's, unless it was told to be only
    /// a device (`TERN_REMOTE`).
    own: bool,
    /// Whether a code for one more host is being tried.
    pairing: Signal<bool>,
    /// How starting the host on this machine goes, when there is none.
    starting: Signal<Starting>,
    prefs: Prefs,
    /// What the desk was made under: sessions made later, and tasks begun by a press, last as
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
            sessions: signal(vec![Session::start(first, shared)]),
            shown: signal(home.clone()),
            shared,
            unfolded: signal(false),
            side: signal(true),
            home: stored(home.clone()),
            own,
            pairing: signal(false),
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
        desk.look();
        spawn(async move {
            loop {
                timer(LOOKS).await;
                desk.look();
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

    fn first(&self) -> Session {
        self.sessions.with_untracked(|all| all[0])
    }

    /// The host on this machine, if this device is its screen.
    pub(crate) fn own(&self) -> Option<Session> {
        self.own.then(|| self.first())
    }

    /// The devices that see the host on this machine, without the screens of the computers
    /// this one sees too: each of those is listed once, as a computer.
    pub(crate) fn devices(&self) -> Vec<tern_proto::Device> {
        let Some(own) = self.own() else { return Vec::new() };
        let computers: Vec<_> = self.sessions.with(|all| all.iter().filter_map(Session::screen).collect());
        own.devices().into_iter().filter(|device| !computers.contains(&device.id)).collect()
    }

    /// Every host this device sees, the first first.
    pub(crate) fn sessions(&self) -> Vec<Session> {
        self.sessions.get()
    }

    /// Whether this device sees more than one host: only then is a Work said to be on one.
    pub(crate) fn several(&self) -> bool {
        self.sessions.with(|all| all.len() > 1)
    }

    /// The host the Line speaks to.
    pub(crate) fn current(&self) -> Session {
        let shown = self.shown.get();
        self.sessions.with(|all| all.iter().copied().find(|session| *session.place().home() == shown).unwrap_or(all[0]))
    }

    /// Has the Line speak to another host. With a Work open the Line is that Work's, so this
    /// is for when none is.
    pub(crate) fn show(&self, session: &Session) {
        self.shown.set(session.place().home().clone());
    }

    /// What goes with what is said next: the files attached, then the Works pointed at.
    pub(crate) fn along(&self) -> Vec<Along> {
        let files = self.shared.attached().into_iter().map(Along::File);
        files.chain(self.shared.pointed().into_iter().map(Along::Work)).collect()
    }

    /// Takes off one of them, by its key.
    pub(crate) fn take_off(&self, key: &str) {
        for thing in self.along().into_iter().filter(|thing| thing.key() == key) {
            match thing {
                Along::File(file) => self.shared.detach(&file),
                Along::Work(gone) => self.shared.keep_pointed(|at| *at != gone),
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

    /// The Works an "@" being typed may mean: those of any host this device sees whose request
    /// has what is typed after it, the ones that moved last first. Not the Work that is open,
    /// and not one already pointed at.
    pub(crate) fn offers(&self) -> Vec<Listed> {
        let draft = self.draft().get();
        let Some(asked) = asked_for(&draft).map(str::to_lowercase) else { return Vec::new() };
        let pointed = self.shared.pointed();
        let offered = |listed: &Listed| {
            let home = listed.host.place().home().clone();
            let taken = pointed.iter().any(|at| at.home == home && at.work == listed.work.id);
            !taken && !listed.host.is_open(&listed.work.id) && listed.work.title.to_lowercase().contains(&asked)
        };
        self.works().into_iter().filter(offered).take(OFFERED).collect()
    }

    /// What a computer is called to an agent on another: the name its owner gave it.
    fn called(&self, host: &Session) -> SharedString {
        let own = || host.settings().map(|settings| settings.name).filter(|name| !name.is_empty());
        match host.elsewhere() {
            true => host.host_name().unwrap_or_else(|| "another computer".into()),
            false => own().unwrap_or_else(device_name).into(),
        }
    }

    /// Points what is said next at one of the Works offered: the "@" and what was typed after
    /// it leave the Line, and the Work goes with what is said.
    pub(crate) fn point_at(&self, offered: &Listed) {
        let draft = self.draft().get_untracked();
        if asked_for(&draft).is_some() {
            let kept = draft.rfind('@').map_or(draft.as_str(), |at| &draft[..at]);
            self.draft().set(kept.to_owned());
        }
        let place = offered.host.place();
        self.shared.point(Pointed {
            home: place.home().clone(),
            work: offered.work.id.clone(),
            title: offered.work.title.clone().into(),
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
    /// "/" offers commands or an "@" offers Works.
    pub(crate) fn take_first(&self) -> bool {
        if let Some(command) = untracked(|| self.commands()).into_iter().next() {
            self.use_command(&command.name);
            return true;
        }
        self.point_at_first()
    }

    /// Points at the first Work offered, if any is: what Return does while an "@" offers some.
    pub(crate) fn point_at_first(&self) -> bool {
        let first = untracked(|| self.offers()).into_iter().next();
        first.map(|offered| self.point_at(&offered)).is_some()
    }

    /// Every host's Works as one list, the one that moved last first.
    pub(crate) fn works(&self) -> Vec<Listed> {
        let of = |host: Session| host.works().into_iter().map(move |work| Listed { host, work });
        let mut all: Vec<Listed> = self.sessions.get().into_iter().flat_map(of).collect();
        // Each host's own order is kept among Works that moved in the same moment.
        all.sort_by_key(|listed| std::cmp::Reverse(listed.work.updated_ms));
        all
    }

    pub(crate) fn has_works(&self) -> bool {
        self.sessions.get().iter().any(Session::has_works)
    }

    /// The Works that moved last on any host, the latest first: at most `most` of them.
    pub(crate) fn recent_works(&self, most: usize) -> Vec<Listed> {
        let mut all = self.works();
        all.truncate(most);
        all
    }

    /// Opens `work` of the host whose folder on this device is `home`, as pressing its row
    /// does, unless it is open already.
    pub(crate) fn open(&self, home: &std::path::Path, work: &WorkId) {
        let host = self.sessions.get_untracked().into_iter().find(|session| session.place().home() == home);
        if let Some(host) = host.filter(|host| !host.open_work().is_some_and(|open| open.id == *work)) {
            self.toggle(&host, work);
        }
    }

    /// Opens `work` of `host`, or closes it if it is the open one. One Work is open at a time
    /// whatever the number of hosts, and the Line then speaks to its host.
    pub(crate) fn toggle(&self, host: &Session, work: &WorkId) {
        // As one change: the pane goes from one Work to the other, with no moment of neither.
        batch(|| {
            for other in self.sessions.get_untracked() {
                if other != *host {
                    other.close_work();
                }
            }
            self.show(host);
            host.toggle(work);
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

    fn has(&self, folder: &PathBuf) -> bool {
        self.sessions.with_untracked(|all| all.iter().any(|session| session.place().home() == folder))
    }

    /// Looks at the folders kept for other hosts. One this device is paired with and has no
    /// session for gets one: a computer that paired with this one's host while the app ran.
    /// A host that has let this device go leaves the list, and its folder goes with it.
    fn look(&self) {
        for folder in self.home.with(|home| tern_link::others(home)) {
            if tern_link::paired(&folder) && !self.has(&folder) {
                let shared = self.shared;
                let session = self.owner.run(|| Session::start(Place::Elsewhere { home: folder, code: None }, shared));
                self.sessions.update(|all| all.push(session));
            }
        }
        let let_go: Vec<Session> = self.sessions.with_untracked(|all| {
            all.iter().skip(1).copied().filter(|session| session.paired() == Some(false)).collect()
        });
        for session in let_go {
            let name = session.host_name_kept().unwrap_or_else(|| "A computer".into());
            self.remove(&session);
            self.current().say(format!("{name} no longer shares its Works with this device."));
        }
    }

    /// Stops seeing a host that is not this device's first: its session ends, and what was
    /// kept for it is deleted. The host goes on trusting this device until it is removed there.
    pub(crate) fn remove(&self, session: &Session) {
        let folder = session.place().home().clone();
        if *self.first().place().home() == folder {
            return;
        }
        // A computer that paired both ways is one computer to a person: its own screen stops
        // seeing this one's Works as this one stops seeing its.
        if let (Some(own), Some(screen)) = (self.own(), session.screen()) {
            own.remove_device(&screen);
        }
        session.end();
        self.sessions.update(|all| all.retain(|kept| *kept.place().home() != folder));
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
    pub(crate) fn forget(&self, session: &Session) {
        if *session == self.first() {
            session.unpair();
        } else {
            self.remove(session);
        }
    }

    /// Has the Line speak to the host kept in `folder`, if there is one.
    pub(crate) fn show_kept(&self, folder: &std::path::Path) {
        if self.has(&folder.to_path_buf()) {
            self.shown.set(folder.to_path_buf());
        }
    }

    /// Pairs this device with one more host, by the code that host's own screen shows. A
    /// computer that is a host brings its own: the two then see each other's Works. A device
    /// with no host yet takes it as its first. How it went is said on whichever host is on
    /// screen; a host that was added goes on screen itself.
    pub(crate) fn add(&self, code: &str) {
        let first = self.first();
        if !self.own && !first.has_host() {
            self.show(&first);
            return first.try_code(code);
        }
        let (desk, code, home, hosts) = (*self, code.trim().to_owned(), self.home.get(), self.own);
        self.pairing.set(true);
        let pairs = async move {
            let joined = off_thread(move || tern_client::join(&home, &code, &device_name(), hosts)).await;
            desk.pairing.set(false);
            match joined {
                Some(Ok(joined)) => {
                    desk.look();
                    desk.show_kept(&joined.folder);
                    let name = joined.name.unwrap_or_else(|| "The other computer".to_owned());
                    let says = if hosts {
                        format!("{name} and this computer now see each other\u{2019}s Works.")
                    } else {
                        format!("This device now sees {name}.")
                    };
                    desk.current().say(says);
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
    fn an_at_that_begins_a_word_and_ends_what_is_typed_asks_for_a_work() {
        assert_eq!(asked_for("@"), Some(""));
        assert_eq!(asked_for("Do the same as @Buil"), Some("Buil"));
        assert_eq!(asked_for("line one\n@ti"), Some("ti"));
        // An address has its "@" inside a word, and a space ends the asking.
        assert_eq!(asked_for("write to ada@example.com"), None);
        assert_eq!(asked_for("@Build the"), None);
        assert_eq!(asked_for("no at here"), None);
    }
}
