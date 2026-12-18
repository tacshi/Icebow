use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use icebow_client::{Client, Link, Printed, Said, Step, Update};
use icebow_link::{Given, Invitation};
use icebow_proto::{
    AgentCommand, AgentOffer, AgentOption, ArtifactFile, Base, Branches, Branching, Brought, BrowseSort, Call, Canvas,
    CanvasFocus, CanvasScope, Chosen, Computer, ConsultSidecar, Device, DeviceId, FileListing, FolderListing,
    ForgeCliStatus, ForgeKind, Found, FoundFile, GitHubDetail, GitHubList, HandedFile, HostActivity, HostId,
    HostSettings, KeptFolder, Opener, Patched, Permissions, PluginSourceItem, PluginSummary, Project, ProjectId, Quote,
    Request, Saying, SessionId, SessionState, SessionSummary, SharedConfig, ShownFile, SidecarAccess,
    SidecarContextMode,
};
use nsh_core::{
    element::create_root,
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

fn fallback_device_name() -> &'static str {
    let tablet = || idiom() == Idiom::Pad;
    if cfg!(target_os = "ios") {
        if tablet() { "iPad" } else { "iPhone" }
    } else if cfg!(target_os = "android") {
        if tablet() { "Android tablet" } else { "Android phone" }
    } else {
        "Another computer"
    }
}

pub(crate) fn device_name() -> String {
    icebow_link::machine_name().unwrap_or_else(|| fallback_device_name().to_owned())
}

fn this_computer() -> &'static str {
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

    pub(crate) fn host(&self) -> icebow_client::Host {
        match self {
            Place::Here(home) => icebow_client::Host::Here(home.clone()),
            Place::Elsewhere { home, code } => {
                icebow_client::Host::Linked { home: home.clone(), code: code.clone(), name: device_name() }
            }
        }
    }
}

pub(crate) async fn off_thread<T: Send + 'static>(session: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    nsh_core::prelude::blocking(session).await.ok()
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
const LOOK_AFTER: Duration = Duration::from_millis(40);
const CLIPBOARD_STATUS_SHOWS: Duration = Duration::from_secs(2);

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
    if let Some(named) = std::env::var_os("ICEBOW_DOWNLOADS") {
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

/// Whether `path` is safe to hand directly to the OS default-app opener (`open_path`).
/// Blocks executables, scripts, installers, app bundles, shortcuts, and extensionless files so
/// clicking Open never executes untrusted code.
pub(crate) fn is_safe_os_open(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    let ext = ext.to_ascii_lowercase();
    !matches!(
        ext.as_str(),
        "exe"
            | "msi"
            | "msp"
            | "bat"
            | "cmd"
            | "com"
            | "scr"
            | "pif"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "mjs"
            | "cjs"
            | "wsf"
            | "wsh"
            | "ps1"
            | "psm1"
            | "psd1"
            | "hta"
            | "cpl"
            | "lnk"
            | "reg"
            | "inf"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "csh"
            | "ksh"
            | "command"
            | "tool"
            | "app"
            | "pkg"
            | "mpkg"
            | "scpt"
            | "scptd"
            | "applescript"
            | "workflow"
            | "action"
            | "osax"
            | "jar"
            | "jnlp"
            | "py"
            | "pyw"
            | "rb"
            | "pl"
            | "php"
            | "run"
            | "bin"
            | "out"
            | "elf"
            | "dll"
            | "so"
            | "dylib"
            | "appimage"
            | "deb"
            | "rpm"
            | "apk"
            | "ipa"
            | "url"
            | "webloc"
            | "desktop"
            | "terminal"
            | "inetloc"
    )
}

fn where_they_are(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|file| file.to_string_lossy().into_owned()).collect()
}

fn first_new_agent_trouble<'a>(before: &[AgentOffer], now: &'a [AgentOffer]) -> Option<&'a str> {
    let was = |agent: &AgentOffer| before.iter().find(|was| was.id == agent.id);
    now.iter()
        .find(|agent| !agent.trouble.is_empty() && was(agent).is_none_or(|was| was.trouble != agent.trouble))
        .map(|agent| agent.trouble.as_str())
}

fn brought_agent_versions(before: &[AgentOffer], now: &[AgentOffer]) -> Vec<String> {
    let was = |agent: &AgentOffer| before.iter().find(|was| was.id == agent.id);
    now.iter()
        .filter(|agent| !agent.version.is_empty() && was(agent).is_none_or(|was| was.version != agent.version))
        .map(|agent| format!("{} to {}", agent.name, agent.version))
        .collect()
}

