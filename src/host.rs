use std::{collections::HashMap, path::PathBuf, rc::Rc, time::Duration};

use gannet_client::{Client, Link, Printed, Said, Step, Update};
use gannet_link::{Given, Invitation};
use gannet_proto::{
    AgentCommand, AgentOffer, AgentOption, Base, Branches, Branching, Brought, Call, Canvas, CanvasFocus, CanvasScope,
    Chosen, Computer, Device, DeviceId, FolderListing, Found, FoundFile, GitHubDetail, GitHubList, HandedFile,
    HostActivity, HostId, HostSettings, InvokeRole, KeptFolder, Key, Opener, Patched, Permissions, Project, ProjectId,
    QuestionAnswer, Quote, Request, RoleOffer, RoleSpec, Saying, SessionId, SessionState, SessionSummary, SharedConfig,
    ShownFile,
};
use nsh_core::{
    file_dialog::OpenDialog,
    platform::{Idiom, Lifecycle},
    prelude::*,
    time::unix_ms,
};

use crate::{
    drafts::{Drafts, LineOf, Unsent},
    looking::Looking,
    simulator::Simulators,
    terminal::{Shells, Start},
    timeline::{self, Block, Folds, Going, Now},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    Here(PathBuf),
    Elsewhere { home: PathBuf, code: Option<String> },
}

pub(crate) fn device_name() -> String {
    gannet_link::machine_name().unwrap_or_else(|| {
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

pub(crate) fn this_computer() -> &'static str {
    if cfg!(target_os = "macos") {
        "This Mac"
    } else if cfg!(windows) {
        "This PC"
    } else {
        "This computer"
    }
}

pub(crate) fn this_device() -> &'static str {
    match (idiom() == Idiom::Pad, cfg!(target_os = "ios")) {
        (false, _) => "phone",
        (true, true) => "iPad",
        (true, false) => "tablet",
    }
}

impl Place {
    pub(crate) fn home(&self) -> &PathBuf {
        match self {
            Place::Here(home) | Place::Elsewhere { home, .. } => home,
        }
    }

    pub(crate) fn host(&self) -> gannet_client::Host {
        match self {
            Place::Here(home) => gannet_client::Host::Here(home.clone()),
            Place::Elsewhere { home, code } => {
                gannet_client::Host::Linked { home: home.clone(), code: code.clone(), name: device_name() }
            }
        }
    }
}

pub(crate) async fn off_thread<T: Send + 'static>(session: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (done, made) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || drop(done.send(session())));
    made.await.ok()
}