fn updated(before: &[AgentOffer], now: &[AgentOffer]) -> String {
    if let Some(trouble) = first_new_agent_trouble(before, now) {
        return trouble.to_owned();
    }
    match brought_agent_versions(before, now).as_slice() {
        [] if now.iter().all(|agent| agent.version.is_empty()) => {
            "Icebow has installed no agents here to update. Install one in Settings, under Agent.".to_owned()
        }
        [] => "The agents Icebow installed are up to date.".to_owned(),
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
    pub host: icebow_client::Host,
    pub on: SharedString,
}

/// What was said and is on its way to the host, kept to be put back in the Line it was said in
/// if it is not sent, with where the new session it starts was to work.
struct Outgoing {
    line: LineOf,
    said: Unsent,
    branching: Option<Branching>,
    optimistic_follow_up: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Shared {
    shown_host: Signal<PathBuf>,
    pictures: Signal<Option<Pictures>>,
    drafts: Drafts,
    trouble: Signal<Option<SharedString>>,
    sending: Signal<bool>,
    side_by_side: Signal<Option<bool>>,
    wrap_lines: Signal<Option<bool>>,
    changes_full_screen: Signal<bool>,
}

impl Shared {
    pub(crate) fn new(shown_host: Signal<PathBuf>) -> Self {
        Self {
            shown_host,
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

/// A linked file (such as an Antigravity artifact or workspace file) open to display in Icebow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenedFile {
    pub session: SessionId,
    pub path: String,
    pub name: SharedString,
    pub loaded: Option<ShownFile>,
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Background {
    pub session: SessionId,
    pub task: Option<String>,
    pub printed: Option<Printed>,
}

fn handle_lifecycle(host: Host, client: Stored<Client>, away: Stored<bool>, behind: Stored<bool>, state: Lifecycle) {
    match state {
        Lifecycle::Background => {
            away.with(|away| *away = true);
            behind.with(|behind| *behind = true);
            host.flush_cache_now();
        }
        Lifecycle::Inactive => {
            behind.with(|behind| *behind = true);
            host.flush_cache_now();
        }
        Lifecycle::Active => {
            let woke_from_background = away.replace(false);
            // On mobile, `ClientTsnet` handles `Background -> Active` by rebinding `tsnet` and
            // `iroh` first and then bumping `network_epoch` to call `host.reconnect()` on every
            // remote host. Calling `client.awake()` immediately here would probe pre-rebind
            // sockets and race with `tsnet` recovery.
            let deferred_mobile_recovery = cfg!(any(target_os = "ios", target_os = "android")) && host.elsewhere();
            if woke_from_background {
                if !untracked(|| host.connected()) {
                    host.arm_offline_grace();
                }
                if !deferred_mobile_recovery {
                    client.with(|client| client.awake());
                }
            }
            if behind.replace(false) {
                if !woke_from_background && !untracked(|| host.connected()) {
                    host.arm_offline_grace();
                    client.with(|client| client.awake());
                }
                client.with(|client| client.ask(Call::InFront {}));
            }
        }
    }
}

/// Opens the way to the host again when Icebow comes back from the background or a sleep, and tells
/// the host whenever Icebow comes to the front, so it looks at once for work merged meanwhile.
fn awake_on_return(host: Host, client: Stored<Client>, ended: Signal<bool>) {
    let (away, behind) = (stored(false), stored(false));
    effect(move || {
        if !ended.get_untracked() {
            handle_lifecycle(host, client, away, behind, lifecycle());
        }
    });
    effect(move || {
        if !ended.get_untracked() && wake_count() > 0 {
            if !untracked(|| host.connected()) {
                host.arm_offline_grace();
            }
            client.with(|client| client.awake());
        }
    });
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct GitHubCache {
    pub list: Option<GitHubList>,
    pub detail: Option<GitHubDetail>,
    /// Cached PR/issue details keyed by `(repo_slug_lowercase, kind, number)` for instant switching.
    pub details: HashMap<(String, icebow_proto::GitHubKind, u64), GitHubDetail>,
    /// The item currently targeted by the detail pane, used to ignore stale responses.
    pub detail_target: Option<(String, icebow_proto::GitHubKind, u64)>,
    /// The list is on its way; what was listed before stays until it comes.
    pub list_loading: bool,
    /// Last `Call::GitHubList` requested while the GitHub browser is open, so a dropped link can re-ask on reconnect.
    pub list_request: Option<Call>,
    /// Set when `list_loading` was interrupted by a link disconnect.
    pub list_interrupted: bool,
    /// Last error returned for `Call::GitHubList`, shown when `list` is `None`.
    pub list_error: Option<String>,
    /// The pull request or issue opened is on its way.
    pub detail_loading: bool,
    /// Last `Call::GitHubDetail` requested for the open detail view, re-issued automatically if the link drops mid-load.
    pub detail_request: Option<Call>,
    /// Set when `detail_loading` was interrupted by a link disconnect.
    pub detail_interrupted: bool,
    /// Last error returned for `Call::GitHubDetail`, shown when `detail` is `None`.
    pub detail_error: Option<String>,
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
    pub pull_files: HashMap<(String, u64, String), Vec<icebow_proto::PullFile>>,
    /// Inline error messages when changed files could not be fetched, keyed by `(repo_slug, pr_number, head_sha)`.
    pub pull_files_errors: HashMap<(String, u64, String), String>,
    /// The PR whose changed files are currently being fetched.
    pub pull_files_loading: Option<(String, u64, String)>,
}

/// Cached state for the in-app Rex attention panel & quick-reply inspector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RexCache {
    pub list_loading: bool,
    pub list_error: Option<String>,
    pub pane: Option<icebow_proto::RexPaneSnapshot>,
    pub panes: HashMap<(String, String, String), icebow_proto::RexPaneSnapshot>,
    pub pane_errors: HashMap<(String, String, String), String>,
    pub pane_exited_keys: HashSet<(String, String, String)>,
    pub watched_keys: Vec<(String, String, String)>,
    pub pane_loading: bool,
    pub pane_error: Option<String>,
    pub pane_target: Option<(String, String, String)>,
    pub pane_live: bool,
    pub pane_exited: bool,
    pub sending: bool,
    pub last_sent: Option<icebow_proto::RexSendOutcome>,
    pub starting: bool,
    pub start_error: Option<String>,
    pub last_started: Option<icebow_proto::RexStartOutcome>,
    pub start_seq: u64,
    pub adding_pane: bool,
    pub last_added: Option<icebow_proto::RexStartOutcome>,
    pub added_seq: u64,
}

impl RexCache {
    fn reset_on_disconnect(&mut self) {
        self.list_loading = false;
        self.pane_loading = false;
        self.pane_live = false;
        self.watched_keys.clear();
        self.sending = false;
        self.starting = false;
        self.adding_pane = false;
    }
}

impl GitHubCache {
    fn detail_key(detail: &GitHubDetail) -> (String, icebow_proto::GitHubKind, u64) {
        match detail {
            GitHubDetail::Pull(p) => {
                (p.summary.repo.to_lowercase(), icebow_proto::GitHubKind::PullRequest, p.summary.number)
            }
            GitHubDetail::Issue(i) => {
                (i.summary.repo.to_lowercase(), icebow_proto::GitHubKind::Issue, i.summary.number)
            }
        }
    }

    fn target_matches(&self, key: &(String, icebow_proto::GitHubKind, u64)) -> bool {
        match &self.detail_target {
            None => true,
            Some((repo, kind, number)) => {
                *kind == key.1 && *number == key.2 && (repo.is_empty() || key.0.is_empty() || *repo == key.0)
            }
        }
    }

    fn remember_detail(&mut self, detail: &GitHubDetail) -> (String, icebow_proto::GitHubKind, u64) {
        let key = Self::detail_key(detail);
        if self.details.len() >= 32 && !self.details.contains_key(&key) {
            self.details.clear();
        }
        self.details.insert(key.clone(), detail.clone());
        key
    }

    fn reset_on_disconnect(&mut self) {
        if self.list_loading {
            self.list_interrupted = true;
        }
        if self.detail_loading {
            self.detail_interrupted = true;
        }
        self.list_loading = false;
        self.detail_loading = false;
        self.asked = None;
        self.check_log_loading = None;
        self.pull_files_loading = None;
    }

    fn take_reconnect_calls(&mut self) -> (Option<Call>, Option<Call>) {
        let list = if std::mem::take(&mut self.list_interrupted) {
            if let Some(call) = self.list_request.clone() {
                self.list_loading = true;
                self.list_error = None;
                Some(call)
            } else {
                None
            }
        } else {
            None
        };
        let detail = if std::mem::take(&mut self.detail_interrupted) {
            if let Some(call) = self.detail_request.clone() {
                self.detail_loading = true;
                self.detail_error = None;
                Some(call)
            } else {
                None
            }
        } else {
            None
        };
        (list, detail)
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
pub(super) struct Fleeting {
    saying: Option<String>,
    busy: Option<String>,
}

const STARTING_ID: &str = "__starting__";

/// Stable identity for the currently shown session view. Stays constant across the optimistic
/// start -> real `SessionId` handoff so the mobile `NavStack` and desktop pane do not remount
/// or slide a second time when the host assigns the real id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ShownPage {
    Session(SessionId),
    Started(u64),
}

impl ShownPage {
    pub(crate) fn key(&self, host: Host) -> String {
        match self {
            Self::Session(id) => format!("{}/{}", host.place().home().display(), id.0),
            Self::Started(seq) => format!("{}/{STARTING_ID}:{seq}", host.place().home().display()),
        }
    }
}

/// Optimistic follow-up send in flight for a resting existing session, kept until the host reports
/// the session active or on a new turn (or the send fails and is put back).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingFollowUp {
    turns_before: u64,
    in_flight: usize,
}

fn pending_send_remains(entry: &PendingFollowUp, summary: &SessionSummary) -> bool {
    !matches!(summary.state, SessionState::Running | SessionState::Waiting) && summary.turns == entry.turns_before
}

fn record_pending_send(pending: &mut HashMap<SessionId, PendingFollowUp>, session: &SessionSummary) -> bool {
    if matches!(session.state, SessionState::Running | SessionState::Waiting) {
        return false;
    }
    pending
        .entry(session.id.clone())
        .and_modify(|entry| entry.in_flight += 1)
        .or_insert(PendingFollowUp { turns_before: session.turns, in_flight: 1 });
    true
}

fn rollback_pending_send(pending: &mut HashMap<SessionId, PendingFollowUp>, session: &SessionId) {
    if let Some(entry) = pending.get_mut(session) {
        entry.in_flight = entry.in_flight.saturating_sub(1);
        if entry.in_flight == 0 {
            pending.remove(session);
        }
    }
}

fn has_settled_pending_sends(pending: &HashMap<SessionId, PendingFollowUp>, sessions: &[SessionSummary]) -> bool {
    pending.iter().any(|(id, entry)| {
        !sessions.iter().find(|s| s.id == *id).is_some_and(|summary| pending_send_remains(entry, summary))
    })
}

fn reconcile_pending_sends(pending: &mut HashMap<SessionId, PendingFollowUp>, sessions: &[SessionSummary]) {
    pending.retain(|id, entry| {
        sessions.iter().find(|s| s.id == *id).is_some_and(|summary| pending_send_remains(entry, summary))
    });
}

#[derive(Clone, PartialEq)]
struct PendingStart {
    /// Monotonic sequence identifying this optimistic start's page so it keeps the same
    /// `NavPage` / pane identity once the host assigns the real `SessionId`.
    seq: u64,
    /// Set once the host answers with `Update::Started(id)`, until `Update::Sessions` includes `id`.
    session: Option<SessionId>,
    summary: SessionSummary,
    /// False once the person left it before the host answered: it is no longer drawn, another
    /// session still cannot start until it is answered, and once answered it does not pull them
    /// back to it.
    shown: bool,
}

/// Applies `Update::Started(session)` to any pending optimistic start, returning whether the UI
/// should open `session` and, when the optimistic start was still shown, the page sequence that
/// should remain attached to `session`.
///
/// When the person already left the starting session (`shown == false`), the pending start is
/// cleared without pulling them back to `session`.
fn resolve_started(starting: &mut Option<PendingStart>, session: &SessionId, known: bool) -> (bool, Option<u64>) {
    let promoted = starting.as_ref().filter(|pending| pending.shown).map(|pending| pending.seq);
    let follow = starting.as_ref().is_none_or(|pending| pending.shown);
    if !follow || known {
        *starting = None;
    } else if let Some(pending) = starting {
        pending.session = Some(session.clone());
        pending.summary.id = session.clone();
    }
    (follow, promoted)
}

fn resolve_shown_page(
    shown_id: Option<&SessionId>,
    starting: Option<&PendingStart>,
    started_view: Option<&(SessionId, u64)>,
) -> Option<ShownPage> {
    let id = shown_id?;
    if let Some((_, seq)) = started_view.filter(|(view_id, _)| view_id == id) {
        return Some(ShownPage::Started(*seq));
    }
    if let Some(pending) = starting.filter(|pending| pending.shown && pending.summary.id == *id) {
        return Some(ShownPage::Started(pending.seq));
    }
    Some(ShownPage::Session(id.clone()))
}

fn resolve_page_session_id(
    page: &ShownPage,
    starting: Option<&PendingStart>,
    started_view: Option<&(SessionId, u64)>,
) -> Option<SessionId> {
    match page {
        ShownPage::Session(id) => Some(id.clone()),
        ShownPage::Started(seq) => started_view
            .filter(|(_, view_seq)| view_seq == seq)
            .map(|(id, _)| id.clone())
            .or_else(|| starting.filter(|pending| pending.seq == *seq).map(|pending| pending.summary.id.clone())),
    }
}

fn promote_pending_attachments(
    pending: &mut HashMap<SessionId, timeline::PendingFirstAttachments>,
    session: &SessionId,
    has_attached: bool,
) -> bool {
    let Some(mut entry) = pending.remove(&SessionId(STARTING_ID.to_owned())) else {
        return false;
    };
    if has_attached {
        return false;
    }
    entry.uploading = false;
    pending.insert(session.clone(), entry);
    true
}

fn is_syncing_session_steps(session: &SessionSummary, has_steps: bool, started_here: bool) -> bool {
    if has_steps || session.id.0 == STARTING_ID || session.turns == 0 {
        return false;
    }
    let just_started = started_here && session.state == SessionState::Running && session.turns <= 1;
    !just_started
}

const MAX_PENDING_CANVASES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CanvasKey {
    pub scope: CanvasScope,
    pub producer: String,
    pub id: String,
}

impl CanvasKey {
    pub(crate) fn new(scope: CanvasScope, producer: String, id: String) -> Self {
        Self { scope, producer, id }
    }

    fn matches(&self, canvas: &Canvas) -> bool {
        canvas.scope == self.scope && canvas.producer == self.producer && canvas.id == self.id
    }

    fn in_scope(&self, open_session: Option<&SessionId>) -> bool {
        match &self.scope {
            CanvasScope::Host => true,
            CanvasScope::Session { session } => open_session == Some(session),
        }
    }

    fn is_ready(&self, open_session: Option<&SessionId>, canvases: &[Canvas]) -> bool {
        self.in_scope(open_session) && canvases.iter().any(|c| self.matches(c))
    }
}

fn queue_pending_canvas(pending: &mut Vec<CanvasKey>, key: CanvasKey) {
    pending.retain(|existing| existing != &key);
    pending.push(key);
    if pending.len() > MAX_PENDING_CANVASES {
        let excess = pending.len() - MAX_PENDING_CANVASES;
        pending.drain(..excess);
    }
}

fn remove_pending_canvas_key(pending: &mut Vec<CanvasKey>, key: &CanvasKey) -> bool {
    let before = pending.len();
    pending.retain(|existing| existing != key);
    pending.len() != before
}

fn take_ready_canvases(
    pending: &mut Vec<CanvasKey>,
    open_session: Option<&SessionId>,
    canvases: &[Canvas],
) -> Vec<CanvasKey> {
    let mut ready = Vec::new();
    let mut keep = Vec::with_capacity(pending.len());
    for key in pending.drain(..) {
        if key.is_ready(open_session, canvases) {
            ready.push(key);
        } else {
            keep.push(key);
        }
    }
    *pending = keep;
    ready
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PluginAnswerEntry {
    pub seq: u64,
    pub scope: CanvasScope,
    pub plugin: String,
    pub canvas: String,
    pub call_id: String,
    pub result: Result<serde_json::Value, String>,
}

/// Grace period during which an unreachable computer shows an active connecting spinner on
/// secondary surfaces (offline peer strip, machine pickers, empty-screen recovery) before settling
/// into a quiet offline state while retries continue in the background.
const OFFLINE_SETTLE_DELAY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(crate) struct Host {
    link: Signal<Link>,
    offline_settled: Signal<bool>,
    offline_gen: Stored<u64>,
    offline_timer_enabled: bool,
    cache_enabled: bool,
    cache_dirty: Stored<bool>,
    cache_gen: Stored<Arc<AtomicU64>>,
    transport: Signal<Option<icebow_client::Transport>>,
    sessions: Signal<Vec<SessionSummary>>,
    session_by_id: Stored<HashMap<SessionId, Signal<Option<SessionSummary>>>>,
    session_ids: Signal<HashSet<SessionId>>,
    sessions_heard: Signal<bool>,
    flush_drafts_after_snapshot: Stored<bool>,
    projects: Signal<Vec<Project>>,
    chosen: Signal<Vec<ProjectId>>,
    chosen_used: Signal<bool>,
    agent: Signal<Option<String>>,
    branching: Signal<Option<Branching>>,
    branches: Signal<Option<Branches>>,
    chooses_branches: Signal<bool>,
    github: Signal<GitHubCache>,
    adding: Signal<bool>,
    listing: Signal<Option<FolderListing>>,
    file_listing: Signal<Option<FileListing>>,
    tree: Signal<FileTree>,
    rex_peers: Signal<Vec<icebow_proto::TailscalePeer>>,
    rex_peers_loading: Signal<bool>,
    rex_list: Signal<Option<icebow_proto::RexListSnapshot>>,
    rex: Signal<RexCache>,
    rex_feed: Stored<rex_feed::RexTerminalFeed>,
    rex_pending_ops: Stored<rex::PendingRexQueue>,
    rex_stream_ready: Signal<bool>,
    rex_stream_unsupported: Signal<bool>,
    rex_stream_state_rev: Signal<u64>,
    rex_text_rev: Signal<u64>,
    /// The folders where the agents' own apps kept sessions not brought in yet, once asked.
    kept: Signal<Option<Vec<KeptFolder>>>,
    found: Signal<Option<Found>>,
    patched: Signal<Option<Patched>>,
    steps: Stored<HashMap<SessionId, Signal<Option<Vec<Step>>>>>,
    fleeting: Stored<HashMap<SessionId, Signal<Fleeting>>>,
    timeline_rev: Stored<HashMap<SessionId, Signal<u64>>>,
    sent_along: Signal<HashMap<SessionId, timeline::Attached>>,
    /// Optimistic Turn 1 attachments captured on submit, keyed by `SessionId` (initially
    /// `STARTING_ID`, promoted to the real id on `Update::Started`, and cleared once
    /// `Update::Attached` arrives or the start fails/is forgotten).
    pending_first_attachments: Signal<HashMap<SessionId, timeline::PendingFirstAttachments>>,
    /// The stretches of each session's work the person opened to their steps or folded, by their
    /// place in its conversation.
    unfolded: Stored<HashMap<SessionId, Signal<Folds>>>,
    background: Signal<Option<Background>>,
    /// The session whose results are listed on a sheet (touch screens; see `screens::tray`).
    tray: Signal<Option<SessionId>>,
    pictures: Signal<Option<Pictures>>,
    shown_host: Signal<PathBuf>,
    open: Signal<Option<SessionId>>,
    /// Optimistic summary shown while a newly submitted session is starting, so the composer does
    /// not flash back to the empty start page before `Update::Started` and `Update::Sessions` land.
    starting: Signal<Option<PendingStart>>,
    /// Monotonic counter giving each optimistic start a distinct page identity.
    start_seq: Stored<u64>,
    /// Remembers `(real_id, seq)` while the user stays on a session promoted from an optimistic
    /// start, so `shown_page()` stays `ShownPage::Started(seq)` after `starting` clears.
    started_view: Signal<Option<(SessionId, u64)>>,
    drafts: Drafts,
    trouble: Signal<Option<SharedString>>,
    sending: Signal<bool>,
    outgoing: Stored<HashMap<Said, Outgoing>>,
    /// Resting existing sessions with a follow-up send in flight, so the composer immediately
    /// drops stale prompt predictions and shows the working placeholder before `Update::Sessions`.
    pending_sends: Signal<HashMap<SessionId, PendingFollowUp>>,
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
    /// A linked file open to display in Icebow.
    opened_file: Signal<Option<OpenedFile>>,
    saved_linked: Signal<HashMap<(SessionId, String), Saved>>,
    /// Cached user-facing artifacts per session, ordered most recently modified first.
    artifacts: Signal<HashMap<SessionId, Vec<ArtifactFile>>>,
    /// Pending `/artifact [query]` request waiting for the host's fresh `Update::Artifacts`.
    pending_artifact_open: Stored<Option<(SessionId, Option<String>)>>,
    files: Signal<Option<Files>>,
    saved: Signal<HashMap<(SessionId, bool, String), Saved>>,
    place: Stored<Place>,
    elsewhere: bool,
    settings: Signal<Option<HostSettings>>,
    /// Latest forge CLI (`gh`, `glab`) sign-in probe for this host; `None` until the first probe
    /// answers. Kept across Settings tab switches so Connectors opens already populated.
    forge_clis: Signal<Option<Vec<ForgeCliStatus>>>,
    /// Id of the probe currently in flight, if any. A completion applies only while it still
    /// owns this slot, so forget/sign-out supersede a stale probe instead of being overwritten by it.
    forge_clis_probe: Stored<Option<u64>>,
    forge_clis_gen: Stored<u64>,
    checking_agents: Signal<bool>,
    updating: Signal<Option<(Vec<AgentOffer>, bool)>>,
    permissions: Signal<Option<Permissions>>,
    looking: Signal<Option<Looking>>,
    asking: Signal<bool>,
    asking_at_computer: Signal<bool>,
    activity: Signal<HostActivity>,
    /// Whether the host pushes its news to this device itself, from the push token it was given.
    pushes: Signal<bool>,
    host_name: Signal<Option<SharedString>>,
    home: Signal<Option<String>>,
    shows_screen: Signal<bool>,
    screen_control: Signal<bool>,
    screen_clipboard_sync: Signal<bool>,
    screen_clipboard_status: Signal<Option<SharedString>>,
    screen_clipboard_status_seq: Stored<u64>,
    last_pushed_clipboard: Stored<Option<String>>,
    pending_clipboard_notify: Stored<bool>,
    devices: Signal<Vec<Device>>,
    computers: Signal<Vec<Computer>>,
    invited: Signal<Option<Invitation>>,
    pairing: Signal<String>,
    arrived: Signal<Option<String>>,
    trying: Signal<bool>,
    now_ms: Signal<f64>,
    tunnels: Signal<Vec<Tunnel>>,
    tunnel_watch: Stored<tunnels::TunnelWatch>,
    client: Stored<Client>,
    shells: Shells,
    simulators: Simulators,
    canvases: Signal<Vec<Canvas>>,
    pending_canvases: Signal<Vec<CanvasKey>>,
    plugin_answers: Signal<Vec<PluginAnswerEntry>>,
    plugin_update_preview: Signal<Option<icebow_proto::PluginUpdatePreview>>,
    preview_commands: Signal<Vec<IncomingPreviewCommand>>,
    source_items: Signal<Option<(String, String, Vec<PluginSourceItem>)>>,
    source_query_seq: Signal<u64>,
    role_invoked: Signal<Option<(SessionId, SessionId, String, u64)>>,
    ended: Signal<bool>,
    owner: Owner,
    root_owner: Stored<Option<Owner>>,
}

impl PartialEq for Host {
    fn eq(&self, other: &Self) -> bool {
        self.place().home() == other.place().home()
    }
}

impl Eq for Host {}

impl Host {
    pub(crate) fn start(place: Place, shared: Shared) -> Self {
        let cache_enabled = matches!(place, Place::Elsewhere { .. });
        Self::start_inner(place, shared, true, cache_enabled)
    }

    #[cfg(test)]
    pub(crate) fn start_test(place: Place, shared: Shared) -> Self {
        Self::start_inner(place, shared, false, false)
    }

    #[cfg(test)]
    pub(crate) fn start_test_with_cache(place: Place, shared: Shared) -> Self {
        Self::start_inner(place, shared, false, true)
    }

    fn start_inner(place: Place, shared: Shared, listen: bool, cache_enabled: bool) -> Self {
        let root_owner = stored(None);
        let (root, host) = create_root(|| {
            let (heard, updates) = tokio::sync::mpsc::unbounded_channel();
            let elsewhere = matches!(place, Place::Elsewhere { .. });
            let paired_now = elsewhere && icebow_link::paired(place.home());
            let cached = if cache_enabled && paired_now {
                cache::load(place.home(), icebow_link::host_of(place.home()).as_ref())
            } else {
                None
            };
            let (cached_name, initial_sessions, initial_projects, initial_steps_map) = match cached {
                Some(c) => (c.host_name, c.sessions, c.projects, c.steps),
                None => (None, Vec::new(), Vec::new(), HashMap::new()),
            };
            let initial_host_name: Option<SharedString> = cached_name
                .or_else(|| paired_now.then(|| icebow_link::host_name(place.home())).flatten())
                .map(SharedString::from);
            let initial_session_ids: HashSet<SessionId> = initial_sessions.iter().map(|s| s.id.clone()).collect();
            let initial_steps: HashMap<SessionId, Signal<Option<Vec<Step>>>> =
                initial_steps_map.into_iter().map(|(id, steps)| (id, signal(Some(steps)))).collect();
            let client = Client::connect(place.host(), move |update| {
                let _ = heard.send(update);
            });
            let client = stored(client);
            let link = signal(Link::Connecting);
            let host = Self {
                shells: Shells::new(client, link, !elsewhere),
                simulators: Simulators::new(client),
                canvases: signal(Vec::new()),
                pending_canvases: signal(Vec::new()),
                plugin_answers: signal(Vec::new()),
                plugin_update_preview: signal(None),
                preview_commands: signal(Vec::new()),
                source_items: signal(None),
                source_query_seq: signal(0),
                role_invoked: signal(None),
                link,
                offline_settled: signal(false),
                offline_gen: stored(0),
                offline_timer_enabled: listen,
                cache_enabled,
                cache_dirty: stored(false),
                cache_gen: stored(Arc::new(AtomicU64::new(0))),
                transport: signal(None),
                sessions: signal(initial_sessions),
                session_by_id: stored(HashMap::new()),
                session_ids: signal(initial_session_ids),
                sessions_heard: signal(false),
                flush_drafts_after_snapshot: stored(false),
                projects: signal(initial_projects),
                chosen: signal(Vec::new()),
                chosen_used: signal(false),
                agent: signal(None),
                branching: signal(None),
                branches: signal(None),
                chooses_branches: signal(false),
                github: signal(GitHubCache::default()),
                adding: signal(false),
                listing: signal(None),
                file_listing: signal(None),
                tree: signal(FileTree::default()),
                rex_peers: signal(Vec::new()),
                rex_peers_loading: signal(false),
                rex_list: signal(None),
                rex: signal(RexCache::default()),
                rex_feed: stored(rex_feed::RexTerminalFeed::default()),
                rex_pending_ops: stored(rex::PendingRexQueue::default()),
                rex_stream_ready: signal(false),
                rex_stream_unsupported: signal(false),
                rex_stream_state_rev: signal(0),
                rex_text_rev: signal(0),
                kept: signal(None),
                found: signal(None),
                patched: signal(None),
                steps: stored(initial_steps),
                fleeting: stored(HashMap::new()),
                timeline_rev: stored(HashMap::new()),
                sent_along: signal(HashMap::new()),
                pending_first_attachments: signal(HashMap::new()),
                unfolded: stored(HashMap::new()),
                background: signal(None),
                tray: signal(None),
                pictures: shared.pictures,
                shown_host: shared.shown_host,
                open: signal(None),
                drafts: shared.drafts,
                trouble: shared.trouble,
                sending: shared.sending,
                outgoing: stored(HashMap::new()),
                pending_sends: signal(HashMap::new()),
                quiet_sends: stored(Vec::new()),
                starting: signal(None),
                start_seq: stored(0),
                started_view: signal(None),
                side_by_side: shared.side_by_side,
                wrap_lines: shared.wrap_lines,
                changes_full_screen: shared.changes_full_screen,
                shown: signal(None),
                reviewing: signal(None),
                opened_file: signal(None),
                saved_linked: signal(HashMap::new()),
                artifacts: signal(HashMap::new()),
                pending_artifact_open: stored(None),
                files: signal(None),
                saved: signal(HashMap::new()),
                place: stored(place),
                elsewhere,
                settings: signal(None),
                forge_clis: signal(None),
                forge_clis_probe: stored(None),
                forge_clis_gen: stored(0),
                checking_agents: signal(false),
                updating: signal(None),
                permissions: signal(None),
                looking: signal(None),
                asking: signal(false),
                asking_at_computer: signal(false),
                activity: signal(HostActivity::default()),
                pushes: signal(false),
                host_name: signal(initial_host_name),
                home: signal(None),
                shows_screen: signal(false),
                screen_control: signal(false),
                screen_clipboard_sync: signal(is_desktop()),
                screen_clipboard_status: signal(None),
                screen_clipboard_status_seq: stored(0),
                last_pushed_clipboard: stored(None),
                pending_clipboard_notify: stored(false),
                devices: signal(Vec::new()),
                computers: signal(Vec::new()),
                invited: signal(None),
                pairing: signal(String::new()),
                arrived: signal(None),
                trying: signal(false),
                now_ms: signal(unix_ms()),
                tunnels: signal(Vec::new()),
                tunnel_watch: stored(tunnels::TunnelWatch::default()),
                client,
                ended: signal(false),
                owner: Owner::current(),
                root_owner,
            };
            if listen {
                host.arm_offline_grace();
                host.spawn_update_loop(updates);
            }
            host.spawn_clock_loop();
            if listen {
                awake_on_return(host, client, host.ended);
            }
            host.ask_branches_when_chosen();
            host
        });
        root_owner.replace(Some(root));
        host
    }

    fn spawn_update_loop(self, mut updates: tokio::sync::mpsc::UnboundedReceiver<Update>) {
        spawn(async move {
            while let Some(update) = updates.recv().await {
                if self.ended.get_untracked() {
                    break;
                }
                self.hear(update);
            }
        });
    }

    fn spawn_clock_loop(self) {
        spawn(async move {
            loop {
                timer(TICK).await;
                if self.ended.get_untracked() {
                    break;
                }
                self.now_ms.set(unix_ms());
            }
        });
    }

    pub(crate) fn trying(&self) -> bool {
        self.trying.get()
    }

    pub(crate) fn place(&self) -> Place {
        self.place.get()
    }

    pub(crate) fn screen(&self) -> Option<DeviceId> {
        icebow_link::screen_of(self.place().home())
    }

    pub(crate) fn unpair(&self) {
        self.client.with(|client| client.forget());
    }

    pub(crate) fn end(&self) {
        let Some(root) = self.root_owner.replace(None) else { return };
        self.ended.set(true);
        self.shells.shutdown();
        self.client.with(|client| {
            client.forget();
            client.close();
        });
        self.forget();
        root.dispose();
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
        self.clear_cache();
        batch(|| {
            self.forget_sessions_and_drafts();
            self.forget_views_and_files();
            self.forget_host_state();
        });
    }

    pub(super) fn mark_cache_dirty(self) {
        if !self.cache_enabled || self.ended.get_untracked() || !self.sessions_heard.get_untracked() {
            return;
        }
        self.cache_dirty.replace(true);
        let next_gen = self.cache_gen.with(|g| g.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
        set_timeout(cache::CACHE_WRITE_DEBOUNCE, move || {
            self.flush_cache_if_current(next_gen);
        });
    }

    fn flush_cache_if_current(self, expected_gen: u64) {
        if !self.cache_enabled || self.cache_dirty.try_with(|d| *d) != Some(true) {
            return;
        }
        let still_current = self.cache_gen.try_with(|g| g.load(Ordering::Acquire) == expected_gen) == Some(true);
        if still_current && !self.ended.get_untracked() {
            self.write_cache_async(expected_gen);
        }
    }

    pub(crate) fn flush_cache_now(self) {
        if !self.cache_enabled || self.ended.get_untracked() || !self.cache_dirty.get() {
            return;
        }
        let next_gen = self.cache_gen.with(|g| g.fetch_add(1, Ordering::AcqRel).wrapping_add(1));
        self.write_cache_async(next_gen);
    }

    fn write_cache_async(self, write_gen: u64) {
        self.cache_dirty.replace(false);
        let home = self.place().home().clone();
        let host_name = self.host_name.get_untracked().map(|s| s.to_string());
        let sessions = self.sessions.get_untracked();
        let projects = self.projects.get_untracked();
        let open_session = self.open.get_untracked();
        let steps: HashMap<SessionId, Vec<Step>> = self.steps.with(|all| {
            all.iter().filter_map(|(id, sig)| sig.with_untracked(|s| s.clone()).map(|s| (id.clone(), s))).collect()
        });
        let guard = self.cache_gen.with(|g| Arc::clone(g));
        self.task(async move {
            let _ = off_thread(move || {
                let host_id = icebow_link::host_of(&home);
                if host_id.is_none() {
                    return;
                }
                let snap = cache::build_snapshot(host_id, host_name, sessions, projects, open_session.as_ref(), &steps);
                cache::save_if_current(&home, &snap, &guard, write_gen);
            })
            .await;
        });
    }

    fn clear_cache(self) {
        self.cache_dirty.replace(false);
        self.cache_gen.with(|g| g.fetch_add(1, Ordering::AcqRel));
        if self.elsewhere {
            cache::clear(self.place().home());
        }
    }

    fn forget_sessions_and_drafts(&self) {
        self.sessions.set(Vec::new());
        self.sync_session_signals(&[]);
        self.sessions_heard.set(false);
        self.projects.set(Vec::new());
        self.chosen.set(Vec::new());
        self.chosen_used.set(false);
        self.agent.set(None);
        self.branching.set(None);
        self.branches.set(None);
        self.chooses_branches.set(false);
        self.steps.with(|all| {
            for sig in all.values() {
                if sig.with_untracked(Option::is_some) {
                    sig.set(None);
                }
            }
            all.clear();
        });
        self.fleeting.with(|all| {
            for sig in all.values() {
                if sig.with_untracked(|f| f.saying.is_some() || f.busy.is_some()) {
                    sig.set(Fleeting::default());
                }
            }
            all.clear();
        });
        self.timeline_rev.with(|all| {
            for sig in all.values() {
                sig.update(|rev| *rev = rev.wrapping_add(1));
            }
            all.clear();
        });
        self.sent_along.set(HashMap::new());
        self.pending_first_attachments.set(HashMap::new());
        self.unfolded.with(HashMap::clear);
        self.open_as(None);
        self.starting.set(None);
        self.started_view.set(None);
        self.outgoing.with(HashMap::clear);
        self.pending_sends.set(HashMap::new());
        self.quiet_sends.with(Vec::clear);
        self.drafts.forget_host(self.place().home());
    }

    fn forget_views_and_files(&self) {
        self.github.set(GitHubCache::default());
        self.adding.set(false);
        self.listing.set(None);
        self.kept.set(None);
        self.found.set(None);
        self.patched.set(None);
        self.background.set(None);
        self.tray.set(None);
        self.canvases.set(Vec::new());
        self.pending_canvases.set(Vec::new());
        self.plugin_answers.set(Vec::new());
        self.source_items.set(None);
        self.source_query_seq.set(0);
        self.role_invoked.set(None);
        self.shown.set(None);
        self.reviewing.set(None);
        self.opened_file.set(None);
        self.files.set(None);
        self.saved.set(HashMap::new());
    }

    fn forget_host_state(&self) {
        self.settings.set(None);
        self.forge_clis.set(None);
        let _ = self.forge_clis_gen.try_with(|generation| *generation = generation.wrapping_add(1));
        let _ = self.forge_clis_probe.try_with(|probe| *probe = None);
        self.checking_agents.set(false);
        self.updating.set(None);
        self.permissions.set(None);
        self.looking.set(None);
        self.asking.set(false);
        self.asking_at_computer.set(false);
        self.activity.set(HostActivity::default());
        self.pushes.set(false);
        self.host_name.set(None);
        self.home.set(None);
        self.shows_screen.set(false);
        self.devices.set(Vec::new());
        self.computers.set(Vec::new());
        self.invited.set(None);
        self.stop_all_forwards();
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
                batch(|| {
                    self.chosen.update(|chosen| chosen.push(new.id.clone()));
                    self.chosen_used.set(false);
                    self.adding.set(false);
                });
            }
        }
        self.chosen.update(|chosen| chosen.retain(|id| projects.iter().any(|project| project.id == *id)));
        self.projects.set(projects);
        self.mark_cache_dirty();
    }

    fn task(&self, task: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| drop(spawn(task)));
    }

    pub(crate) fn ask(&self, call: Call) -> bool {
        self.client.with(|client| client.ask(call))
    }

    pub(crate) fn command(&self, call: Call) {
        if !self.ask(call) {
            self.say("The host did not hear that.");
        }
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

    /// True once a disconnected host has remained unreachable past [`OFFLINE_SETTLE_DELAY`].
    pub(crate) fn offline_settled(&self) -> bool {
        self.offline_settled.get()
    }

    #[cfg(test)]
    pub(crate) fn set_offline_settled_for_test(&self, settled: bool) {
        self.offline_settled.set(settled);
    }

    pub(crate) fn arm_offline_grace(self) {
        let epoch = self.offline_gen.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        let _ = self.offline_settled.try_set(false);
        if !self.offline_timer_enabled {
            return;
        }
        set_timeout(OFFLINE_SETTLE_DELAY, move || {
            let still_current = self.offline_gen.try_with(|g| *g == epoch) == Some(true);
            let active = still_current
                && !self.ended.get_untracked()
                && self
                    .link
                    .with_untracked(|link| matches!(link, Link::Connecting | Link::Unreachable | Link::Lost(_)));
            if active {
                let _ = self.offline_settled.try_set(true);
            }
        });
    }

    pub(crate) fn clear_offline_grace(self) {
        let _ = self.offline_gen.try_with(|g| {
            *g = g.wrapping_add(1);
        });
        let _ = self.offline_settled.try_set(false);
    }

    pub(crate) fn transport(&self) -> Option<icebow_client::Transport> {
        self.transport.get()
    }

    pub(crate) fn connected(&self) -> bool {
        self.link.with(|link| *link == Link::Connected)
    }

    /// Whether this host has delivered its initial sessions snapshot.
    pub(crate) fn sessions_heard(&self) -> bool {
        self.sessions_heard.get()
    }

    /// Whether the chosen folder(s) were already used to start a session, so a fresh start page
    /// should refresh to the latest used project.
    pub(crate) fn chosen_used(&self) -> bool {
        self.chosen_used.get()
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

    pub(crate) fn with_sessions<R>(&self, f: impl FnOnce(&[SessionSummary]) -> R) -> R {
        self.sessions.with(|sessions| f(sessions))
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

    /// The logo each of its projects' folders gives it, by the project's name.
    pub(crate) fn project_logos(&self) -> Vec<(String, String)> {
        self.projects
            .with(|all| all.iter().filter_map(|project| Some((project.name.clone(), project.logo.clone()?))).collect())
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

    fn write_downloaded_picture(name: &str, src: &str, bg: [u8; 3]) -> Result<(PathBuf, String), String> {
        let (bytes, ext) = picture_bytes(src, bg)?;
        let folder = downloads();
        std::fs::create_dir_all(&folder).map_err(|why| format!("Could not prepare downloads folder: {why}"))?;
        let file_name = unique_file_name(&folder, &picture_file_name(name, ext));
        let place = folder.join(&file_name);
        std::fs::write(&place, bytes).map_err(|why| format!("That picture could not be saved: {why}"))?;
        Ok((place, file_name))
    }

    /// Saves the picture (or sketch, rasterized to PNG) at `src` to downloads and, on mobile,
    /// opens the system share sheet so it can be saved to Photos or Files.
    pub(crate) fn save_picture(&self, name: SharedString, src: SharedString, on_saved: Rc<dyn Fn()>) {
        let host = *self;
        let name = name.to_string();
        let src = src.to_string();
        let bg = card_rgb();
        self.task(async move {
            let saved = off_thread(move || Self::write_downloaded_picture(&name, &src, bg)).await;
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
        self.load_artifacts(session);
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

    pub(crate) fn shells(&self) -> Shells {
        self.shells
    }

    pub(crate) fn simulators(&self) -> Simulators {
        self.simulators
    }

    pub(crate) fn all_canvases(&self) -> Vec<Canvas> {
        self.canvases.get()
    }

    pub(crate) fn session_canvases(&self, session: &SessionId) -> Vec<Canvas> {
        self.canvases.with(|list| list.iter().filter(|c| c.scope.session_id() == Some(session)).cloned().collect())
    }

    pub(crate) fn canvas(&self, scope: &CanvasScope, producer: &str, id: &str) -> Option<Canvas> {
        self.canvases
            .with(|list| list.iter().find(|c| &c.scope == scope && c.producer == producer && c.id == id).cloned())
    }

    pub(crate) fn has_pending_canvases(&self) -> bool {
        self.pending_canvases.with(|list| !list.is_empty())
    }

    pub(crate) fn take_ready_canvas_opens(&self, open_session: Option<&SessionId>) -> Vec<CanvasKey> {
        let has_ready = self.pending_canvases.with_untracked(|pending| {
            !pending.is_empty()
                && self
                    .canvases
                    .with_untracked(|canvases| pending.iter().any(|key| key.is_ready(open_session, canvases)))
        });
        if !has_ready {
            return Vec::new();
        }
        let mut ready = Vec::new();
        self.canvases.with_untracked(|canvases| {
            self.pending_canvases.update(|pending| {
                ready = take_ready_canvases(pending, open_session, canvases);
            });
        });
        ready
    }

    pub(super) fn queue_canvas_open(&self, key: CanvasKey) {
        self.pending_canvases.update(|pending| queue_pending_canvas(pending, key));
    }

    pub(super) fn remove_pending_canvas(&self, key: &CanvasKey) {
        if self.pending_canvases.with_untracked(|pending| pending.iter().any(|existing| existing == key)) {
            self.pending_canvases.update(|pending| {
                remove_pending_canvas_key(pending, key);
            });
        }
    }

    pub(crate) fn plugin_answers(&self) -> Vec<PluginAnswerEntry> {
        self.plugin_answers.get()
    }

    pub(crate) fn role_invoked(&self) -> Option<(SessionId, SessionId, String, u64)> {
        self.role_invoked.get()
    }

    pub(crate) fn shared_config(&self) -> Option<SharedConfig> {
        self.settings.with(|settings| settings.as_ref().and_then(|s| s.shared_config.clone()))
    }

    fn take_role_draft(&self, body: String, starts: bool) -> Unsent {
        batch(|| {
            let taken = self.drafts.take(body);
            if starts {
                self.branching.set(None);
            }
            taken
        })
    }

    /// Invokes a `@provider` sidecar bound to the open session, or creates a new draft session
    /// with the sidecar when called from the blank New Session composer.
    pub(crate) fn consult_sidecar(
        &self,
        agent: &str,
        body: String,
        model: Option<String>,
        effort: Option<String>,
        access: SidecarAccess,
        context_mode: SidecarContextMode,
    ) {
        let open = self.open.get_untracked();
        let starts = open.is_none();
        let branching = untracked(|| self.can_branch().then(|| self.branching()));
        let Unsent { draft: text, attached, .. } = self.take_role_draft(body, starts);
        let home = self.place().home().clone();
        let mut local_files = Vec::new();
        let mut host_files = Vec::new();
        for item in attached {
            match item {
                crate::drafts::DraftAttachment::Local(path) => local_files.push(path),
                crate::drafts::DraftAttachment::Remote(remote) => {
                    if remote.host != home {
                        self.say(format!(
                            "Remove files from {} before asking @{} on {}.",
                            remote.host_name,
                            agent,
                            self.computer_name()
                        ));
                        return;
                    }
                    host_files.push(remote.path);
                }
            }
        }
        let projects = if starts { self.chosen.get_untracked() } else { Vec::new() };
        let main_agent = if starts { self.agent.get_untracked() } else { None };
        let agent = agent.to_owned();
        let make_call = move |files: Vec<String>| {
            Call::Consult(ConsultSidecar {
                session: open.clone(),
                agent,
                model,
                effort,
                access,
                context_mode,
                text,
                files,
                host_files,
                reset: false,
                wait_seconds: None,
                projects,
                folders: Vec::new(),
                branching,
                main_agent,
            })
        };
        if !(self.elsewhere && !local_files.is_empty()) {
            self.command(make_call(where_they_are(&local_files)));
            return;
        }
        self.upload_role_files(local_files, make_call);
    }

    fn upload_role_files(&self, files: Vec<PathBuf>, make_call: impl FnOnce(Vec<String>) -> Call + 'static) {
        let address = self.place().host();
        self.sending.set(true);
        let host = *self;
        self.task(async move {
            let uploaded = off_thread(move || icebow_client::attach(&address, &files)).await;
            host.sending.set(false);
            match uploaded {
                Some(Ok(files)) => host.command(make_call(files)),
                Some(Err(why)) => host.say(why),
                None => host.say("That could not be sent."),
            }
        });
    }

    pub(crate) fn run(&self, session: &SessionId, command: SharedString) {
        match self.connected() {
            true => self.shells.run(session.clone(), command.to_string()),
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
        let open = self.open_session();
        let session = self.open.get_untracked().filter(|_| open.is_some());
        let projects = self.chosen.get_untracked();
        let folder = if self.elsewhere {
            None
        } else {
            let session_paths = open.map(|summary| summary.project_paths).unwrap_or_default();
            let chosen_paths: Vec<String> = self.projects.with_untracked(|known| {
                projects
                    .iter()
                    .filter_map(|id| known.iter().find(|project| &project.id == id).map(|project| project.path.clone()))
                    .collect()
            });
            crate::terminal::preferred_local_folder(&session_paths, &chosen_paths)
        };
        Start { session, projects, folder }
    }

    /// The open session, once the host lists it. Only a session the host knows: what acts on the
    /// open session asks this, never [`Self::shown_session`].
    pub(crate) fn open_session(&self) -> Option<SessionSummary> {
        let open = self.open.get()?;
        self.session_signal(&open).get()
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

    /// Stable page identity for [`Self::shown_session`]: stays constant when an optimistic start
    /// resolves to its real `SessionId` and enters `sessions`.
    pub(crate) fn shown_page(&self) -> Option<ShownPage> {
        let shown_id = self.shown_session().map(|session| session.id);
        self.starting.with(|starting| {
            self.started_view.with(|view| resolve_shown_page(shown_id.as_ref(), starting.as_ref(), view.as_ref()))
        })
    }

    /// The live `SessionId` backing `page`, updating in place when a [`ShownPage::Started`] page
    /// receives its real id from the host.
    pub(crate) fn page_session_id(&self, page: &ShownPage) -> Option<SessionId> {
        self.starting.with(|starting| {
            self.started_view.with(|view| resolve_page_session_id(page, starting.as_ref(), view.as_ref()))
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

    pub(super) fn is_shown_host_untracked(&self) -> bool {
        self.shown_host.with_untracked(|shown| shown == self.place().home())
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

    /// Latest GitHub/GitLab CLI sign-in status from this host, or `None` while its first probe
    /// is still running. Reading subscribes the caller to updates.
    pub(crate) fn forge_clis(&self) -> Option<Vec<ForgeCliStatus>> {
        self.forge_clis.get()
    }

    /// Whether the GitHub connector (`gh` for github.com) is signed in on this host: `Some(false)`
    /// only when `gh` is missing or said no one is signed in, and `None` while that is not known,
    /// including when its check could not finish (a slow or missing network), so GitHub is never
    /// hidden for that. Reading subscribes the caller to updates.
    pub(crate) fn github_signed_in(&self) -> Option<bool> {
        let clis = self.forge_clis()?;
        let gh = clis.iter().find(|c| c.kind == ForgeKind::GitHub && c.host.eq_ignore_ascii_case("github.com"))?;
        if gh.authenticated {
            Some(true)
        } else if !gh.installed || gh.signed_out {
            Some(false)
        } else {
            None
        }
    }

    pub(crate) fn forge_clis_untracked(&self) -> Option<Vec<ForgeCliStatus>> {
        self.forge_clis.try_get().flatten()
    }

    /// Records a probe result obtained outside [`Self::refresh_forge_clis`] (sign-out), superseding
    /// any probe still in flight so its older answer cannot resurrect the previous state.
    pub(crate) fn set_forge_clis(&self, statuses: Vec<ForgeCliStatus>) {
        let _ = self.forge_clis_gen.try_with(|generation| *generation = generation.wrapping_add(1));
        let _ = self.forge_clis_probe.try_with(|probe| *probe = None);
        let _ = self.forge_clis.try_set(Some(statuses));
    }

    /// Asks the host which forge CLIs (`gh`, `glab`) are signed in. Keeps the previous answer
    /// until a new one arrives and skips overlapping probes. A failed probe keeps the previous
    /// answer (or stays unloaded, so the next trigger retries) rather than claiming nothing is
    /// connected.
    pub(crate) fn refresh_forge_clis(self) {
        if !self.connected() {
            return;
        }
        let Some(probe_id) = self.forge_clis_gen.try_with(|generation| {
            *generation = generation.wrapping_add(1);
            *generation
        }) else {
            return;
        };
        let claimed = self.forge_clis_probe.try_with(|probe| {
            if probe.is_some() {
                false
            } else {
                *probe = Some(probe_id);
                true
            }
        });
        if claimed != Some(true) {
            return;
        }
        let asker = self.asker();
        self.task(async move {
            let outcome = off_thread(move || {
                let raw = asker.ask(Call::ProbeForgeCli {}, Duration::from_secs(6))?;
                let val = raw.get("clis").cloned().unwrap_or(raw);
                serde_json::from_value::<Vec<ForgeCliStatus>>(val).map_err(|e| e.to_string())
            })
            .await;
            // Superseded by forget/sign-out (or disposed): leave the slot to its new owner.
            if self.forge_clis_probe.try_with(|probe| *probe == Some(probe_id)) != Some(true) {
                return;
            }
            let _ = self.forge_clis_probe.try_with(|probe| *probe = None);
            if let Some(Ok(list)) = outcome {
                let _ = self.forge_clis.try_set(Some(list));
            }
        });
    }

    pub(crate) fn set(&self, key: &str, value: &str) {
        if let Some(option_id) = self.draft_option_for_setting_key(key) {
            self.drafts.clear_preferred_option(self.place().home(), option_id);
        }
        if !self.ask(Call::Set { key: key.to_owned(), value: value.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn permissions(&self) -> Option<Permissions> {
        self.permissions.get()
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

    pub(crate) fn open_files(&self, session: &SessionId, attached: bool) {
        let open = Files { session: session.clone(), from: None, files: Vec::new(), attached };
        let asks = open.asks();
        self.files.set(Some(open));
        if !self.ask(asks) {
            self.files.set(None);
            self.say("The host did not hear that.");
        }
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

    fn open_files_entry(&self) -> Option<(SessionId, bool, String)> {
        self.files.with_untracked(|files| {
            files.as_ref().and_then(|files| Some((files.session.clone(), files.attached, files.from.clone()?)))
        })
    }

    fn saved_outcome(called: &str, fetched: Option<Result<PathBuf, String>>) -> (Saved, Option<PathBuf>, String) {
        match fetched {
            Some(Ok(place)) => {
                let says = format!("Saved {called} to {}.", folder_name(&place));
                (Saved::At(place.clone()), Some(place), says)
            }
            Some(Err(why)) => (Saved::Failed, None, why),
            None => (Saved::Failed, None, format!("{called} could not be saved.")),
        }
    }

    pub(crate) fn save(&self, name: &str) {
        let Some((session, attached, from)) = self.open_files_entry() else {
            return;
        };
        let key = (session, attached, name.to_owned());
        let (host, name) = (*self, name.to_owned());
        self.saved.update(|saved| drop(saved.insert(key.clone(), Saved::Saving)));
        self.task(async move {
            let (asked, called) = (from, name.clone());
            let fetched = off_thread(move || icebow_client::save(&asked, &called, &downloads())).await;
            let short = name.rsplit('/').next().unwrap_or(&name);
            let (now, share_place, says) = Self::saved_outcome(short, fetched);
            if cfg!(any(target_os = "ios", target_os = "android"))
                && let Some(place) = &share_place
            {
                let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
            }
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

    pub(crate) fn open_saved(&self, name: &str) {
        let Some(Saved::At(place)) = self.saved(name) else { return };
        if is_desktop() && is_safe_os_open(&place) {
            drop(open_path(place));
        } else {
            self.show_saved(name);
        }
    }

    /// Opens `path`, a file the words of `session` name, in the editor this computer opens things in.
    pub(crate) fn open_file(&self, session: &SessionId, path: &str) {
        if !self.ask(Call::OpenFile { session: session.clone(), path: path.to_owned() }) {
            self.say("The host did not hear that.");
        }
    }

    /// Reads `path`, a linked file of `session` (such as an Antigravity artifact or handed-over
    /// file), to display, open, or download in Icebow.
    pub(crate) fn read_file(&self, session: &SessionId, path: &str) {
        let name = SharedString::from(linked_file_name(path));
        self.opened_file.set(Some(OpenedFile {
            session: session.clone(),
            path: path.to_owned(),
            name,
            loaded: None,
            from: None,
        }));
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

    pub(crate) fn artifacts_of(&self, session: &SessionId) -> Vec<ArtifactFile> {
        self.artifacts.with(|all| all.get(session).cloned().unwrap_or_default())
    }

    pub(crate) fn load_artifacts(&self, session: &SessionId) {
        if self.connected() {
            let _ = self.ask(Call::ListArtifacts { session: session.clone() });
        }
    }

    /// Refreshes `session`'s artifacts and opens the best match for `query` (or the most recently
    /// updated artifact when `query` is `None`) in Icebow's Right Stage file viewer.
    pub(crate) fn open_artifact(&self, session: &SessionId, query: Option<String>) {
        self.pending_artifact_open.replace(Some((session.clone(), query)));
        if !self.ask(Call::ListArtifacts { session: session.clone() }) {
            self.pending_artifact_open.replace(None);
            self.say("The host did not hear that.");
        }
    }

    pub(crate) fn saved_linked(&self, session: &SessionId, path: &str) -> Option<Saved> {
        self.saved_linked.with(|saved| saved.get(&(session.clone(), path.to_owned())).cloned())
    }

    /// Downloads the currently opened linked file into local downloads (and on mobile shares it,
    /// or on desktop opens it with the OS default app when `open_after` is true and safe).
    pub(crate) fn save_opened_file(&self, open_after: bool) {
        let Some(open) = self.opened_file.get_untracked() else { return };
        let Some(loaded) = open.loaded else { return };
        let key = (open.session.clone(), loaded.path.clone());
        let current = self.saved_linked.with_untracked(|saved| saved.get(&key).cloned());
        match current {
            Some(Saved::Saving) => return,
            Some(Saved::At(place)) => {
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    self.task(async move {
                        let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
                    });
                } else if open_after && is_desktop() && is_safe_os_open(&place) {
                    drop(open_path(place));
                } else {
                    drop(reveal_path(place));
                }
                return;
            }
            None | Some(Saved::Failed) => {}
        }
        let Some(from) = open.from.filter(|_| !loaded.download.is_empty()) else {
            self.say("This host does not support downloading that file.");
            return;
        };
        let host = *self;
        let download = loaded.download.clone();
        let display_name = loaded.name.clone();
        self.saved_linked.update(|saved| drop(saved.insert(key.clone(), Saved::Saving)));
        self.task(async move {
            let fetched = off_thread(move || icebow_client::save(&from, &download, &downloads())).await;
            let (now, saved_place, says) = Self::saved_outcome(&display_name, fetched);
            if let Some(place) = &saved_place {
                if cfg!(any(target_os = "ios", target_os = "android")) {
                    let _ = nsh_extra::share::show(nsh_extra::share::ShareRequest::new().file(place)).await;
                } else if open_after && is_desktop() && is_safe_os_open(place) {
                    drop(open_path(place));
                }
            }
            host.saved_linked.update(|saved| drop(saved.insert(key, now)));
            host.say(says);
        });
    }

    /// Opens the currently opened linked file with the OS default app (directly on a local host,
    /// or after downloading on a remote desktop).
    pub(crate) fn open_opened_file(&self) {
        let Some(open) = self.opened_file.get_untracked() else { return };
        let Some(loaded) = open.loaded else { return };
        if !self.elsewhere() && is_desktop() {
            let path = PathBuf::from(&loaded.path);
            if is_safe_os_open(&path) {
                drop(open_path(path));
            } else {
                drop(reveal_path(path));
            }
            return;
        }
        self.save_opened_file(true);
    }

    /// Reveals the currently opened linked file in Finder / Explorer: the original file on a local
    /// host, or the downloaded copy on a remote host.
    pub(crate) fn reveal_opened_file(&self) {
        let Some(open) = self.opened_file.get_untracked() else { return };
        let Some(loaded) = open.loaded else { return };
        if !self.elsewhere() && is_desktop() {
            drop(reveal_path(loaded.path));
            return;
        }
        let key = (open.session, loaded.path);
        if let Some(Saved::At(place)) = self.saved_linked.with_untracked(|saved| saved.get(&key).cloned()) {
            drop(reveal_path(place));
        }
    }

    pub(crate) fn attached_from(&self, session: &SessionId) -> Option<String> {
        self.sent_along.with(|all| all.get(session).map(|along| along.from.clone()))
    }
}

/// Match rank for a session artifact against a lowercased/trimmed query: exact filename (0),
/// exact stem without extension (1), filename prefix (2), filename substring (3), path substring (4).
pub(crate) fn artifact_match_rank(artifact: &ArtifactFile, query: &str) -> Option<u8> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let name = artifact.name.to_ascii_lowercase();
    if name == q {
        return Some(0);
    }
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    if stem == q {
        return Some(1);
    }
    if name.starts_with(&q) {
        return Some(2);
    }
    if name.contains(&q) {
        return Some(3);
    }
    if artifact.path.to_ascii_lowercase().contains(&q) {
        return Some(4);
    }
    None
}

/// Picks the best artifact matching `query` from a list already ordered most recently modified first.
pub(crate) fn pick_artifact<'a>(artifacts: &'a [ArtifactFile], query: Option<&str>) -> Option<&'a ArtifactFile> {
    let query = query.map(str::trim).filter(|q| !q.is_empty());
    let Some(q) = query else {
        return artifacts.first();
    };
    artifacts
        .iter()
        .filter_map(|artifact| Some((artifact_match_rank(artifact, q)?, artifact)))
        .min_by_key(|(rank, _)| *rank)
        .map(|(_, artifact)| artifact)
}

/// An incoming host-initiated live dev preview command waiting to be handled by `PreviewSurface`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct IncomingPreviewCommand {
    pub seq: u64,
    pub request_id: String,
    pub session: SessionId,
    pub command: icebow_proto::PreviewCommand,
}

mod cache;
mod hear;
mod pictures;
mod rex;
pub(crate) use rex::layout_resize_split;
mod rex_feed;
pub(crate) use rex_feed::RexSizeMismatch;
mod send;
mod sessions;
mod tree;
pub(crate) use tree::FileTree;
mod tunnels;
use pictures::{card_rgb, linked_file_name, picture_bytes, picture_data_uri, picture_file_name, unique_file_name};
#[cfg(test)]
mod tests;