fn from_home(path: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    match path.strip_prefix(home).filter(|_| !home.is_empty()) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with(['/', '\\']) => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

fn folder_name(file: &std::path::Path) -> String {
    file.parent()
        .and_then(|folder| folder.file_name())
        .map_or_else(|| "this device".to_owned(), |folder| folder.to_string_lossy().into_owned())
}

const OFFER_LASTS: Duration = Duration::from_secs(5 * 60);
const TICK: Duration = Duration::from_secs(20);
const TROUBLE_SHOWS: Duration = Duration::from_secs(5);
const LOOK_AGAIN: Duration = Duration::from_millis(400);
const LOOK_AFTER: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shown {
    pub session: SessionId,
    pub loaded: bool,
    pub openers: Vec<Opener>,
    pub opener: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Files {
    pub session: SessionId,
    pub from: Option<String>,
    pub files: Vec<HandedFile>,
    pub attached: bool,
}

impl Files {
    fn asks(&self) -> Call {
        let session = self.session.clone();
        if self.attached { Call::Attached { session } } else { Call::Files { session } }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Saved {
    Saving,
    At(PathBuf),
    Failed,
}

pub(crate) fn downloads() -> PathBuf {
    if let Some(named) = std::env::var_os("GANNET_DOWNLOADS") {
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

fn where_they_are(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|file| file.to_string_lossy().into_owned()).collect()
}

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
            "Gannet has installed no agents here to update. Install one in Settings, under Agent.".to_owned()
        }
        [] => "The agents Gannet installed are up to date.".to_owned(),
        brought => format!("Updated {}.", brought.join(" and ")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pictures {
    pub all: Vec<(SharedString, SharedString)>,
    pub first: usize,
    /// The session whose conversation shows them, where they can be quoted.
    pub said_in: Option<SessionId>,
}

/// A session the words sent name, to go along with them: the home of the host it is on, how that
/// host is reached, and what that computer is called.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    pub home: PathBuf,
    pub session: SessionId,
    pub host: gannet_client::Host,
    pub on: SharedString,
}

/// What was said and is on its way to the host, kept to be put back in the Line it was said in
/// if it is not sent, with where the new session it starts was to work.
struct Outgoing {
    line: LineOf,
    said: Unsent,
    branching: Option<Branching>,
}

#[derive(Clone, Copy)]
pub(crate) struct Shared {
    pictures: Signal<Option<Pictures>>,
    drafts: Drafts,
    trouble: Signal<Option<SharedString>>,
    sending: Signal<bool>,
    side_by_side: Signal<Option<bool>>,
    wrap_lines: Signal<Option<bool>>,
    changes_full_screen: Signal<bool>,
}

impl Shared {
    pub(crate) fn new() -> Self {
        Self {
            pictures: signal(None),
            drafts: Drafts::new(),
            trouble: signal(None),
            sending: signal(false),
            side_by_side: signal(None),
            wrap_lines: signal(None),
            changes_full_screen: signal(false),
        }
    }

    pub(crate) fn drafts(&self) -> Drafts {
        self.drafts
    }

    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.trouble.get()
    }
}

/// The plan open to read whole: one the session keeps, else the one its agent asks to carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reviewing {
    session: SessionId,
    kept: Option<SharedString>,
}

/// A plan open to read whole, with the request that asks to carry it out, while it asks.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reviewed {
    pub session: SessionId,
    pub plan: SharedString,
    pub asks: Option<Request>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tunnel {
    pub remote: u16,
    pub local: u16,
}

/// A linked file (such as an Antigravity artifact or workspace file) open to display in Gannet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedFile {
    pub session: SessionId,
    pub path: String,
    pub name: SharedString,
    pub loaded: Option<ShownFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Background {
    pub session: SessionId,
    pub task: Option<String>,
    pub printed: Option<Printed>,
}

/// Opens the way to the host again when Gannet comes back from the background or a sleep, and tells
/// the host whenever Gannet comes to the front, so it looks at once for work merged meanwhile.
fn awake_on_return(client: Stored<Client>, ended: Signal<bool>) {
    let (away, behind) = (stored(false), stored(false));
    effect(move || {
        if ended.get_untracked() {
            return;
        }
        match lifecycle() {
            Lifecycle::Background => {
                away.with(|away| *away = true);
                behind.with(|behind| *behind = true);
            }
            Lifecycle::Inactive => behind.with(|behind| *behind = true),
            Lifecycle::Active => {
                if away.replace(false) {
                    client.with(|client| client.awake());
                }
                if behind.replace(false) {
                    client.with(|client| client.ask(Call::InFront {}));
                }
            }
        }
    });
    effect(move || {
        if !ended.get_untracked() && wake_count() > 0 {
            client.with(|client| client.awake());
        }
    });
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct GitHubCache {
    pub list: Option<GitHubList>,
    pub detail: Option<GitHubDetail>,
    /// Cached PR/issue details keyed by `(repo_slug_lowercase, kind, number)` for instant switching.
    pub details: HashMap<(String, gannet_proto::GitHubKind, u64), GitHubDetail>,
    /// The item currently targeted by the detail pane, used to ignore stale responses.
    pub detail_target: Option<(String, gannet_proto::GitHubKind, u64)>,
    /// The list is on its way; what was listed before stays until it comes.
    pub list_loading: bool,
    /// The pull request or issue opened is on its way.
    pub detail_loading: bool,
    /// What was asked of GitHub for the pull request shown, until GitHub has done it or refused;
    /// none once the GitHub view turns to another page, which then takes no answer to it.
    pub asked: Option<GitHubAct>,
    /// Cached failing CI logs keyed by `(commit_sha, check_name, url)`.
    pub check_logs: HashMap<(String, String, String), String>,
    /// Inline error messages for checks whose logs could not be fetched, keyed by `(commit_sha, check_name, url)`.
    pub check_log_errors: HashMap<(String, String, String), String>,
    /// The check whose failure log is currently being fetched.
    pub check_log_loading: Option<(String, String, String)>,
    /// Cached changed files and diffs for a PR, keyed by `(repo_slug, pr_number, head_sha)`.
    pub pull_files: HashMap<(String, u64, String), Vec<gannet_proto::PullFile>>,
    /// Inline error messages when changed files could not be fetched, keyed by `(repo_slug, pr_number, head_sha)`.
    pub pull_files_errors: HashMap<(String, u64, String), String>,
    /// The PR whose changed files are currently being fetched.
    pub pull_files_loading: Option<(String, u64, String)>,
}

impl GitHubCache {
    pub(crate) fn detail_key(detail: &GitHubDetail) -> (String, gannet_proto::GitHubKind, u64) {
        match detail {
            GitHubDetail::Pull(p) => {
                (p.summary.repo.to_lowercase(), gannet_proto::GitHubKind::PullRequest, p.summary.number)
            }
            GitHubDetail::Issue(i) => {
                (i.summary.repo.to_lowercase(), gannet_proto::GitHubKind::Issue, i.summary.number)
            }
        }
    }

    pub(crate) fn target_matches(&self, key: &(String, gannet_proto::GitHubKind, u64)) -> bool {
        match &self.detail_target {
            None => true,
            Some((repo, kind, number)) => {
                *kind == key.1 && *number == key.2 && (repo.is_empty() || key.0.is_empty() || *repo == key.0)
            }
        }
    }

    pub(crate) fn remember_detail(&mut self, detail: &GitHubDetail) -> (String, gannet_proto::GitHubKind, u64) {
        let key = Self::detail_key(detail);
        if self.details.len() >= 32 && !self.details.contains_key(&key) {
            self.details.clear();
        }
        self.details.insert(key.clone(), detail.clone());
        key
    }
}

/// What the GitHub view asks GitHub to do with the pull request or issue it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitHubAct {
    Merge,
    DeleteBranch,
    Revert,
    Comment,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Fleeting {
    saying: Option<String>,
    busy: Option<String>,
}

const STARTING_ID: &str = "__starting__";

#[derive(Clone, PartialEq)]
struct PendingStart {
    /// Set once the host answers with `Update::Started(id)`, until `Update::Sessions` includes `id`.
    session: Option<SessionId>,
    summary: SessionSummary,
    /// False once the person left it before the host answered: it is no longer drawn, another
    /// session still cannot start until it is answered, and once answered it does not pull them
    /// back to it.
    shown: bool,
}

/// Applies `Update::Started(session)` to any pending optimistic start, returning whether the UI
/// should open `session`.
///
/// When the person already left the starting session (`shown == false`), the pending start is
/// cleared without pulling them back to `session`.
fn resolve_started(starting: &mut Option<PendingStart>, session: &SessionId, known: bool) -> bool {
    let follow = starting.as_ref().is_none_or(|pending| pending.shown);
    if !follow || known {
        *starting = None;
    } else if let Some(pending) = starting {
        pending.session = Some(session.clone());
        pending.summary.id = session.clone();
    }
    follow
}

#[derive(Clone, Copy)]
pub(crate) struct Host {
    link: Signal<Link>,
    sessions: Signal<Vec<SessionSummary>>,
    projects: Signal<Vec<Project>>,
    chosen: Signal<Vec<ProjectId>>,
    agent: Signal<Option<String>>,
    branching: Signal<Option<Branching>>,
    branches: Signal<Option<Branches>>,
    chooses_branches: Signal<bool>,
    github: Signal<GitHubCache>,
    adding: Signal<bool>,
    listing: Signal<Option<FolderListing>>,
    /// The folders where the agents' own apps kept sessions not brought in yet, once asked.
    kept: Signal<Option<Vec<KeptFolder>>>,
    found: Signal<Option<Found>>,
    patched: Signal<Option<Patched>>,
    steps: Signal<HashMap<SessionId, Vec<Step>>>,
    fleeting: Signal<HashMap<SessionId, Fleeting>>,
    sent_along: Signal<HashMap<SessionId, timeline::Attached>>,
    /// The stretches of each session's work the person opened to their steps or folded, by their
    /// place in its conversation.
    unfolded: Stored<HashMap<SessionId, Signal<Folds>>>,
    background: Signal<Option<Background>>,
    /// The session whose results are listed on a sheet (touch screens; see `screens::tray`).
    tray: Signal<Option<SessionId>>,
    pictures: Signal<Option<Pictures>>,
    open: Signal<Option<SessionId>>,
    /// Optimistic summary shown while a newly submitted session is starting, so the composer does
    /// not flash back to the empty start page before `Update::Started` and `Update::Sessions` land.
    starting: Signal<Option<PendingStart>>,
    drafts: Drafts,
    trouble: Signal<Option<SharedString>>,
    sending: Signal<bool>,
    outgoing: Stored<HashMap<Said, Outgoing>>,
    /// Sessions messaged directly via [`Host::send_to`] (e.g., from the Right Stage) or follow-up
    /// sends to an existing session via [`Host::send`] whose `Update::Started` response must not
    /// hijack the main open session.
    quiet_sends: Stored<Vec<SessionId>>,
    side_by_side: Signal<Option<bool>>,
    wrap_lines: Signal<Option<bool>>,
    changes_full_screen: Signal<bool>,
    shown: Signal<Option<Shown>>,
    /// The plan open to read whole.
    reviewing: Signal<Option<Reviewing>>,
    /// A linked file open to display in Gannet.
    opened_file: Signal<Option<OpenedFile>>,
    files: Signal<Option<Files>>,
    saved: Signal<HashMap<(SessionId, bool, String), Saved>>,
    place: Stored<Place>,
    elsewhere: bool,
    settings: Signal<Option<HostSettings>>,
    checking_agents: Signal<bool>,
    updating: Signal<Option<(Vec<AgentOffer>, bool)>>,
    permissions: Signal<Option<Permissions>>,
    looking: Signal<Option<Looking>>,
    asking: Signal<bool>,
    activity: Signal<HostActivity>,
    /// Whether the host pushes its news to this device itself, from the push token it was given.
    pushes: Signal<bool>,
    host_name: Signal<Option<SharedString>>,
    home: Signal<Option<String>>,
    shows_screen: Signal<bool>,
    devices: Signal<Vec<Device>>,
    computers: Signal<Vec<Computer>>,
    invited: Signal<Option<Invitation>>,
    pairing: Signal<String>,
    arrived: Signal<Option<String>>,
    trying: Signal<bool>,
    now_ms: Signal<f64>,
    tunnels: Signal<Vec<Tunnel>>,
    client: Stored<Client>,
    shells: Shells,
    simulators: Simulators,
    canvases: Signal<Vec<Canvas>>,
    canvas_arrived: Signal<Option<(CanvasScope, String, String, CanvasFocus, u64)>>,
    role_invoked: Signal<Option<(SessionId, SessionId, String, u64)>>,
    ended: Signal<bool>,
    owner: Owner,
}

impl PartialEq for Host {
    fn eq(&self, other: &Self) -> bool {
        self.place().home() == other.place().home()
    }
}

impl Host {
    pub(crate) fn start(place: Place, shared: Shared) -> Self {
        let (heard, mut updates) = tokio::sync::mpsc::unbounded_channel();
        let elsewhere = matches!(place, Place::Elsewhere { .. });
        let client = Client::connect(place.host(), move |update| {
            let _ = heard.send(update);
        });
        let client = stored(client);
        let host = Self {
            shells: Shells::new(client),
            simulators: Simulators::new(client),
            canvases: signal(Vec::new()),
            canvas_arrived: signal(None),
            role_invoked: signal(None),
            link: signal(Link::Connecting),
            sessions: signal(Vec::new()),
            projects: signal(Vec::new()),
            chosen: signal(Vec::new()),
            agent: signal(None),
            branching: signal(None),
            branches: signal(None),
            chooses_branches: signal(false),
            github: signal(GitHubCache::default()),
            adding: signal(false),
            listing: signal(None),
            kept: signal(None),
            found: signal(None),
            patched: signal(None),
            steps: signal(HashMap::new()),
            fleeting: signal(HashMap::new()),
            sent_along: signal(HashMap::new()),
            unfolded: stored(HashMap::new()),
            background: signal(None),
            tray: signal(None),
            pictures: shared.pictures,
            open: signal(None),
            drafts: shared.drafts,
            trouble: shared.trouble,
            sending: shared.sending,
            outgoing: stored(HashMap::new()),
            quiet_sends: stored(Vec::new()),
            starting: signal(None),
            side_by_side: shared.side_by_side,
            wrap_lines: shared.wrap_lines,
            changes_full_screen: shared.changes_full_screen,
            shown: signal(None),
            reviewing: signal(None),
            opened_file: signal(None),
            files: signal(None),
            saved: signal(HashMap::new()),
            place: stored(place),
            elsewhere,
            settings: signal(None),
            checking_agents: signal(false),
            updating: signal(None),
            permissions: signal(None),
            looking: signal(None),
            asking: signal(false),
            activity: signal(HostActivity::default()),
            pushes: signal(false),
            host_name: signal(None),
            home: signal(None),
            shows_screen: signal(false),
            devices: signal(Vec::new()),
            computers: signal(Vec::new()),
            invited: signal(None),
            pairing: signal(String::new()),
            arrived: signal(None),
            trying: signal(false),
            now_ms: signal(unix_ms()),
            tunnels: signal(Vec::new()),
            client,
            ended: signal(false),
            owner: Owner::current(),
        };
        spawn(async move {
            while let Some(update) = updates.recv().await {
                if host.ended.get_untracked() {
                    break;
                }
                host.hear(update);
            }
        });
        spawn(async move {
            loop {
                timer(TICK).await;
                if host.ended.get_untracked() {
                    break;
                }
                host.now_ms.set(unix_ms());
            }
        });
        awake_on_return(client, host.ended);
        host.ask_branches_when_chosen();
        host
    }

    pub(crate) fn trying(&self) -> bool {
        self.trying.get()
    }

    pub(crate) fn place(&self) -> Place {
        self.place.get()
    }

    pub(crate) fn screen(&self) -> Option<DeviceId> {
        gannet_link::screen_of(self.place().home())
    }

    pub(crate) fn unpair(&self) {
        self.client.with(|client| client.forget());
    }

    pub(crate) fn end(&self) {
        self.ended.set(true);
        self.client.with(|client| {
            client.forget();
            client.close();
        });
        self.forget();
    }

    pub(crate) fn opened(&self, code: String) {
        match self.link.get_untracked() {
            Link::Unpaired => self.try_code(&code),
            Link::Connecting => self.arrived.set(Some(code)),
            _ if self.elsewhere => self.say("This device already has a host, and keeps it."),
            _ => self.say("That pairing code is for another device. Open it there."),
        }
    }

    fn forget(&self) {
        batch(|| {
            self.sessions.set(Vec::new());
            self.projects.set(Vec::new());
            self.chosen.set(Vec::new());
            self.agent.set(None);
            self.branching.set(None);
            self.branches.set(None);
            self.chooses_branches.set(false);
            self.github.set(GitHubCache::default());
            self.adding.set(false);
            self.listing.set(None);
            self.found.set(None);
            self.patched.set(None);
            self.steps.set(HashMap::new());
            self.fleeting.set(HashMap::new());
            self.sent_along.set(HashMap::new());
            self.unfolded.with(HashMap::clear);
            self.background.set(None);
            self.tray.set(None);
            self.open_as(None);
            self.starting.set(None);
            self.outgoing.with(HashMap::clear);
            self.shown.set(None);
            self.reviewing.set(None);
            self.opened_file.set(None);
            self.files.set(None);
            self.saved.set(HashMap::new());
            self.settings.set(None);
            self.checking_agents.set(false);
            self.updating.set(None);
            self.permissions.set(None);
            self.looking.set(None);
            self.asking.set(false);
            self.activity.set(HostActivity::default());
            self.pushes.set(false);
            self.host_name.set(None);
            self.home.set(None);
            self.shows_screen.set(false);
            self.devices.set(Vec::new());
            self.computers.set(Vec::new());
            self.invited.set(None);
            self.tunnels.set(Vec::new());
        });
    }

    fn hear(&self, update: Update) {
        match update {
            Update::Link(link) => {
                let back = link == Link::Connected;
                if back {
                    self.shells.connected();
                    self.simulators.connected();
                    self.look_settings();
                }
                let known = link != Link::Connecting;
                let let_go = link == Link::Unpaired;
                if !back {
                    // Whatever the computer's system was asking may be answered before the link is back.
                    self.asking.set(false);
                    self.activity.set(HostActivity::default());
                }
                self.link.set(link);
                if let_go {
                    self.forget();
                    gannet_link::ask_leave_to_look();
                }
                self.trying.set(false);
                if known && let Some(code) = self.arrived.get_untracked() {
                    self.arrived.set(None);
                    self.opened(code);
                }
                if back && let Some(shown) = self.shown.get_untracked() {
                    self.ask(Call::Open { session: shown.session });
                }
                if back && let Some(files) = self.files.get_untracked() {
                    self.ask(files.asks());
                }
                if back && self.looking.with_untracked(Option::is_some) {
                    self.looking.update(|looking| looking.iter_mut().for_each(Looking::lost));
                    self.look();
                }
                if back {
                    self.ask(Call::Settings {});
                    self.ask(Call::Computers {});
                    if let Some(session) = self.open.get_untracked()
                        && self.sent_along.with_untracked(|all| all.contains_key(&session))
                    {
                        self.ask(Call::Attached { session });
                    }
                }
            }
            Update::Host(name) => self.host_name.set(Some(name.into())),
            Update::Home(home) => self.home.set(Some(home)),
            Update::ShowsScreen(shows) => self.shows_screen.set(shows),
            Update::ChoosesBranches(chooses) => self.chooses_branches.set(chooses),
            Update::Sessions(sessions) => {
                self.now_ms.set(unix_ms());
                let ended = |sessions: &Vec<SessionSummary>| {
                    sessions
                        .iter()
                        .filter(|session| matches!(session.state, SessionState::Done | SessionState::Stopped))
                        .count()
                };
                let more = ended(&sessions) > self.sessions.with_untracked(ended);
                let writing = |id: &SessionId| {
                    sessions.iter().any(|session| session.id == *id && session.state == SessionState::Running)
                };
                let known = |id: &SessionId| sessions.iter().any(|session| session.id == *id);
                if self.fleeting.with_untracked(|all| all.keys().any(|id| !writing(id))) {
                    self.fleeting.update(|all| all.retain(|id, _| writing(id)));
                }
                if self.steps.with_untracked(|all| all.keys().any(|id| !known(id))) {
                    self.steps.update(|all| all.retain(|id, _| known(id)));
                }
                if self.sent_along.with_untracked(|all| all.keys().any(|id| !known(id))) {
                    self.sent_along.update(|all| all.retain(|id, _| known(id)));
                }
                if self.saved.with_untracked(|all| all.keys().any(|(id, _, _)| !known(id))) {
                    self.saved.update(|all| all.retain(|(id, _, _), _| known(id)));
                }
                self.unfolded.with(|all| all.retain(|id, _| known(id)));
                let started_known = self.starting.with_untracked(|starting| {
                    starting.as_ref().and_then(|pending| pending.session.as_ref()).is_some_and(known)
                });
                batch(|| {
                    if started_known {
                        self.starting.set(None);
                    }
                    self.sessions.set(sessions);
                });
                if more {
                    self.ask(Call::Settings {});
                }
            }
            Update::Projects(projects) => self.heard_projects(projects),
            Update::Steps { session, steps } => batch(|| {
                self.fleeting.update(|all| {
                    if let Some(now) = all.get_mut(&session) {
                        now.saying = None;
                    }
                });
                self.steps.update(|all| drop(all.insert(session, steps)));
            }),
            Update::Message { session, .. } => self.fleeting.update(|all| drop(all.remove(&session))),
            Update::Printed(printed) => {
                let shown = |open: &Option<Background>| {
                    open.as_ref().is_some_and(|open| {
                        open.session == printed.session && open.task.as_deref() == Some(printed.task.as_str())
                    })
                };
                if self.background.with_untracked(shown) {
                    self.background.update(|open| {
                        if let Some(open) = open {
                            open.printed = Some(printed);
                        }
                    });
                }
            }
            Update::Saying { session, text } => {
                self.fleeting.update(|all| all.entry(session).or_default().saying = Some(text))
            }
            Update::Busy { session, text: Some(text) } => {
                self.fleeting.update(|all| all.entry(session).or_default().busy = Some(text))
            }
            Update::Busy { session, text: None } => self.fleeting.update(|all| {
                if let Some(now) = all.get_mut(&session) {
                    now.busy = None;
                }
            }),
            Update::Started(session) => {
                let quiet = self
                    .quiet_sends
                    .with(|all| all.iter().position(|id| id == &session).map(|at| all.remove(at)).is_some());
                if !quiet {
                    batch(|| {
                        let known = self.sessions.with_untracked(|all| all.iter().any(|s| s.id == session));
                        let mut follow = true;
                        if self.starting.with_untracked(Option::is_some) {
                            self.starting.update(|starting| {
                                follow = resolve_started(starting, &session, known);
                            });
                        }
                        if follow {
                            self.open_as(Some(session));
                            self.drafts.fork_opened();
                        }
                    });
                }
            }
            Update::Sent { .. } | Update::Delivery { .. } => {}
            Update::Taken(said) => {
                if let Some(outgoing) = self.outgoing.with(|all| all.remove(&said))
                    && let Some(session) = outgoing.line.1
                {
                    self.quiet_sends.with(|all| all.push(session));
                }
            }
            Update::Unsent { said, why } => {
                if let Some(outgoing) = self.outgoing.with(|all| all.remove(&said)) {
                    self.put_back(outgoing, why);
                }
            }
            Update::Folders(listing) => self.listing.set(Some(listing)),
            Update::Kept(kept) => self.kept.set(Some(kept)),
            Update::Branches(branches) => self.branches.set(Some(branches)),
            Update::GitHubList(list) => self.github.update(|g| {
                g.list = Some(*list);
                g.list_loading = false;
            }),
            Update::GitHubDetail(detail) => self.github.update(|g| {
                if let Some(list) = &mut g.list {
                    list.freshen(&detail);
                }
                let key = g.remember_detail(&detail);
                if g.target_matches(&key) {
                    g.detail = Some(*detail);
                    g.detail_loading = false;
                }
            }),
            Update::GitHubActed(detail) => {
                if self.github.with_untracked(|g| g.asked.is_some()) {
                    self.github.update(|g| {
                        if let Some(list) = &mut g.list {
                            list.freshen(&detail);
                        }
                        let key = g.remember_detail(&detail);
                        g.detail_target = Some(key);
                        g.detail = Some(*detail);
                        g.detail_loading = false;
                        g.asked = None;
                    });
                }
            }
            Update::GitHubCheckLog { commit, check, url, log } => self.github.update(|g| {
                let key = (commit, check, url);
                g.check_log_errors.remove(&key);
                if g.check_log_loading.as_ref() == Some(&key) {
                    g.check_log_loading = None;
                }
                if g.check_logs.len() >= 16 && !g.check_logs.contains_key(&key) {
                    g.check_logs.clear();
                }
                g.check_logs.insert(key, log);
            }),
            Update::GitHubPullFiles { repo, number, head, files } => self.github.update(|g| {
                let key = (repo, number, head);
                g.pull_files_errors.remove(&key);
                if g.pull_files_loading.as_ref() == Some(&key) {
                    g.pull_files_loading = None;
                }
                if g.pull_files.len() >= 16 && !g.pull_files.contains_key(&key) {
                    g.pull_files.clear();
                }
                g.pull_files.insert(key, files);
            }),
            Update::Found(found) => self.found.set(Some(found)),
            Update::Patched(patched) => self.patched.set(Some(*patched)),
            Update::Opened { session, openers, opener } => {
                let heard = Shown { session, loaded: true, openers, opener };
                let news = |shown: &Option<Shown>| {
                    shown.as_ref().is_some_and(|shown| shown.session == heard.session && *shown != heard)
                };
                if self.shown.with_untracked(news) {
                    self.shown.set(Some(heard));
                }
            }
            Update::Devices(devices) => {
                if devices.len() > self.devices.with_untracked(Vec::len) {
                    self.invited.set(None);
                }
                let ids = |devices: &Vec<gannet_proto::Device>| {
                    devices.iter().map(|device| device.id.clone()).collect::<Vec<_>>()
                };
                if self.devices.with_untracked(ids) != ids(&devices) {
                    self.ask(Call::Computers {});
                }
                self.devices.set(devices);
            }
            Update::Invited(offered) => self.offered(offered),
            Update::Relays(_) => {}
            Update::Pushes(pushes) => self.pushes.set(pushes),
            Update::Settings(settings) => {
                self.checking_agents.set(false);
                self.heard_updating(&settings);
                self.settings.set(Some(*settings));
            }
            Update::Permissions(stand) => {
                if self.permissions.with_untracked(|now| now.as_ref() != Some(&stand)) {
                    self.permissions.set(Some(stand));
                }
            }
            Update::Picture(picture) => {
                if self.looking.with_untracked(Option::is_some) {
                    self.looking
                        .update(|looking| looking.iter_mut().for_each(|looking| looking.shown(*picture.clone())));
                    self.look_in(LOOK_AGAIN);
                }
            }
            Update::Asking(asking) => self.asking.set(asking),
            Update::Activity(activity) => self.activity.set(activity),
            Update::Terminals(_) | Update::TerminalOpened { .. } | Update::Output { .. } | Update::Copied { .. } => {
                self.shells.hear(update)
            }
            Update::Simulators(_) | Update::SimulatorPicture(_) => self.simulators.hear(update),
            Update::Canvas(canvas) => {
                let incoming = *canvas;
                let mut is_new = false;
                self.canvases.update(|list| {
                    if let Some(existing) = list
                        .iter_mut()
                        .find(|c| c.scope == incoming.scope && c.producer == incoming.producer && c.id == incoming.id)
                    {
                        *existing = incoming.clone();
                    } else {
                        is_new = true;
                        list.push(incoming.clone());
                    }
                });
                if is_new {
                    self.canvas_arrived.set(Some((
                        incoming.scope,
                        incoming.producer,
                        incoming.id,
                        incoming.focus,
                        incoming.rev,
                    )));
                }
            }
            Update::CanvasRemoved { scope, producer, id } => {
                self.canvases.update(|list| {
                    list.retain(|c| !(c.scope == scope && c.producer == producer && c.id == id));
                });
            }
            Update::RoleInvoked { parent, child, role } => {
                let next = self.role_invoked.with_untracked(|cur| cur.as_ref().map_or(1, |(_, _, _, t)| t + 1));
                self.role_invoked.set(Some((parent, child, role, next)));
            }
            Update::Reach { .. }
            | Update::Joined { .. }
            | Update::RunsJobs(_)
            | Update::JobStarted(_)
            | Update::JobStatus(_)
            | Update::JobFiles { .. } => {}
            Update::Computers(computers) => self.computers.set(computers),
            Update::Files { session, from, files } => {
                self.heard_files(Files { session, from: Some(from), files, attached: false })
            }
            Update::FileRead { session, file } => {
                let matches =
                    self.opened_file.with_untracked(|open| open.as_ref().is_some_and(|open| open.session == session));
                if matches {
                    if gannet_proto::shows_kept_pictures(&file.text)
                        && self.sent_along.with_untracked(|all| !all.contains_key(&session))
                    {
                        self.look_at_attached(&session);
                    }
                    let name = SharedString::from(file.name.clone());
                    let path = file.path.clone();
                    self.opened_file.set(Some(OpenedFile { session, path, name, loaded: Some(*file) }));
                }
            }
            Update::Attached { session, from, files } => {
                let along = timeline::Attached { from: from.clone(), files: files.clone() };
                self.sent_along.update(|all| drop(all.insert(session.clone(), along)));
                self.heard_files(Files { session, from: Some(from), files, attached: true });
            }
            Update::Refused(why) => {
                self.trying.set(false);
                self.adding.set(false);
                self.github.update(|g| {
                    g.list_loading = false;
                    g.detail_loading = false;
                    g.asked = None;
                    if let Some(key) = g.check_log_loading.take() {
                        g.check_log_errors.insert(key, why.clone());
                    }
                    if let Some(key) = g.pull_files_loading.take() {
                        g.pull_files_errors.insert(key, why.clone());
                    }
                });
                self.drafts.hold_for_fork(None);
                self.simulators.refused(&why);
                if self.looking.with_untracked(|looking| looking.as_ref().is_some_and(Looking::waiting)) {
                    let why = SharedString::from(why.clone());
                    self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.refuse(why.clone())));
                }
                if self.shown.with_untracked(|shown| shown.as_ref().is_some_and(|shown| !shown.loaded)) {
                    self.shown.set(None);
                }
                if self.files.with_untracked(|files| files.as_ref().is_some_and(|files| files.from.is_none())) {
                    self.files.set(None);
                }
                if self.opened_file.with_untracked(|open| open.as_ref().is_some_and(|open| open.loaded.is_none())) {
                    self.opened_file.set(None);
                }
                self.say(why);
            }
        }
    }

    fn heard_files(&self, heard: Files) {
        let open = |open: &Option<Files>| {
            open.as_ref().is_some_and(|open| open.session == heard.session && open.attached == heard.attached)
        };
        if self.files.with_untracked(open) {
            self.files.set(Some(heard));
        }
    }

    fn heard_projects(&self, projects: Vec<Project>) {
        if self.adding.get_untracked() {
            let known = self.projects.get_untracked();
            let new = projects.iter().find(|project| !known.iter().any(|known| known.id == project.id));
            if let Some(new) = new {
                self.chosen.update(|chosen| chosen.push(new.id.clone()));
                self.adding.set(false);
            }
        }
        self.chosen.update(|chosen| chosen.retain(|id| projects.iter().any(|project| project.id == *id)));
        self.projects.set(projects);
    }

    fn task(&self, task: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| drop(spawn(task)));
    }

    pub(crate) fn ask(&self, call: Call) -> bool {
        self.client.with(|client| client.ask(call))
    }

    pub(crate) fn say(&self, trouble: impl Into<SharedString>) {
        let trouble = trouble.into();
        self.trouble.set(Some(trouble.clone()));
        let shown = self.trouble;
        self.task(async move {
            timer(TROUBLE_SHOWS).await;
            if shown.with_untracked(|now| now.as_ref() == Some(&trouble)) {
                shown.set(None);
            }
        });
    }

    pub(crate) fn link(&self) -> Link {
        self.link.get()
    }

    pub(crate) fn connected(&self) -> bool {
        self.link.with(|link| *link == Link::Connected)
    }

    pub(crate) fn has_host(&self) -> bool {
        self.link.with(|link| *link != Link::Unpaired)
    }

    pub(crate) fn can_send(&self) -> bool {
        self.connected() && !self.sending.get() && !self.start_unanswered()
    }

    /// A session was sent for and the host has not said it started yet.
    fn start_unanswered(&self) -> bool {
        self.starting.with(|starting| starting.as_ref().is_some_and(|pending| pending.session.is_none()))
    }

    pub(crate) fn sessions(&self) -> Vec<SessionSummary> {
        self.sessions.get()
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.sessions.with(|sessions| !sessions.is_empty())
    }

    /// The names of its projects, and of those its sessions work in.
    pub(crate) fn project_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.projects.with(|all| all.iter().map(|project| project.name.clone()).collect());
        self.sessions.with(|all| names.extend(all.iter().flat_map(|session| session.projects.iter().cloned())));
        names
    }

    pub(crate) fn timeline(&self, session: &SessionSummary) -> Vec<Block> {
        let fleeting = self.fleeting.with(|all| all.get(&session.id).cloned()).unwrap_or_default();
        let now = Now {
            live: session.state == SessionState::Running,
            stopped: session.state == SessionState::Stopped,
            begun_ms: session.created_ms,
            since_ms: session.since_ms,
            saying: fleeting.saying,
            busy: fleeting.busy,
            attached: self.sent_along.with(|all| all.get(&session.id).cloned()),
            idle: matches!(session.state, SessionState::Done | SessionState::Stopped),
            forks: session.forks,
        };
        let asked = session.asked.as_ref().unwrap_or(&session.title);
        let first = timeline::Said { text: asked.clone().into(), at: session.created_ms, ..timeline::Said::default() };
        self.steps
            .with(|all| timeline::build(all.get(&session.id).map(Vec::as_slice).unwrap_or_default(), now, Some(first)))
    }

    /// The to-dos pinned over the Line, as `timeline::pinned_todos` chooses them.
    pub(crate) fn todos_of(&self, session: &SessionId, turn: bool) -> Vec<gannet_proto::Todo> {
        self.steps.with(|all| timeline::pinned_todos(all.get(session).map(Vec::as_slice).unwrap_or_default(), turn))
    }

    /// What Glance's tile of `session` shows of its work, from the steps followed so far.
    pub(crate) fn glimpse(&self, session: &SessionSummary) -> timeline::Glimpse {
        let live = session.state == SessionState::Running;
        let busy = self.fleeting.with(|all| all.get(&session.id).and_then(|now| now.busy.clone()));
        self.steps.with(|all| {
            let steps = all.get(&session.id).map(Vec::as_slice).unwrap_or_default();
            timeline::glimpse(steps, live, busy.as_deref())
        })
    }

    /// Follows the steps of `session` as they come, without opening it, as Glance's tiles do. One
    /// followed stays followed, as one opened does.
    pub(crate) fn follow(&self, session: &SessionId) {
        self.ask(Call::Watch { session: session.clone(), cursor: None });
    }

    pub(crate) fn shows_pictures(&self, session: &SessionId) -> bool {
        self.steps.with(|all| all.get(session).is_some_and(|steps| timeline::shows_pictures(steps)))
    }

    /// The stretches of the session's work the person opened to their steps or folded, by their
    /// place in its conversation: kept while other sessions are shown, so that it shows again as
    /// they left it.
    pub(crate) fn unfolded(&self, session: &SessionId) -> Signal<Folds> {
        if let Some(kept) = self.unfolded.with(|all| all.get(session).copied()) {
            return kept;
        }
        let made = self.owner.run(|| signal(Folds::default()));
        self.unfolded.with(|all| all.insert(session.clone(), made));
        made
    }

    pub(crate) fn show_pictures(
        &self,
        all: Vec<(SharedString, SharedString)>,
        first: usize,
        said_in: Option<SessionId>,
    ) {
        if !all.is_empty() {
            self.pictures.set(Some(Pictures { first: first.min(all.len() - 1), all, said_in }));
        }
    }

    pub(crate) fn pictures(&self) -> Option<Pictures> {
        self.pictures.get()
    }

    pub(crate) fn close_pictures(&self) {
        self.pictures.set(None);
    }

    /// Copies the picture at `src` to the system clipboard, calling `on_copied` once written.
    /// Inline SVG sketches are rasterized to PNG on the current card background so pasting works everywhere.
    pub(crate) fn copy_picture(&self, src: SharedString, on_copied: Rc<dyn Fn()>) {
        if cfg!(target_os = "android") {
            self.say("Copying pictures is not supported on Android.");
            return;
        }
        let host = *self;
        let src = src.to_string();
        let bg = card_rgb();
        self.task(async move {
            match off_thread(move || picture_data_uri(&src, bg)).await {
                Some(Ok(uri)) => {
                    set_clipboard_image(uri);
                    on_copied();
                }
                Some(Err(why)) => host.say(why),
                None => host.say("That picture could not be copied."),
            }
        });
    }

    /// Saves the picture (or sketch, rasterized to PNG) at `src` to downloads and, on mobile,
    /// opens the system share sheet so it can be saved to Photos or Files.
    pub(crate) fn save_picture(&self, name: SharedString, src: SharedString, on_saved: Rc<dyn Fn()>) {
        let host = *self;
        let name = name.to_string();
        let src = src.to_string();
        let bg = card_rgb();
        self.task(async move {
            let saved = off_thread(move || {
                let (bytes, ext) = picture_bytes(&src, bg)?;
                let folder = downloads();
                std::fs::create_dir_all(&folder).map_err(|why| format!("Could not prepare downloads folder: {why}"))?;
                let file_name = unique_file_name(&folder, &picture_file_name(&name, ext));
                let place = folder.join(&file_name);
                std::fs::write(&place, bytes).map_err(|why| format!("That picture could not be saved: {why}"))?;
                Ok::<_, String>((place, file_name))
            })
            .await;
            match saved {
                Some(Ok((place, file_name))) => {
                    if cfg!(any(target_os = "ios", target_os = "android")) {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(&place)).await;
                        on_saved();
                    } else {
                        on_saved();
                        host.say(format!("Saved {file_name} to {}.", folder_name(&place)));
                    }
                }
                Some(Err(why)) => host.say(why),
                None => host.say("That picture could not be saved."),
            }
        });
    }

    pub(crate) fn background(&self) -> Option<Background> {
        self.background.get()
    }

    pub(crate) fn open_background(&self, session: &SessionId) {
        self.background.set(Some(Background { session: session.clone(), task: None, printed: None }));
    }

    pub(crate) fn close_background(&self) {
        self.background.set(None);
    }

    pub(crate) fn tray(&self) -> Option<SessionId> {
        self.tray.get()
    }

    pub(crate) fn open_tray(&self, session: &SessionId) {
        self.tray.set(Some(session.clone()));
    }

    pub(crate) fn close_tray(&self) {
        self.tray.set(None);
    }

    pub(crate) fn look_at_task(&self, task: Option<String>) {
        let Some(open) = self.background.get_untracked() else { return };
        if let Some(task) = &task {
            self.ask(Call::TaskOutput { session: open.session.clone(), task: task.clone() });
        }
        let printed = open.printed.filter(|printed| Some(&printed.task) == task.as_ref());
        self.background.set(Some(Background { task, printed, ..open }));
    }

    pub(crate) fn stop_task(&self, session: &SessionId, task: &str) {
        if !self.ask(Call::StopTask { session: session.clone(), task: task.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn shells(&self) -> Shells {
        self.shells
    }

    pub(crate) fn simulators(&self) -> Simulators {
        self.simulators
    }

    pub(crate) fn all_canvases(&self) -> Vec<Canvas> {
        self.canvases.get()
    }

    pub(crate) fn canvases_for(&self, session: Option<&SessionId>) -> Vec<Canvas> {
        self.canvases.with(|list| {
            list.iter()
                .filter(|c| match &c.scope {
                    CanvasScope::Host => true,
                    CanvasScope::Session { session: scoped } => session == Some(scoped),
                })
                .cloned()
                .collect()
        })
    }

    pub(crate) fn canvas(&self, scope: &CanvasScope, producer: &str, id: &str) -> Option<Canvas> {
        self.canvases
            .with(|list| list.iter().find(|c| &c.scope == scope && c.producer == producer && c.id == id).cloned())
    }

    pub(crate) fn canvas_arrived(&self) -> Option<(CanvasScope, String, String, CanvasFocus, u64)> {
        self.canvas_arrived.get()
    }

    pub(crate) fn role_invoked(&self) -> Option<(SessionId, SessionId, String, u64)> {
        self.role_invoked.get()
    }

    pub(crate) fn roles(&self) -> Vec<RoleOffer> {
        self.settings.with(|settings| settings.as_ref().map(|s| s.roles.clone()).unwrap_or_default())
    }

    pub(crate) fn reset_role(&self, parent: &SessionId, role: &str) {
        self.client.with(|client| {
            client.ask(Call::ResetRole { session: parent.clone(), role: role.to_owned() });
        });
    }

    pub(crate) fn save_role(&self, handle: &str, role: Option<RoleSpec>) {
        self.client.with(|client| {
            client.ask(Call::SaveRole { handle: handle.to_owned(), role });
        });
    }

    /// Runs `@handle` in `session`'s sidecar with `ask`, as a role's hook offered.
    pub(crate) fn run_role(&self, session: &SessionId, handle: &str, ask: String) {
        let call = Call::InvokeRole(InvokeRole {
            session: Some(session.clone()),
            role: handle.to_owned(),
            text: ask,
            ..InvokeRole::default()
        });
        if !self.client.with(|client| client.ask(call)) {
            self.say("The host did not hear that.");
        }
    }

    /// Pauses or resumes every role hook in `session`.
    pub(crate) fn mute_role_hooks(&self, session: &SessionId, muted: bool) {
        self.client.with(|client| {
            client.ask(Call::MuteRoleHooks { session: session.clone(), muted });
        });
    }

    pub(crate) fn restore_default_roles(&self) {
        self.client.with(|client| {
            client.ask(Call::RestoreDefaultRoles {});
        });
    }

    pub(crate) fn shared_config(&self) -> Option<SharedConfig> {
        self.settings.with(|settings| settings.as_ref().and_then(|s| s.shared_config.clone()))
    }

    pub(crate) fn sync_config(&self, config: SharedConfig) {
        self.client.with(|client| {
            client.ask(Call::SyncConfig { config });
        });
    }

    /// Invokes a `@role` sidecar bound to the open session, or creates a new draft session with the
    /// role sidecar when called from the blank New Session composer.
    pub(crate) fn invoke_role(&self, handle: &str, body: String, agent_override: Option<String>) {
        let open = self.open.get_untracked();
        let starts = open.is_none();
        let branching = untracked(|| self.can_branch().then(|| self.branching()));
        let taken = batch(|| {
            let taken = self.drafts.take(body);
            if starts {
                self.branching.set(None);
            }
            taken
        });
        let Unsent { draft: text, attached: files, .. } = taken;
        let projects = if starts { self.chosen.get_untracked() } else { Vec::new() };
        let main_agent = if starts { self.agent.get_untracked() } else { None };
        let role = handle.to_owned();
        let make_call = move |files: Vec<String>| {
            Call::InvokeRole(InvokeRole {
                session: open.clone(),
                role,
                text,
                files,
                agent: agent_override,
                projects,
                folders: Vec::new(),
                branching,
                main_agent,
            })
        };
        let crosses = self.elsewhere && !files.is_empty();
        if !crosses {
            let call = make_call(where_they_are(&files));
            if !self.client.with(|client| client.ask(call)) {
                self.say("The host did not hear that.");
            }
            return;
        }
        let address = self.place().host();
        self.sending.set(true);
        let host = *self;
        self.task(async move {
            let uploaded = off_thread(move || gannet_client::attach(&address, &files)).await;
            host.sending.set(false);
            match uploaded {
                Some(Ok(files)) => {
                    if !host.client.with(|client| client.ask(make_call(files))) {
                        host.say("The host did not hear that.");
                    }
                }
                Some(Err(why)) => host.say(why),
                None => host.say("That could not be sent."),
            }
        });
    }

    pub(crate) fn send_canvas_event(
        &self,
        session: Option<SessionId>,
        producer: String,
        id: String,
        action: String,
        payload: serde_json::Value,
    ) {
        self.client.with(|client| {
            client.ask(Call::CanvasEvent { session, producer, id, action, payload });
        });
    }

    pub(crate) fn set_canvas_state(
        &self,
        session: Option<SessionId>,
        producer: String,
        id: String,
        patch: serde_json::Value,
    ) {
        self.client.with(|client| {
            client.ask(Call::CanvasSetState { session, producer, id, patch });
        });
    }

    #[allow(dead_code)]
    pub(crate) fn close_canvas(&self, session: Option<SessionId>, producer: String, id: String) {
        self.client.with(|client| {
            client.ask(Call::CanvasClose { session, producer, id });
        });
    }

    pub(crate) fn run(&self, session: &SessionId, command: SharedString) {
        match self.connected() {
            true => self.shells.run(session.clone(), command.to_string()),
            false => self.say("The host did not hear that."),
        }
    }

    /// Runs one way an agent signs in, its own login, in a terminal tab of its own.
    pub(crate) fn sign_in(&self, agent: &str, way: &str) {
        match self.connected() {
            true => self.shells.sign_in(agent.to_owned(), way.to_owned()),
            false => self.say("The host did not hear that."),
        }
    }

    /// Asks the agents again whether they are signed in and refreshes their quota.
    pub(crate) fn check_agents(&self) {
        self.checking_agents.set(true);
        if !self.ask(Call::CheckAgents {}) {
            self.checking_agents.set(false);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn checking_agents(&self) -> bool {
        self.checking_agents.get()
    }

    pub(crate) fn shell_start(&self) -> Start {
        let session = self.open.get_untracked().filter(|_| self.open_session().is_some());
        Start { session, projects: self.chosen.get_untracked() }
    }

    /// The open session, once the host lists it. Only a session the host knows: what acts on the
    /// open session asks this, never [`Self::shown_session`].
    pub(crate) fn open_session(&self) -> Option<SessionSummary> {
        let open = self.open.get()?;
        self.sessions.with(|sessions| sessions.iter().find(|session| session.id == open).cloned())
    }

    /// The session the page draws: the open one, or the one just sent for while the host starts
    /// it, so the page does not fall back to the empty start page in between. Its id is not the
    /// host's until the host answers, so only drawing asks this.
    pub(crate) fn shown_session(&self) -> Option<SessionSummary> {
        let open = self.open.get();
        self.open_session().or_else(|| {
            self.starting.with(|starting| {
                let pending = starting.as_ref().filter(|pending| pending.shown)?;
                (pending.session == open).then(|| pending.summary.clone())
            })
        })
    }

    /// Stops drawing the session being started; one the host has not answered yet still keeps
    /// another from starting.
    fn hide_start(&self) {
        if untracked(|| self.start_unanswered()) {
            self.starting.update(|starting| {
                if let Some(pending) = starting {
                    pending.shown = false;
                }
            });
        } else {
            self.starting.set(None);
        }
    }

    pub(crate) fn close_session(&self) {
        self.hide_start();
        self.shown.set(None);
        self.files.set(None);
        self.background.set(None);
        self.tray.set(None);
        self.leave();
    }

    pub(crate) fn settings(&self) -> Option<HostSettings> {
        self.settings.get()
    }

    pub(crate) fn look_settings(&self) {
        self.ask(Call::Settings {});
    }

    pub(crate) fn set(&self, key: &str, value: &str) {
        if !self.ask(Call::Set { key: key.to_owned(), value: value.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn permissions(&self) -> Option<Permissions> {
        self.permissions.get()
    }

    pub(crate) fn look_permissions(&self) {
        self.ask(Call::Permissions {});
    }

    pub(crate) fn allow(&self, permission: &str) {
        if !self.ask(Call::Allow { permission: permission.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn update_agents(&self) {
        let before = self.settings.with_untracked(|settings| settings.as_ref().map(|settings| settings.agents.clone()));
        if self.ask(Call::UpdateAgents {}) {
            self.updating.set(Some((before.unwrap_or_default(), false)));
        } else {
            self.say("The host did not hear that.");
        }
    }

    fn heard_updating(&self, settings: &HostSettings) {
        let Some((before, seen)) = self.updating.get_untracked() else { return };
        let busy = settings.updating || settings.agents.iter().any(|agent| agent.installing);
        if busy {
            self.updating.set(Some((before, true)));
        } else if seen || settings.agents != before {
            self.updating.set(None);
            self.say(updated(&before, &settings.agents));
        }
    }

    pub(crate) fn install(&self, agent: &str) {
        if !self.ask(Call::InstallAgent { agent: agent.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn uninstall_agent(&self, agent: &str) {
        if !self.ask(Call::UninstallAgent { agent: agent.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn sign_out_agent(&self, agent: &str) {
        if !self.ask(Call::SignOutAgent { agent: agent.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn use_reset_ticket(&self, agent: &str, ticket_id: Option<&str>) {
        if !self.ask(Call::UseResetTicket { agent: agent.to_owned(), ticket_id: ticket_id.map(str::to_owned) }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn open_files(&self, session: &SessionId, attached: bool) {
        let open = Files { session: session.clone(), from: None, files: Vec::new(), attached };
        let asks = open.asks();
        self.files.set(Some(open));
        if !self.ask(asks) {
            self.files.set(None);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn look_at_attached(&self, session: &SessionId) {
        self.ask(Call::Attached { session: session.clone() });
    }

    pub(crate) fn files(&self) -> Option<Files> {
        self.files.get()
    }

    pub(crate) fn close_files(&self) {
        self.files.set(None);
    }

    fn saved_key(&self, name: &str) -> Option<(SessionId, bool, String)> {
        self.files.with_untracked(|files| {
            files.as_ref().map(|files| (files.session.clone(), files.attached, name.to_owned()))
        })
    }

    pub(crate) fn saved(&self, name: &str) -> Option<Saved> {
        let key = self.saved_key(name)?;
        self.saved.with(|saved| saved.get(&key).cloned())
    }

    pub(crate) fn save(&self, name: &str) {
        let Some((session, attached, from)) = self.files.with_untracked(|files| {
            files.as_ref().and_then(|files| Some((files.session.clone(), files.attached, files.from.clone()?)))
        }) else {
            return;
        };
        let key = (session, attached, name.to_owned());
        let (host, name) = (*self, name.to_owned());
        self.saved.update(|saved| drop(saved.insert(key.clone(), Saved::Saving)));
        self.task(async move {
            let (asked, called) = (from, name.clone());
            let fetched = off_thread(move || gannet_client::save(&asked, &called, &downloads())).await;
            let called = name.rsplit('/').next().unwrap_or(&name).to_owned();
            let (now, says) = match fetched {
                Some(Ok(place)) => {
                    let says = format!("Saved {called} to {}.", folder_name(&place));
                    if cfg!(any(target_os = "ios", target_os = "android")) {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(&place)).await;
                    }
                    (Saved::At(place), says)
                }
                Some(Err(why)) => (Saved::Failed, why),
                None => (Saved::Failed, format!("{called} could not be saved.")),
            };
            host.saved.update(|saved| drop(saved.insert(key, now)));
            host.say(says);
        });
    }

    pub(crate) fn show_saved(&self, name: &str) {
        let Some(Saved::At(place)) = self.saved(name) else { return };
        if cfg!(any(target_os = "ios", target_os = "android")) {
            self.task(async move {
                let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
            });
        } else {
            drop(reveal_path(place));
        }
    }

    /// Opens `path`, a file the words of `session` name, in the editor this computer opens things in.
    pub(crate) fn open_file(&self, session: &SessionId, path: &str) {
        if !self.ask(Call::OpenFile { session: session.clone(), path: path.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Reads `path`, a linked file of `session` (such as an Antigravity artifact), to display in Gannet.
    pub(crate) fn read_file(&self, session: &SessionId, path: &str) {
        let name = SharedString::from(linked_file_name(path));
        self.opened_file.set(Some(OpenedFile { session: session.clone(), path: path.to_owned(), name, loaded: None }));
        if !self.ask(Call::ReadFile { session: session.clone(), path: path.to_owned() }) {
            self.opened_file.set(None);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn opened_file(&self) -> Option<OpenedFile> {
        self.opened_file.get()
    }

    pub(crate) fn close_file(&self) {
        self.opened_file.set(None);
    }

    pub(crate) fn tunnels(&self) -> Vec<Tunnel> {
        self.tunnels.get()
    }

    pub(crate) fn forward_port(&self, remote: u16) -> Option<u16> {
        let result = self.client.with(|client| client.forward(remote));
        match result {
            Ok(local) => {
                self.tunnels.update(|all| {
                    if let Some(existing) = all.iter_mut().find(|t| t.remote == remote) {
                        existing.local = local;
                    } else {
                        all.push(Tunnel { remote, local });
                    }
                });
                Some(local)
            }
            Err(why) => {
                self.say(why);
                None
            }
        }
    }

    pub(crate) fn stop_forward(&self, remote: u16) {
        self.client.with(|client| client.stop_forward(remote));
        self.tunnels.update(|all| all.retain(|t| t.remote != remote));
    }

    pub(crate) fn attached_from(&self, session: &SessionId) -> Option<String> {
        self.sent_along.with(|all| all.get(session).map(|along| along.from.clone()))
    }

    pub(crate) fn open_changes(&self, session: &SessionId) {
        self.shown.set(Some(Shown { session: session.clone(), loaded: false, openers: Vec::new(), opener: None }));
        self.patched.set(None);
        let asked =
            self.ask(Call::Patch { session: session.clone(), turn: None, all_turns: false, project: None, file: None });
        if !asked || !self.ask(Call::Open { session: session.clone() }) {
            self.shown.set(None);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn patched(&self) -> Option<Patched> {
        let shown = self.shown.get()?;
        self.patched.get().filter(|patched| patched.session == shown.session)
    }

    pub(crate) fn show_patch(&self, turn: Option<u64>, all_turns: bool, project: Option<u32>, file: Option<String>) {
        let Some(shown) = self.shown.get_untracked() else { return };
        if !self.ask(Call::Patch { session: shown.session, turn, all_turns, project, file }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn side_by_side(&self) -> Option<bool> {
        self.side_by_side.get()
    }

    pub(crate) fn lay_side_by_side(&self, beside: bool) {
        self.side_by_side.set(Some(beside));
    }

    pub(crate) fn wrap_lines(&self) -> Option<bool> {
        self.wrap_lines.get()
    }

    pub(crate) fn set_wrap_lines(&self, wrap: bool) {
        self.wrap_lines.set(Some(wrap));
    }

    pub(crate) fn changes_full_screen(&self) -> bool {
        self.changes_full_screen.get()
    }

    pub(crate) fn set_changes_full_screen(&self, full: bool) {
        self.changes_full_screen.set(full);
    }

    pub(crate) fn shown(&self) -> Option<Shown> {
        self.shown.get()
    }

    pub(crate) fn open_in(&self, opener: &str) {
        let Some(shown) = self.shown.get_untracked() else { return };
        self.shown.update(|shown| {
            if let Some(shown) = shown {
                shown.opener = Some(opener.to_owned());
            }
        });
        if !self.ask(Call::OpenIn { session: shown.session, opener: opener.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn elsewhere(&self) -> bool {
        self.elsewhere
    }

    pub(crate) fn pushes(&self) -> bool {
        self.pushes.get()
    }

    pub(crate) fn host_name(&self) -> Option<SharedString> {
        self.host_name.get().filter(|_| self.has_host())
    }

    pub(crate) fn computer_name(&self) -> SharedString {
        if self.elsewhere { self.host_name().unwrap_or_else(|| "Your host".into()) } else { this_computer().into() }
    }

    /// What words call this computer: its name in Settings (else the device's) when it is this one,
    /// the name it gave when it was paired when it is another.
    pub(crate) fn called(&self) -> SharedString {
        let own = || self.settings().map(|settings| settings.name).filter(|name| !name.is_empty());
        match self.elsewhere {
            true => self.host_name().unwrap_or_else(|| "another computer".into()),
            false => own().unwrap_or_else(device_name).into(),
        }
    }

    /// Whether words that name computer `name` name this one, by either of its names.
    pub(crate) fn answers_to(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        [self.computer_name(), self.called()].iter().any(|own| own.to_lowercase() == name)
    }

    pub(crate) fn key(&self) -> SharedString {
        SharedString::from(self.place().home().to_string_lossy().into_owned())
    }

    pub(crate) fn devices(&self) -> Vec<Device> {
        self.devices.get()
    }

    pub(crate) fn host_id(&self) -> Option<HostId> {
        gannet_link::host_of(self.place().home())
    }

    pub(crate) fn look_computers(&self) {
        self.ask(Call::Computers {});
    }

    pub(crate) fn computers(&self) -> Vec<Computer> {
        self.computers.get()
    }

    pub(crate) fn unasked(&self, computer: &HostId) -> bool {
        self.computers.with(|all| all.iter().any(|known| known.id == *computer && known.unasked))
    }

    pub(crate) fn ask_first(&self, computer: &HostId) {
        if !self.ask(Call::Unasked { host: computer.clone(), unasked: false }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn invite(&self) {
        if !self.ask(Call::Invite {}) {
            self.say("The host did not hear that.");
        }
    }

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

    pub(crate) fn invited(&self) -> Option<Invitation> {
        self.invited.get()
    }

    pub(crate) fn copy_long(&self, long: &gannet_link::Ticket) {
        drop(set_clipboard(long.to_text()));
        self.say("Copied. Paste it into Gannet on the other computer. It works once, for five minutes.");
    }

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

    pub(crate) fn pairing(&self) -> Signal<String> {
        self.pairing
    }

    pub(crate) fn pair(&self) {
        let code = self.pairing.get_untracked();
        if code.trim().is_empty() || self.trying.get_untracked() {
            return;
        }
        self.try_code(&code);
        self.pairing.set(String::new());
    }

    pub(crate) fn given(&self, text: &str) -> bool {
        let pairs = Given::parse(text).is_ok();
        if pairs {
            self.try_code(text);
        }
        pairs
    }

    pub(crate) fn paired(&self) -> Option<bool> {
        match self.link.get_untracked() {
            Link::Connected => Some(true),
            Link::Unpaired if !self.trying.get_untracked() => Some(false),
            _ => None,
        }
    }

    pub(crate) fn host_name_kept(&self) -> Option<SharedString> {
        self.host_name.get_untracked()
    }

    pub(crate) fn pairing_now(&self) -> bool {
        self.trying.get()
    }

    pub(crate) fn try_code(&self, code: &str) {
        self.client.with(|client| client.pair(code));
        self.trying.set(true);
    }

    pub(crate) fn close_result(&self) {
        self.shown.set(None);
    }

    /// Opens, on a page of its own, the plan that `session`'s agent asks to carry out.
    pub(crate) fn open_plan(&self, session: &SessionId) {
        self.open(session);
        self.reviewing.set(Some(Reviewing { session: session.clone(), kept: None }));
    }

    /// Opens, on a page of its own, a plan `session`'s agent asked to carry out, as the session keeps it.
    pub(crate) fn read_plan(&self, session: &SessionId, plan: SharedString) {
        self.reviewing.set(Some(Reviewing { session: session.clone(), kept: Some(plan) }));
    }

    /// The plan that is open: one the session keeps, or the one its agent asks to carry out, with
    /// the request that asks it, while it asks.
    pub(crate) fn reviewed(&self) -> Option<Reviewed> {
        let Reviewing { session, kept } = self.reviewing.get()?;
        if let Some(plan) = kept {
            return Some(Reviewed { session, plan, asks: None });
        }
        let request = self.session(&session)?.request.filter(|request| request.plan.is_some())?;
        let plan = SharedString::from(request.plan.clone().unwrap_or_default());
        Some(Reviewed { session, plan, asks: Some(request) })
    }

    pub(crate) fn close_plan(&self) {
        self.reviewing.set(None);
    }

    /// What is said about the open session's plan and not sent yet: the words written, and the
    /// parts of the plan quoted with what was said of each.
    pub(crate) fn feedback(&self) -> (Signal<String>, Signal<Vec<Quote>>) {
        (self.drafts.draft(), self.drafts.quotes())
    }

    /// Sends what was said about the plan, which sends the agent back to planning with it.
    pub(crate) fn revise(&self) {
        self.reviewing.set(None);
        self.send(self.drafts.draft().get_untracked(), Vec::new(), Vec::new());
    }

    pub(crate) fn look_at_screen(&self) {
        self.looking.set(Some(Looking::default()));
        self.look();
    }

    pub(crate) fn computer(&self) -> Option<String> {
        gannet_link::host_of(self.place().home()).map(|host| host.0)
    }

    pub(crate) fn stop_looking(&self) {
        self.looking.set(None);
    }

    pub(crate) fn looking(&self) -> Option<Looking> {
        self.looking.get()
    }

    pub(crate) fn asking(&self) -> bool {
        self.asking.get()
    }

    pub(crate) fn activity(&self) -> HostActivity {
        self.activity.get()
    }

    pub(crate) fn shows_screen(&self) -> bool {
        self.shows_screen.get()
    }

    pub(crate) fn see_whole_screen(&self, whole: bool) {
        self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.choose_whole(whole)));
        self.look_in(LOOK_AFTER);
    }

    pub(crate) fn press_screen(&self, x: f64, y: f64) {
        let landing = self.looking.with_untracked(|looking| looking.as_ref()?.landing(x, y));
        if let Some(click) = landing {
            self.ask(click);
            self.look_in(LOOK_AFTER);
        }
    }

    pub(crate) fn type_on_screen(&self, text: String) {
        self.ask(Call::Type { text });
        self.look_in(LOOK_AFTER);
    }

    pub(crate) fn type_and_return_on_screen(&self, text: String) {
        self.ask(Call::Type { text });
        self.ask(Call::Press { key: Key::Return });
        self.look_in(LOOK_AFTER);
    }

    pub(crate) fn press_key_on_screen(&self, key: Key) {
        self.ask(Call::Press { key });
        self.look_in(LOOK_AFTER);
    }

    fn look(&self) {
        let next = self.looking.with_untracked(|looking| {
            looking.as_ref().filter(|looking| !looking.waiting() && looking.refused().is_none()).map(Looking::next)
        });
        if let Some(next) = next
            && self.ask(next)
        {
            self.looking.update(|looking| looking.iter_mut().for_each(Looking::asking));
        }
    }

    fn look_in(&self, wait: Duration) {
        let host = *self;
        self.task(async move {
            timer(wait).await;
            host.look();
        });
    }

    pub(crate) fn projects(&self) -> Vec<(Project, bool)> {
        let chosen = self.chosen.get();
        self.projects.with(|all| all.iter().map(|project| (project.clone(), chosen.contains(&project.id))).collect())
    }

    /// Whether where the next session's work goes is to be chosen: one is to start, in a repository.
    pub(crate) fn can_branch(&self) -> bool {
        self.open.get().is_none() && !self.chosen_repositories().is_empty()
    }

    /// Whether this host takes a chosen branch, or only the tick of a worktree, as older ones do.
    pub(crate) fn chooses_branches(&self) -> bool {
        self.chooses_branches.get()
    }

    /// Where the next session's work goes: as explicitly chosen, or on a new branch from the latest
    /// trunk so users never have to manage branches or land on a dirty checkout.
    pub(crate) fn branching(&self) -> Branching {
        self.branching.get().unwrap_or(Branching::New { from: Base::Trunk })
    }

    pub(crate) fn choose_branching(&self, branching: Branching) {
        self.branching.set(Some(branching));
    }

    /// Whether a branch there already can be carried on: it goes in the one repository chosen.
    pub(crate) fn can_carry_on(&self) -> bool {
        self.chosen_repositories().len() == 1
    }

    /// What the first repository chosen says of its branches, once it has said it.
    pub(crate) fn branches(&self) -> Option<Branches> {
        let (first, _) = self.first_repository()?;
        self.branches.with(|branches| branches.clone().filter(|branches| branches.project == first))
    }

    /// The first repository chosen, with the branch it has checked out.
    fn first_repository(&self) -> Option<(ProjectId, Option<String>)> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let repository = |id: &ProjectId| all.iter().find(|project| project.id == *id && project.repository);
            chosen.iter().find_map(repository).map(|project| (project.id.clone(), project.branch.clone()))
        })
    }

    /// Asks the first repository chosen about its branches again, as when its menu opens: work
    /// committed since may have given its branch work of its own.
    pub(crate) fn look_branches(&self) {
        if let Some((project, _)) = untracked(|| self.branches_asked()) {
            self.ask(Call::Branches { project });
        }
    }

    /// Asks the first repository chosen about its branches whenever another is chosen or it
    /// switches, so the next session's default knows whether its branch has work of its own. A
    /// branch chosen to carry on was one of the repository before, and is let go.
    fn ask_branches_when_chosen(self) {
        let host = self;
        let asked = computed(move || host.branches_asked());
        effect(move || {
            if let Some((project, _)) = asked.get()
                && !host.ended.get_untracked()
            {
                untracked(|| {
                    if matches!(host.branching.get(), Some(Branching::Existing { .. })) {
                        host.branching.set(None);
                    }
                    host.ask(Call::Branches { project })
                });
            }
        });
    }

    fn branches_asked(&self) -> Option<(ProjectId, Option<String>)> {
        self.chooses_branches.get().then(|| self.first_repository()).flatten()
    }

    fn chosen_repositories(&self) -> Vec<String> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let repository = |project: &&Project| project.repository && chosen.contains(&project.id);
            all.iter().filter(repository).map(|project| project.name.clone()).collect()
        })
    }

    pub(crate) fn chosen_names(&self) -> Vec<SharedString> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let name = |id: &ProjectId| {
                all.iter().find(|project| project.id == *id).map(|project| project.name.clone().into())
            };
            chosen.iter().filter_map(name).collect()
        })
    }

    /// The branch checked out in the first folder chosen, the one an agent starts in.
    pub(crate) fn chosen_branch(&self) -> Option<SharedString> {
        let chosen = self.chosen.get();
        self.projects.with(|all| {
            let first = chosen.iter().find_map(|id| all.iter().find(|project| project.id == *id))?;
            first.branch.clone().map(Into::into)
        })
    }

    /// The branch the open session works on in its first folder: its worktree's when it works
    /// apart, or else whatever that folder has checked out now.
    pub(crate) fn open_branch(&self) -> Option<SharedString> {
        let session = self.open_session()?;
        let branch = session.worktree_branch.or_else(|| {
            let first = session.projects.first()?;
            self.projects.with(|all| all.iter().find(|project| project.name == *first)?.branch.clone())
        });
        branch.map(Into::into)
    }

    /// Its projects, in the order it added them.
    pub(crate) fn projects_added(&self) -> Vec<Project> {
        self.projects.get()
    }

    pub(crate) fn written(&self, path: &str) -> SharedString {
        self.home.with(|home| home.as_deref().map_or_else(|| path.to_owned(), |home| from_home(path, home))).into()
    }

    pub(crate) fn work_in(&self, project: &ProjectId) {
        self.chosen.set(vec![project.clone()]);
    }

    /// Whether the next session's work goes in `project`, among those chosen.
    pub(crate) fn works_in(&self, project: &ProjectId) -> bool {
        self.chosen.with(|chosen| chosen.contains(project))
    }

    /// Whether no folder is chosen for the next session's work.
    pub(crate) fn chose_none(&self) -> bool {
        self.chosen.with(Vec::is_empty)
    }

    pub(crate) fn work_in_no_folder(&self) {
        self.chosen.set(Vec::new());
    }

    pub(crate) fn toggle_project(&self, project: &ProjectId) {
        self.chosen.update(|chosen| match chosen.iter().position(|id| id == project) {
            Some(at) => drop(chosen.remove(at)),
            None => chosen.push(project.clone()),
        });
    }

    pub(crate) fn add_project(&self) {
        let host = *self;
        self.task(async move {
            let dialog = OpenDialog::folders().title("Add a folder to Gannet").button_label("Add");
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

    pub(crate) fn find(&self, query: &str) {
        let (session, projects) = match self.open_session() {
            Some(open) => (Some(open.id), Vec::new()),
            None => (None, self.chosen.get_untracked()),
        };
        if session.is_some() || !projects.is_empty() {
            self.ask(Call::Find { session, projects, query: query.to_owned() });
        }
    }

    pub(crate) fn found(&self, query: &str) -> Vec<FoundFile> {
        self.found
            .with(|found| found.as_ref().filter(|found| found.query == query).map(|found| found.files.clone()))
            .unwrap_or_default()
    }

    pub(crate) fn listing(&self) -> Option<FolderListing> {
        self.listing.get()
    }

    pub(crate) fn browse(&self, path: Option<String>) {
        self.listing.set(None);
        if !self.ask(Call::Folders { path }) {
            self.say("The host did not hear that.");
        }
    }

    /// Asks which folders the agents' own apps kept sessions in since `since_ms`.
    pub(crate) fn look_kept(&self, since_ms: u64) {
        self.kept.set(None);
        if !self.ask(Call::Kept { since_ms }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn kept(&self) -> Option<Vec<KeptFolder>> {
        self.kept.get()
    }

    /// Brings in the sessions kept since `since_ms` in `folders`, and none from `passed`.
    pub(crate) fn bring_in(&self, since_ms: u64, folders: Vec<String>, passed: Vec<String>) {
        if !self.ask(Call::BringIn { since_ms, folders, passed }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn add_folder(&self, path: String) {
        self.adding.set(true);
        if !self.ask(Call::AddProject { path }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn remove_project(&self, project: &ProjectId) {
        if !self.ask(Call::RemoveProject { project: project.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn is_open(&self, session: &SessionId) -> bool {
        self.open.with(|open| open.as_ref() == Some(session))
    }

    pub(crate) fn session(&self, session: &SessionId) -> Option<SessionSummary> {
        if let Some(known) = self.sessions.with(|sessions| sessions.iter().find(|known| known.id == *session).cloned())
        {
            return Some(known);
        }
        self.starting.with(|starting| starting.as_ref().filter(|p| p.summary.id == *session).map(|p| p.summary.clone()))
    }

    fn leave(&self) {
        self.hide_start();
        if self.open.get_untracked().is_some() {
            self.open_as(None);
        }
    }

    fn open_as(&self, to: Option<SessionId>) {
        self.drafts.follow(self.place().home(), to.clone());
        self.shells.scope(to.clone());
        self.tray.set(None);
        self.open.set(to);
    }

    pub(crate) fn line_of(&self) -> LineOf {
        (self.place().home().clone(), self.open.get())
    }

    pub(crate) fn open(&self, session: &SessionId) {
        if self.open.with_untracked(|open| open.as_ref() == Some(session)) {
            return;
        }
        self.hide_start();
        self.follow(session);
        self.open_as(Some(session.clone()));
    }

    pub(crate) fn ask_about(&self, session: &SessionId, quote: Quote) {
        self.open(session);
        self.drafts.quote(quote);
    }

    pub(crate) fn prediction(&self) -> Option<SharedString> {
        if self.drafts.quotes().with(|quotes| !quotes.is_empty()) {
            return None;
        }
        let open = self.open_session()?;
        (open.state == SessionState::Done).then_some(open.next).flatten().map(Into::into)
    }

    pub(crate) fn go_back(&self, going: Going) {
        let Some(session) = self.open.get_untracked() else { return };
        let asked = match going {
            Going::Fork { before, words } => {
                self.drafts.hold_for_fork(words.map(|words| words.to_string()));
                self.say("Forking\u{2026}");
                Call::Fork { session, before }
            }
            Going::Rewind(to) => Call::Rewind { session, to, then: None },
            Going::Edit(to, words) => return self.drafts.edit(to, &words),
        };
        if !self.ask(asked) {
            self.drafts.hold_for_fork(None);
            self.say("The host did not hear that.");
        }
    }

    /// Sends `text` with what goes along with it in the Line, which is left empty, and what the
    /// sessions it names (`pointed`) are about. If the host does not take it, it all goes back in
    /// the Line it was said in.
    pub(crate) fn send(&self, text: String, pointed: Vec<Pointed>, roles: Vec<String>) {
        let (open, home) = (self.open.get_untracked(), self.place().home().clone());
        let starts = open.is_none();
        if starts && untracked(|| self.start_unanswered()) {
            self.say("A session is still starting. Send this once it opens.");
            return;
        }
        let chosen_names = if starts { untracked(|| self.chosen_names()) } else { Vec::new() };
        let branching = untracked(|| self.can_branch().then(|| self.branching()));
        let chose = self.branching.get_untracked();
        let taken = batch(|| {
            let taken = self.drafts.take(text);
            self.branching.set(None);
            if starts {
                let now = unix_ms() as u64;
                let trimmed = taken.draft.trim();
                let title = if trimmed.is_empty() {
                    taken.attached.iter().filter_map(|file| file.file_name()?.to_str()).collect::<Vec<_>>().join(", ")
                } else {
                    trimmed.to_owned()
                };
                if !title.is_empty() {
                    let worktree_branch = match &branching {
                        Some(Branching::Existing { branch } | Branching::PullRequest { branch, .. }) => {
                            Some(branch.clone())
                        }
                        _ => None,
                    };
                    let agent = self.agent.get_untracked().unwrap_or_default();
                    let summary = SessionSummary {
                        role_hooks_muted: false,
                        pinned: false,
                        id: SessionId(STARTING_ID.to_owned()),
                        title: title.clone(),
                        asked: Some(title),
                        projects: chosen_names.into_iter().map(|name| name.to_string()).collect(),
                        state: SessionState::Running,
                        says: "Starting".to_owned(),
                        updated_ms: now,
                        settled: false,
                        next: None,
                        request: None,
                        changes: None,
                        handed: None,
                        attached: None,
                        chosen: Vec::new(),
                        held: Vec::new(),
                        agent: agent.clone(),
                        agents: if agent.is_empty() { Vec::new() } else { vec![agent] },
                        since_ms: now,
                        turns: 1,
                        archived: false,
                        created_ms: now,
                        tasks: Vec::new(),
                        ci: None,
                        forks: false,
                        worktree_branch,
                        claims: Vec::new(),
                        links: Vec::new(),
                        pr_watch: None,
                        paused: None,
                        from: None,
                        role: None,
                    };
                    self.starting.set(Some(PendingStart { session: None, summary, shown: true }));
                }
            }
            taken
        });
        let outgoing = Outgoing { line: (home.clone(), open.clone()), said: taken.clone(), branching: chose };
        let Unsent { draft: text, quotes: about, editing, attached: files, preferred } = taken;
        let projects = if starts { self.chosen.get_untracked() } else { Vec::new() };
        let preferred = if starts { preferred } else { Vec::new() };
        let agent = if starts { self.agent.get_untracked() } else { None };
        let (here, there): (Vec<Pointed>, Vec<Pointed>) = pointed.into_iter().partition(|at| at.home == home);
        let mentions: Vec<SessionId> = here.into_iter().map(|at| at.session).collect();
        let there: Vec<(gannet_client::Host, SessionId, String)> =
            there.into_iter().map(|at| (at.host, at.session, at.on.to_string())).collect();
        let said = move |files: Vec<String>, brought: Vec<Brought>| {
            let saying = Saying {
                text,
                projects,
                session: open.clone(),
                about,
                files,
                mentions,
                roles,
                brought,
                chosen: preferred,
                agent,
                worktree: branching.as_ref().is_some_and(|branching| *branching != Branching::Here),
                branching,
                ..Saying::default()
            };
            match (editing, open) {
                (Some(to), Some(session)) => Call::Rewind { session, to, then: Some(saying) },
                _ => Call::Send(saying),
            }
        };
        let crosses = self.elsewhere && !files.is_empty();
        if !crosses && there.is_empty() {
            return self.give(said(where_they_are(&files), Vec::new()), outgoing);
        }
        let address = self.place().host();
        self.sending.set(true);
        if crosses {
            self.say(if files.len() == 1 { "Sending the file\u{2026}" } else { "Sending the files\u{2026}" });
        }
        let host = *self;
        self.task(async move {
            let fetched = off_thread(move || {
                let files = if crosses { gannet_client::attach(&address, &files)? } else { where_they_are(&files) };
                let told = |(other, session, on): &(gannet_client::Host, SessionId, String)| {
                    let (title, text) = gannet_client::describe(other, session)?;
                    Ok(Brought { title, on: on.clone(), text })
                };
                let brought = there.iter().map(told).collect::<Result<Vec<_>, String>>()?;
                Ok::<_, String>((files, brought))
            })
            .await;
            host.sending.set(false);
            match fetched {
                Some(Ok((files, brought))) => host.give(said(files, brought), outgoing),
                Some(Err(why)) => host.put_back(outgoing, why),
                None => host.put_back(outgoing, "That could not be sent."),
            }
        });
    }

    /// Gives the host `call`, which carries what was said, kept until the host takes it.
    fn give(&self, call: Call, outgoing: Outgoing) {
        match self.client.with(|client| client.say(call)) {
            Some(said) => self.outgoing.with(|all| drop(all.insert(said, outgoing))),
            None => self.put_back(outgoing, "The host did not hear that."),
        }
    }

    /// Puts what was said and not sent back in the Line it was said in, with where its new session
    /// was to work, and says why and where it is.
    fn put_back(&self, outgoing: Outgoing, why: impl Into<SharedString>) {
        let Outgoing { line, said, branching } = outgoing;
        let shown = batch(|| {
            if line.1.is_none() {
                self.starting.set(None);
                if self.branching.get_untracked().is_none() {
                    self.branching.set(branching);
                }
            }
            self.drafts.put_back(&line, said)
        });
        let where_it_is = match &line.1 {
            _ if shown => "What you said is back in the line.".to_owned(),
            Some(session) => match untracked(|| self.session(session)) {
                Some(known) => format!("What you said to \u{201c}{}\u{201d} is back in its line.", known.title),
                None => "What you said to that session is back in its line.".to_owned(),
            },
            None => "What you said for a new session is back in its line.".to_owned(),
        };
        self.say(format!("{} {where_it_is}", why.into()));
    }

    pub(crate) fn agents(&self) -> Vec<AgentOffer> {
        let all = self.settings().map(|settings| settings.agents).unwrap_or_default();
        all.into_iter().filter(|agent| agent.found && !agent.disabled).collect()
    }

    pub(crate) fn next_agent(&self) -> Option<String> {
        self.agent.get()
    }

    pub(crate) fn choose_agent(&self, agent: Option<String>) {
        if self.agent.get_untracked() != agent {
            self.drafts.forget_preferred();
            self.agent.set(agent);
        }
    }

    /// Goes on with the agent `id` in the open session, which is told what came before.
    pub(crate) fn switch_agent(&self, id: &str) {
        let Some(session) = self.open.get_untracked() else { return };
        if self
            .open_session()
            .is_some_and(|open| self.agents().iter().any(|agent| agent.id == id && agent.name == open.agent))
        {
            return;
        }
        if !self.ask(Call::SwitchAgent { session, agent: id.to_owned(), resume: false }) {
            self.say("The host did not hear that.");
        }
    }

    /// Switches `session` to agent `id` and immediately resumes it so the new agent continues
    /// where the previous agent stopped.
    pub(crate) fn continue_with_agent(&self, session: &SessionId, id: &str) {
        if !self.ask(Call::SwitchAgent { session: session.clone(), agent: id.to_owned(), resume: true }) {
            self.say("The host did not hear that.");
        }
    }

    fn taker(&self) -> Option<AgentOffer> {
        let settings = self.settings()?;
        let usual = settings.taking;
        let mut agents = settings.agents.into_iter().filter(|agent| Some(&agent.name) != usual.as_ref());
        match self.open_session() {
            Some(open) => agents.find(|agent| agent.name == open.agent),
            None => self.agent.get().and_then(|chosen| agents.find(|agent| agent.id == chosen)),
        }
    }

    pub(crate) fn agent_options(&self) -> Vec<AgentOption> {
        match self.taker() {
            Some(taker) => taker.options,
            None => self.settings().map(|settings| settings.options).unwrap_or_default(),
        }
    }

    pub(crate) fn agent_commands(&self) -> Vec<AgentCommand> {
        match self.taker() {
            Some(taker) => taker.commands,
            None => self.settings().map(|settings| settings.commands).unwrap_or_default(),
        }
    }

    pub(crate) fn preferred(&self) -> Vec<Chosen> {
        match self.open_session() {
            Some(open) => open.chosen,
            None => self.drafts.preferred(),
        }
    }

    pub(crate) fn prefer(&self, option: &str, value: &str) {
        if let Some(session) = self.open.get_untracked() {
            let asks = Call::Prefer { session, option: option.to_owned(), value: value.to_owned() };
            if !self.ask(asks) {
                self.say("The host did not hear that.");
            }
            return;
        }
        self.drafts.prefer(option, value);
    }

    pub(crate) fn choose(&self, session: &SessionId, request: &str, choice: &str) {
        self.choose_with_overrides(session, request, choice, None, Vec::new());
    }

    pub(crate) fn choose_with_overrides(
        &self,
        session: &SessionId,
        request: &str,
        choice: &str,
        override_agent: Option<String>,
        override_chosen: Vec<Chosen>,
    ) {
        if !self.ask(Call::Choose {
            session: session.clone(),
            request: request.to_owned(),
            choice: choice.to_owned(),
            override_agent,
            override_chosen,
        }) {
            self.say("The host did not hear that.");
        }
    }

    /// The person's answers to the questions the agent asked as `request`.
    pub(crate) fn reply(&self, session: &SessionId, request: &str, answers: Vec<QuestionAnswer>) {
        if !self.ask(Call::Reply { session: session.clone(), request: request.to_owned(), answers }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn stop(&self, session: &SessionId) {
        if !self.ask(Call::Stop { session: session.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Sends a plain follow-up message directly to `session` without disturbing the main open
    /// session or its Line draft (used by the Right Stage companion Session surface).
    pub(crate) fn send_to(&self, session: &SessionId, text: String) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return false;
        }
        let saying = Saying { text: trimmed.to_owned(), session: Some(session.clone()), ..Saying::default() };
        self.quiet_sends.with(|all| all.push(session.clone()));
        if !self.ask(Call::Send(saying)) {
            self.quiet_sends.with(|all| {
                if let Some(at) = all.iter().rposition(|id| id == session) {
                    all.remove(at);
                }
            });
            self.say("The host did not hear that.");
            return false;
        }
        true
    }

    pub(crate) fn settle(&self, session: &SessionId) {
        if !self.ask(Call::Settle { session: session.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn archive(&self, session: &SessionId, archived: bool) {
        if !self.ask(Call::Archive { session: session.clone(), archived }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn pin(&self, session: &SessionId, pinned: bool) {
        if !self.ask(Call::Pin { session: session.clone(), pinned }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn watch_ci(&self, session: &SessionId, watch: bool) {
        if !self.ask(Call::WatchCi { session: session.clone(), watch }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn open_pr(&self, session: &SessionId, open: bool) {
        if !self.ask(Call::OpenPr { session: session.clone(), open }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn github(&self) -> Signal<GitHubCache> {
        self.github
    }

    /// Whether GitHub integration is enabled on this host (on by default).
    pub(crate) fn github_enabled(&self) -> bool {
        !self.settings().is_some_and(|settings| settings.github_disabled)
    }

    /// Whether the GitHub browser entry point should be shown for this host: enabled and at least
    /// one project has a GitHub remote.
    pub(crate) fn github_shown(&self) -> bool {
        self.has_host() && self.github_enabled() && self.projects().into_iter().any(|(project, _)| project.github)
    }

    pub(crate) fn withdraw(&self, session: &SessionId, held: &str) {
        if !self.ask(Call::Withdraw { session: session.clone(), held: held.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn release(&self, session: &SessionId) {
        if !self.ask(Call::Release { session: session.clone() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn now_ms(&self) -> f64 {
        self.now_ms.get()
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn linked_file_name(raw: &str) -> String {
    let without_frag = raw.split_once('#').map_or(raw, |(path, _)| path);
    let without_query = without_frag.split_once('?').map_or(without_frag, |(path, _)| path);
    let name = without_query.rsplit(['/', '\\']).next().unwrap_or_default();
    let decoded = percent_decode(name);
    if decoded.is_empty() { "File".to_owned() } else { decoded }
}

fn local_file_path(url: &str) -> Option<PathBuf> {
    let Some(rest) = url.strip_prefix("file://") else {
        let path = PathBuf::from(url);
        return path.is_absolute().then_some(path);
    };
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let decoded = percent_decode(path);
    let decoded = if cfg!(windows) {
        decoded.strip_prefix('/').filter(|r| r.as_bytes().get(1) == Some(&b':'))?.replace('/', "\\")
    } else {
        decoded
    };
    Some(PathBuf::from(decoded))
}

fn sniff_image_mime(bytes: &[u8]) -> Option<&str> {
    if let Some(img) = nsh_core::platform::clipboard::Image::sniff(bytes) {
        return Some(img.mime);
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some("image/tiff")
    } else {
        None
    }
}

fn card_rgb() -> [u8; 3] {
    let rgba = nsh_core::color::Rgba::from(color(nsh_base::theme().card));
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(rgba.r), byte(rgba.g), byte(rgba.b)]
}

fn decode_svg_data_uri(src: &str) -> Option<Vec<u8>> {
    let rest = src.strip_prefix("data:image/svg+xml")?;
    if let Some(encoded) = rest.strip_prefix(',') {
        return Some(percent_decode(encoded).into_bytes());
    }
    if rest.starts_with(';') {
        let (_, bytes) = nsh_core::platform::clipboard::decode_data_uri(src)?;
        return Some(bytes);
    }
    None
}

/// Rasterizes an SVG sketch to an opaque PNG at crisp resolution, composited over `bg` with
/// comfortable padding so text and lines stay legible on any viewer background.
fn svg_to_png(svg_bytes: &[u8], bg: [u8; 3]) -> Result<Vec<u8>, String> {
    const SCALE: f32 = 3.0;
    const PAD_PT: f32 = 24.0;
    const MAX_SIDE: u32 = 8192;
    let raster = nsh_core::svg::rasterize_scaled(svg_bytes, SCALE)
        .map_err(|why| format!("That sketch could not be rendered as PNG: {why}"))?;
    let pad = (PAD_PT * SCALE).round() as u32;
    let out_w = raster.width.saturating_add(pad * 2);
    let out_h = raster.height.saturating_add(pad * 2);
    if out_w > MAX_SIDE || out_h > MAX_SIDE {
        return Err("That sketch is too large to render as PNG.".to_owned());
    }
    let len = (out_w as usize)
        .checked_mul(out_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| "That sketch is too large to render as PNG.".to_owned())?;
    let mut rgb = vec![0u8; len];
    for px in rgb.as_chunks_mut::<3>().0 {
        *px = bg;
    }
    let (rw, rh) = (raster.width as usize, raster.height as usize);
    let (ow, pad_u) = (out_w as usize, pad as usize);
    for y in 0..rh {
        let src_row = &raster.pixels[y * rw * 4..(y + 1) * rw * 4];
        let dst_row = &mut rgb[(y + pad_u) * ow * 3..(y + pad_u + 1) * ow * 3];
        for x in 0..rw {
            let sr = src_row[x * 4] as u16;
            let sg = src_row[x * 4 + 1] as u16;
            let sb = src_row[x * 4 + 2] as u16;
            let sa = src_row[x * 4 + 3] as u16;
            let inv = 255 - sa;
            let dx = (x + pad_u) * 3;
            dst_row[dx] = (sr + (bg[0] as u16 * inv + 127) / 255).min(255) as u8;
            dst_row[dx + 1] = (sg + (bg[1] as u16 * inv + 127) / 255).min(255) as u8;
            dst_row[dx + 2] = (sb + (bg[2] as u16 * inv + 127) / 255).min(255) as u8;
        }
    }
    let mut png_bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut png_bytes, out_w, out_h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|why| format!("Could not encode PNG: {why}"))?;
    writer.write_image_data(&rgb).map_err(|why| format!("Could not write PNG: {why}"))?;
    drop(writer);
    Ok(png_bytes)
}

fn ext_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "png",
    }
}

fn picture_file_name(name: &str, ext: &str) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.');
    let stem = if cleaned.is_empty() {
        "Picture"
    } else if let Some((stem, existing)) = cleaned.rsplit_once('.')
        && !stem.is_empty()
        && existing.len() <= 5
        && existing.chars().all(|c| c.is_ascii_alphanumeric())
    {
        stem
    } else {
        cleaned
    };
    format!("{stem}.{ext}")
}

fn unique_file_name(folder: &std::path::Path, name: &str) -> String {
    if !folder.join(name).exists() {
        return name.to_owned();
    }
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, format!(".{ext}")),
        _ => (name, String::new()),
    };
    for n in 2..10_000 {
        let candidate = format!("{stem} {n}{ending}");
        if !folder.join(&candidate).exists() {
            return candidate;
        }
    }
    name.to_owned()
}

fn picture_bytes(src: &str, bg: [u8; 3]) -> Result<(Vec<u8>, &'static str), String> {
    use nsh_core::platform::clipboard::{MAX_IMAGE_BYTES, decode_data_uri};
    if let Some(svg_bytes) = decode_svg_data_uri(src) {
        return Ok((svg_to_png(&svg_bytes, bg)?, "png"));
    }
    if src.starts_with("data:") {
        let (mime, bytes) = decode_data_uri(src).ok_or_else(|| "That picture could not be read.".to_owned())?;
        if !mime.starts_with("image/") {
            return Err("That file is not a picture.".to_owned());
        }
        return Ok((bytes, ext_for_mime(mime)));
    }
    let bytes = if src.starts_with("http://") {
        gannet_client::fetch_bytes(src, MAX_IMAGE_BYTES)?
    } else if let Some(path) = local_file_path(src) {
        let meta = std::fs::metadata(&path).map_err(|_| "That picture is no longer on this computer.".to_owned())?;
        if meta.len() > MAX_IMAGE_BYTES as u64 {
            return Err("That picture is too large.".to_owned());
        }
        std::fs::read(&path).map_err(|_| "That picture could not be read.".to_owned())?
    } else {
        return Err("That picture cannot be read from this address.".to_owned());
    };
    if nsh_core::svg::sniff(&bytes) {
        return Ok((svg_to_png(&bytes, bg)?, "png"));
    }
    let ext = ext_for_mime(sniff_image_mime(&bytes).ok_or_else(|| "That picture format is not supported.".to_owned())?);
    Ok((bytes, ext))
}

fn picture_data_uri(src: &str, bg: [u8; 3]) -> Result<String, String> {
    use nsh_core::platform::clipboard::{data_uri, decode_data_uri};
    if let Some(svg_bytes) = decode_svg_data_uri(src) {
        let png = svg_to_png(&svg_bytes, bg)?;
        return Ok(data_uri("image/png", &png));
    }
    if src.starts_with("data:") {
        let (mime, _) = decode_data_uri(src).ok_or_else(|| "That picture could not be copied.".to_owned())?;
        if !mime.starts_with("image/") {
            return Err("That file is not a picture.".to_owned());
        }
        return Ok(src.to_owned());
    }
    let (bytes, ext) = picture_bytes(src, bg)?;
    let mime = match ext {
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tiff" => "image/tiff",
        _ => "image/png",
    };
    Ok(data_uri(mime, &bytes))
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
    fn a_path_under_the_hosts_home_is_written_from_a_tilde_and_any_other_as_it_is() {
        assert_eq!(from_home("/Users/ada/Code/gannet", "/Users/ada"), "~/Code/gannet");
        assert_eq!(from_home("/Users/ada", "/Users/ada/"), "~");
        assert_eq!(from_home("/Users/adam/Code", "/Users/ada"), "/Users/adam/Code");
        assert_eq!(from_home("/opt/work", "/Users/ada"), "/opt/work");
        assert_eq!(from_home(r"C:\Users\Ada\code\gannet", r"C:\Users\Ada"), r"~\code\gannet");
        assert_eq!(from_home(r"E:\projects\gannet", r"C:\Users\Ada"), r"E:\projects\gannet");
        assert_eq!(from_home("/srv/x", "/"), "/srv/x");
    }

    #[test]
    fn once_the_host_has_updated_its_agents_the_screen_says_what_it_brought_or_what_went_wrong() {
        let before = [agent("Claude", "0.113.0"), agent("Codex", "2.12.1")];
        assert_eq!(updated(&before, &before), "The agents Gannet installed are up to date.");
        let now = [agent("Claude", "0.114.0"), agent("Codex", "2.13.0")];
        assert_eq!(updated(&before, &now), "Updated Claude to 0.114.0 and Codex to 2.13.0.");
        let failed = [AgentOffer { trouble: "Gannet could not download Claude.".into(), ..agent("Claude", "0.113.0") }];
        assert_eq!(updated(&before, &failed), "Gannet could not download Claude.");
        assert_eq!(updated(&failed, &failed), "The agents Gannet installed are up to date.");
        let none = [agent("Claude", ""), agent("Codex", "")];
        assert!(updated(&none, &none).starts_with("Gannet has installed no agents here"));
    }

    #[test]
    fn linked_file_names_strip_fragments_and_decode_percent_escapes() {
        assert_eq!(
            linked_file_name("file:///Users/ada/.gemini/antigravity-cli/brain/id/walkthrough.md"),
            "walkthrough.md"
        );
        assert_eq!(linked_file_name("file:///Users/ada/my%20notes.md#L10-L20"), "my notes.md");
        assert_eq!(linked_file_name(r"C:\Users\ada\walkthrough.md#L1"), "walkthrough.md");
    }

    #[test]
    fn picture_data_uri_handles_data_and_file_uris() {
        let bg = [0x1D, 0x1D, 0x1B];
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        let expected = nsh_core::platform::clipboard::data_uri("image/png", &png);
        assert_eq!(picture_data_uri(&expected, bg).unwrap(), expected);

        let path = std::env::temp_dir().join(format!("gannet-copy-test-{}.png", std::process::id()));
        std::fs::write(&path, png).unwrap();
        let file_uri = nsh_core::platform::clipboard::file_url(&path.to_string_lossy());
        assert_eq!(picture_data_uri(&file_uri, bg).unwrap(), expected);
        assert_eq!(picture_data_uri(&path.to_string_lossy(), bg).unwrap(), expected);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn svg_sketches_rasterize_to_png_for_copy_and_save() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 60"><rect x="10" y="10" width="80" height="40" fill="#4f8ef7"/></svg>"##;
        let encoded = format!(
            "data:image/svg+xml,{}",
            svg.bytes()
                .map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                    _ => format!("%{b:02X}"),
                })
                .collect::<String>()
        );
        let (bytes, ext) = picture_bytes(&encoded, [0x1D, 0x1D, 0x1B]).unwrap();
        assert_eq!(ext, "png");
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        let uri = picture_data_uri(&encoded, [0x1D, 0x1D, 0x1B]).unwrap();
        assert!(uri.starts_with("data:image/png;base64,"));
        assert_eq!(picture_file_name("Architecture: Mobile / Sketch", "png"), "Architecture- Mobile - Sketch.png");
        assert_eq!(picture_file_name("diagram.svg", "png"), "diagram.png");
        assert_eq!(picture_file_name("", "png"), "Picture.png");
    }

    fn pending_start(shown: bool) -> PendingStart {
        PendingStart {
            session: None,
            summary: SessionSummary {
                role_hooks_muted: false,
                pinned: false,
                id: SessionId(STARTING_ID.to_owned()),
                title: "New chat".to_owned(),
                asked: Some("New chat".to_owned()),
                projects: Vec::new(),
                state: SessionState::Running,
                says: "Starting".to_owned(),
                updated_ms: 0,
                settled: false,
                next: None,
                request: None,
                changes: None,
                handed: None,
                attached: None,
                chosen: Vec::new(),
                held: Vec::new(),
                agent: String::new(),
                agents: Vec::new(),
                since_ms: 0,
                turns: 1,
                archived: false,
                created_ms: 0,
                tasks: Vec::new(),
                ci: None,
                forks: false,
                worktree_branch: None,
                claims: Vec::new(),
                links: Vec::new(),
                pr_watch: None,
                paused: None,
                from: None,
                role: None,
            },
            shown,
        }
    }

    #[test]
    fn switching_away_from_a_starting_session_prevents_jumping_back_when_it_starts() {
        let w136 = SessionId("w136".to_owned());

        // Still viewing the optimistic starting session (not yet in sessions list): follow and keep
        // the optimistic summary keyed by the real id until `Update::Sessions` arrives.
        let mut starting = Some(pending_start(true));
        assert!(resolve_started(&mut starting, &w136, false));
        let pending = starting.as_ref().expect("pending summary kept until sessions list includes it");
        assert_eq!(pending.session.as_ref(), Some(&w136));
        assert_eq!(pending.summary.id, w136);

        // Still viewing the optimistic starting session, and `Update::Sessions` already included it:
        // follow and clear `starting`.
        let mut starting = Some(pending_start(true));
        assert!(resolve_started(&mut starting, &w136, true));
        assert!(starting.is_none());

        // Already switched away (`shown == false`) before the host answered: do not jump back, and
        // clear `starting` immediately whether or not `Update::Sessions` has arrived yet.
        let mut starting = Some(pending_start(false));
        assert!(!resolve_started(&mut starting, &w136, false));
        assert!(starting.is_none());

        let mut starting = Some(pending_start(false));
        assert!(!resolve_started(&mut starting, &w136, true));
        assert!(starting.is_none());

        // No pending optimistic start (e.g., fork or GitHub start): follow the started session.
        let mut starting = None;
        assert!(resolve_started(&mut starting, &w136, false));
        assert!(starting.is_none());
    }
}
