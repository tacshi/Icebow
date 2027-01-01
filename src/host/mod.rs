use crate::i18n::{tr, tr_args, tr_args_string, tr_string};
use icebow_ground::{IN_BROWSER, files as device_files, off_thread};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use icebow_client::{Client, ForgeItem, Link, Printed, Said, Step, StepDelta, Update};
use icebow_link::{Given, Invitation};
use icebow_proto::{
    AgentCommand, AgentOffer, AgentOption, AppAct, ArtifactFile, Base, Branches, Branching, Brought, BrowseSort, Call,
    Canvas, CanvasFocus, CanvasScope, Chosen, Computer, ConsultSidecar, Device, DeviceId, FileListing, FolderListing,
    ForgeCliStatus, ForgeRemote, Found, FoundFile, GitHubDetail, GitHubList, HandedFile, HostActivity, HostId,
    HostSettings, KeptFolder, ManagedProjectStatus, Opener, PasswordAsk, Patched, Permissions, PluginAudioCommand,
    PluginNoticeCommand, PluginSourceItem, PluginSummary, Project, ProjectId, Quote, Request, Saying, SessionId,
    SessionState, SessionSummary, SettingNow, SharedConfig, ShownFile, SidecarAccess, SidecarContextMode,
    SimulatorButton, SpeechNews, TeamSnapshot, TeamTaskEdit,
};
use nsh_core::{element::create_root, platform::Lifecycle, prelude::*, time::unix_ms};

use crate::{
    drafts::{DraftAttachment, Drafts, LineOf, Reply, Unsent},
    looking::Looking,
    simulator::Simulators,
    terminal::{Shells, Start},
    timeline::{self, Block, Folds, Going, HostClock, Now},
};

pub(crate) use files::pictures::{MAX_AUTO_IMAGE_PREVIEW, image_preview_url, is_image_name, is_image_path};
pub(crate) use sessions::HostLoad;
pub(crate) use types::{
    Background, CanvasKey, Files, ForgeReposCacheState, IncomingPreviewCommand, OpenedFile, Pictures, Place,
    PluginAnswerEntry, Pointed, Reviewed, RexCache, Saved, Shown, Tunnel, artifact_match_rank, canonical_remote_key,
    device_name, downloads, is_safe_os_open, pick_artifact, provide_downloads_override, remote_short_name,
    this_computer, this_device,
};
use types::{
    PendingCanvas, folder_name, from_home, queue_pending_canvas, remove_pending_canvas_key, take_ready_canvases,
    updated, where_they_are,
};

const OFFER_LASTS: Duration = Duration::from_secs(5 * 60);
const TICK: Duration = Duration::from_secs(30);
const TROUBLE_SHOWS: Duration = Duration::from_secs(5);
const LOOK_AFTER: Duration = Duration::from_millis(40);
const CLIPBOARD_STATUS_SHOWS: Duration = Duration::from_secs(2);

static TROUBLE_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) struct SendingGuard(Signal<usize>);

impl Drop for SendingGuard {
    fn drop(&mut self) {
        if let Some(n) = untracked(|| self.0.try_get()) {
            let _ = self.0.try_set(n.saturating_sub(1));
        }
    }
}

/// One model a team's lead may start teammates with, as many times as it needs, chosen in the
/// inline New Session Team strip or mid-session setup panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TeamDraftMember {
    pub uid: u64,
    pub spec: icebow_proto::TeamStartMember,
    /// Human-readable model label (when `spec.model` is an internal value).
    pub model_name: Option<String>,
    /// Human-readable effort label (when `spec.effort` is an internal value).
    pub effort_name: Option<String>,
}

/// The models a team's lead may use (none leaves the choice to it). The one for New Session
/// composition is shared with [`Host`] so failed sends restore it alongside the message draft.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TeamDraft {
    pub enabled: bool,
    pub members: Vec<TeamDraftMember>,
}

impl TeamDraft {
    /// Puts `member` in its row, keeping what that says to use it for, or in a new one.
    pub(crate) fn put(&mut self, mut member: TeamDraftMember) {
        match self.members.iter_mut().find(|m| m.uid == member.uid) {
            Some(row) => {
                member.spec.focus = std::mem::take(&mut row.spec.focus);
                *row = member;
            }
            None => self.members.push(member),
        }
    }

    pub(crate) fn set_focus(&mut self, uid: u64, focus: &str) {
        if let Some(m) = self.members.iter_mut().find(|m| m.uid == uid) {
            m.spec.focus = focus.chars().take(icebow_proto::MAX_TASK_TITLE_CHARS).collect();
        }
    }

    pub(crate) fn remove(&mut self, uid: u64) {
        self.members.retain(|m| m.uid != uid);
    }

    /// What goes to the host. `can_branch`, whether the work is in a repository, is for older hosts,
    /// which take from each row whether to use a new worktree instead of leaving it to the lead.
    pub(crate) fn to_team_start(&self, can_branch: bool) -> icebow_proto::TeamStart {
        icebow_proto::TeamStart {
            members: self
                .members
                .iter()
                .map(|m| {
                    let mut spec = m.spec.clone();
                    spec.focus = spec.focus.trim().to_owned();
                    spec.worktree = can_branch;
                    spec
                })
                .collect(),
        }
    }
}

/// What was said and is on its way to the host, kept to be put back in the Line it was said in
/// if it is not sent, with where the new session it starts was to work.
struct Outgoing {
    line: LineOf,
    /// The Stage's reply it was written in, when that was not the Line.
    reply: Option<Reply>,
    said: Unsent,
    branching: Option<Branching>,
    team: Option<TeamDraft>,
    optimistic_follow_up: bool,
    pending_follow_up_message: Option<u64>,
    pending_role: Option<u64>,
    pending_sidecar_message: Option<(Host, SessionId, u64)>,
}

#[derive(Clone, Copy)]
struct HostClipboardSync {
    enabled: Signal<bool>,
    status: Signal<Option<SharedString>>,
    status_seq: Stored<u64>,
    last_pushed: Stored<Option<String>>,
    pending_notify: Stored<bool>,
}

impl HostClipboardSync {
    fn new() -> Self {
        Self {
            enabled: signal(is_desktop()),
            status: signal(None),
            status_seq: stored(0),
            last_pushed: stored(None),
            pending_notify: stored(false),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Shared {
    shown_host: Signal<PathBuf>,
    pictures: Signal<Option<Pictures>>,
    drafts: Drafts,
    team_draft: Signal<TeamDraft>,
    trouble: Signal<Option<(u64, SharedString)>>,
    side_by_side: Signal<Option<bool>>,
    wrap_lines: Signal<Option<bool>>,
}

impl Shared {
    pub(crate) fn new(shown_host: Signal<PathBuf>) -> Self {
        Self {
            shown_host,
            pictures: signal(None),
            drafts: Drafts::new(),
            team_draft: signal(TeamDraft::default()),
            trouble: signal(None),
            side_by_side: signal(None),
            wrap_lines: signal(None),
        }
    }

    pub(crate) fn drafts(&self) -> Drafts {
        self.drafts
    }

    pub(crate) fn team_draft(&self) -> Signal<TeamDraft> {
        self.team_draft
    }

    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.trouble.with(|slot| slot.as_ref().map(|(_, msg)| msg.clone()))
    }
}

/// The plan open to read whole: one the session keeps, else the one its agent asks to carry out.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reviewing {
    session: SessionId,
    kept: Option<SharedString>,
}

const AWAY_AWAKE_THRESHOLD_MS: f64 = 5_000.0;
const MOBILE_PROLONGED_INACTIVE_DEFER_MS: f64 = 35_000.0;

fn handle_lifecycle(
    host: Host,
    client: Stored<Client>,
    away: Stored<bool>,
    behind_since_ms: Stored<Option<f64>>,
    state: Lifecycle,
) {
    match state {
        Lifecycle::Background => {
            away.with(|away| *away = true);
            behind_since_ms.with(|since| {
                since.get_or_insert_with(unix_ms);
            });
            client.with(|client| client.set_background(true));
            host.flush_cache_now();
            host.flush_card_inputs();
        }
        Lifecycle::Inactive => {
            behind_since_ms.with(|since| {
                since.get_or_insert_with(unix_ms);
            });
            // On desktop, uncovering an unfocused window transitions `Background -> Inactive`:
            // it is visible again, so restore foreground client timings, fresh relative timestamps,
            // and remote-screen polling while keeping `away` set for full `Active` wake-up work.
            if cfg!(not(any(target_os = "ios", target_os = "android"))) && away.get() {
                client.with(|client| client.set_background(false));
                host.now_ms.set(host.clock().now_ms());
                if host.looking.with_untracked(Option::is_some) {
                    host.look();
                }
            }
            host.flush_cache_now();
            host.flush_card_inputs();
        }
        Lifecycle::Active => {
            client.with(|client| client.set_background(false));
            host.now_ms.set(host.clock().now_ms());
            if host.looking.with_untracked(Option::is_some) {
                host.look();
            }
            let woke_from_background = away.replace(false);
            let away_ms = behind_since_ms.replace(None).map(|since| (unix_ms() - since).max(0.0));
            // On mobile, `ClientTsnet` handles `Background -> Active` (and prolonged
            // `Inactive -> Active`) by rebinding `tsnet` and `iroh` first and then bumping
            // `network_epoch` to call `host.reconnect()` on every remote host. Sending
            // `client.awake()` or `Call::InFront` immediately here would write onto pre-rebind
            // sockets and race with `tsnet` recovery.
            let deferred_mobile_recovery = cfg!(any(target_os = "ios", target_os = "android"))
                && host.elsewhere()
                && (woke_from_background || away_ms.is_some_and(|ms| ms >= MOBILE_PROLONGED_INACTIVE_DEFER_MS));
            if deferred_mobile_recovery {
                if !untracked(|| host.connected()) {
                    host.arm_offline_grace();
                }
                return;
            }
            let promote_open = || {
                if let Some(open) = host.open.get_untracked() {
                    host.follow(&open);
                }
                host.rex_resync_watch();
            };
            if woke_from_background {
                if !untracked(|| host.connected()) {
                    host.arm_offline_grace();
                }
                promote_open();
                client.with(|client| client.awake());
            } else if let Some(elapsed_ms) = away_ms {
                if !untracked(|| host.connected()) {
                    host.arm_offline_grace();
                    promote_open();
                    client.with(|client| client.awake());
                } else if elapsed_ms >= AWAY_AWAKE_THRESHOLD_MS {
                    promote_open();
                    client.with(|client| client.awake());
                } else {
                    client.with(|client| client.ask(Call::InFront {}));
                }
            }
        }
    }
}

/// Opens the way to the host again when Icebow comes back from the background or a sleep, and tells
/// the host whenever Icebow comes to the front, so it looks at once for work merged meanwhile.
fn awake_on_return(host: Host, client: Stored<Client>, ended: Signal<bool>) {
    let (away, behind_since_ms) = (stored(false), stored(None::<f64>));
    effect(move || {
        if !ended.get_untracked() {
            handle_lifecycle(host, client, away, behind_since_ms, lifecycle());
        }
    });
    effect(move || {
        if !ended.get_untracked() && wake_count() > 0 {
            if !untracked(|| host.connected()) {
                host.arm_offline_grace();
            }
            if let Some(open) = host.open.get_untracked() {
                host.follow(&open);
            }
            client.with(|client| client.awake());
            host.rex_resync_watch();
        }
    });
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Fleeting {
    saying: Option<String>,
    busy: Option<String>,
    /// When it began to be `busy`, if its host says.
    busy_since_ms: Option<u64>,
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

/// The paths among `attached` on this device, and those already on the host at `home`; or the name
/// of another computer that holds one of them.
fn files_for(home: &Path, attached: Vec<DraftAttachment>) -> Result<(Vec<PathBuf>, Vec<String>), SharedString> {
    let (mut local, mut there) = (Vec::new(), Vec::new());
    for item in attached {
        match item {
            DraftAttachment::Local(path) => local.push(path),
            DraftAttachment::Remote(remote) if remote.host == home => there.push(remote.path),
            DraftAttachment::Remote(remote) => return Err(remote.host_name),
        }
    }
    Ok((local, there))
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

fn is_syncing_session_steps(session: &SessionSummary, has_steps: bool, started_here: bool) -> bool {
    if has_steps || session.id.0 == STARTING_ID || session.turns == 0 {
        return false;
    }
    let just_started = started_here && session.state == SessionState::Running && session.turns <= 1;
    !just_started
}

/// Grace period during which an unreachable computer shows an active connecting spinner on
/// secondary surfaces (offline peer strip, machine pickers, empty-screen recovery) before settling
/// into a quiet offline state while retries continue in the background.
const OFFLINE_SETTLE_DELAY: Duration = Duration::from_secs(10);

/// How long a computer that was connected and dropped still looks connected while it reconnects,
/// so a short drop goes unseen: what is said meanwhile waits in the client's outbox.
const RECONNECT_QUIET: Duration = Duration::from_secs(4);

pub(crate) type RoleInvocation = (SessionId, SessionId, Option<HostId>, String, u64);
type StepsSignalMap = HashMap<SessionId, Signal<Option<Arc<Vec<Step>>>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddProjectIntent {
    /// Replace the next session's chosen folders with only the newly added folder.
    SelectOnly,
    /// Register the folder without changing the next session's chosen folders.
    RegisterOnly,
}

#[derive(Clone, Copy)]
pub(crate) struct Host {
    link: Signal<Link>,
    offline_settled: Signal<bool>,
    /// True for [`RECONNECT_QUIET`] after a connected computer drops, while it reconnects.
    reconnecting_quietly: Signal<bool>,
    offline_gen: Stored<u64>,
    offline_timer_enabled: bool,
    cache_enabled: bool,
    cache_dirty: Stored<bool>,
    cache_gen: Stored<Arc<AtomicU64>>,
    step_json_cache: Stored<Arc<cache::StepJsonCache>>,
    transport: Signal<Option<icebow_client::Transport>>,
    sessions: Signal<Vec<SessionSummary>>,
    /// Incremented only on membership, ordering, or non-streaming summary metadata changes.
    sessions_structure_rev: Signal<u64>,
    /// Cached active-session workload counters subscribed only to `sessions_structure_rev`.
    host_load: Memo<HostLoad>,
    /// Incremented only on membership, sidecar (`role.is_some()`), or archived changes.
    sidecars_rev: Signal<u64>,
    session_by_id: Stored<HashMap<SessionId, Signal<Option<SessionSummary>>>>,
    session_ids: Signal<HashSet<SessionId>>,
    sessions_heard: Signal<bool>,
    flush_drafts_after_snapshot: Stored<bool>,
    projects: Signal<Vec<Project>>,
    chosen: Signal<Vec<ProjectId>>,
    chosen_cloud_repo: Signal<Option<ForgeRemote>>,
    chose_none_explicit: Signal<bool>,
    agent: Signal<Option<String>>,
    branching: Signal<Option<Branching>>,
    branches: Signal<Option<Branches>>,
    chooses_branches: Signal<bool>,
    supports_board: Signal<bool>,
    supports_team_tasks: Signal<bool>,
    supports_team_start: Signal<bool>,
    supports_managed_repos: Signal<bool>,
    moves_sessions: Signal<bool>,
    supports_auto_merge: Signal<bool>,
    rewinds_files: Signal<bool>,
    switches_mid_turn: Signal<bool>,
    git: repositories::GitActs,
    words: sessions::WordsSaid,
    forge_repos: Signal<ForgeReposCacheState>,
    managed_statuses: Signal<HashMap<ProjectId, ManagedProjectStatus>>,
    managed_errors: Signal<HashMap<ProjectId, SharedString>>,
    teams: Signal<hear::Teams>,
    github: Signal<GitHubCache>,
    /// What each act on a pull request or an issue leads to once it is done.
    after_acts: Stored<HashMap<ForgeItem, AfterAct>>,
    adding: Signal<Option<AddProjectIntent>>,
    listing: Signal<Option<FolderListing>>,
    file_listing: Signal<Option<FileListing>>,
    tree: Signal<FileTree>,
    browse_queue: Stored<VecDeque<files::tree::Browse>>,
    file_edits: files::edits::FileEdits,
    rex_peers: Signal<Vec<icebow_proto::TailscalePeer>>,
    rex_peers_loading: Signal<bool>,
    rex_list: Signal<Option<icebow_proto::RexListSnapshot>>,
    rex: Signal<RexCache>,
    rex_feed: Stored<rex::RexTerminalFeed>,
    rex_pending_ops: Stored<rex::PendingRexQueue>,
    rex_stream_ready: Signal<bool>,
    rex_stream_unsupported: Signal<bool>,
    rex_stream_state_rev: Signal<u64>,
    rex_text_rev: Signal<u64>,
    /// The folders where the agents' own apps kept sessions not brought in yet, once asked.
    kept: Signal<Option<Vec<KeptFolder>>>,
    found: Signal<Option<Found>>,
    found_query: Stored<Option<String>>,
    patched: Signal<Option<Patched>>,
    steps: Stored<StepsSignalMap>,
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
    cards: card_inputs::KeptCards,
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
    team_draft: Signal<TeamDraft>,
    trouble: Signal<Option<(u64, SharedString)>>,
    sending_count: Signal<usize>,
    outgoing: Stored<HashMap<Said, Outgoing>>,
    /// Resting existing sessions with a follow-up send in flight, so the composer immediately
    /// drops stale prompt predictions and shows the working placeholder before `Update::Sessions`.
    pending_sends: Signal<HashMap<SessionId, PendingFollowUp>>,
    /// Optimistic follow-up user messages (including image/file placeholders) shown in an existing
    /// session's timeline while file uploads or `Call::Send` round-trips are in flight.
    pending_follow_up_messages: Signal<HashMap<SessionId, Vec<PendingFollowUpMessage>>>,
    /// Optimistic `@provider` role cards awaiting host acknowledgement of `Call::Consult`.
    pending_roles: Signal<HashMap<SessionId, Vec<PendingRole>>>,
    /// Optimistic follow-up prompts shown inside an already-bound sidecar while `Call::Consult` is
    /// in flight.
    pending_sidecar_messages: Signal<HashMap<SessionId, Vec<PendingSidecarMessage>>>,
    /// Monotonic sequence identifying each optimistic `PendingRole` or `PendingSidecarMessage`.
    pending_role_seq: Stored<u64>,
    /// Sessions messaged directly via [`Host::send_to`] (e.g., from the Right Stage) or follow-up
    /// sends to an existing session via [`Host::send`] whose `Update::Started` response must not
    /// hijack the main open session.
    quiet_sends: Stored<Vec<SessionId>>,
    answering: answering::Answering,
    side_by_side: Signal<Option<bool>>,
    wrap_lines: Signal<Option<bool>>,
    shown: Signal<Option<Shown>>,
    /// The plan open to read whole.
    reviewing: Signal<Option<Reviewing>>,
    /// A linked file open to display in Icebow.
    opened_file: Signal<Option<OpenedFile>>,
    /// An image file read in flight, routed straight to the preview layer when ready.
    pending_picture_file: Stored<Option<(SessionId, String)>>,
    /// The latest `(session, requested_path)` sent via `Call::ReadFile`, so reordered or stale
    /// `Update::FileRead` responses cannot clobber the active request.
    read_file_target: Stored<Option<(SessionId, String)>>,
    saved_linked: Signal<HashMap<(SessionId, String), Saved>>,
    /// Cached user-facing artifacts per session, ordered most recently modified first.
    artifacts: Signal<HashMap<SessionId, Vec<ArtifactFile>>>,
    /// Pending `/artifact [query]` request waiting for the host's fresh `Update::Artifacts`.
    pending_artifact_open: Stored<Option<(SessionId, Option<String>)>>,
    files: Signal<Option<Files>>,
    saved: Signal<HashMap<(SessionId, bool, String), Saved>>,
    place: Stored<Place>,
    elsewhere: bool,
    own_host_id: Stored<Option<HostId>>,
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
    asking: Signal<Option<bool>>,
    asking_at_computer: Signal<bool>,
    password_ask: Signal<Option<PasswordAsk>>,
    activity: Signal<HostActivity>,
    /// Whether the host pushes its news to this device itself, from the push token it was given.
    pushes: Signal<bool>,
    host_name: Signal<Option<SharedString>>,
    home: Signal<Option<String>>,
    shows_screen: Signal<bool>,
    screen_control: Signal<bool>,
    clipboard_sync: HostClipboardSync,
    devices: Signal<Vec<Device>>,
    computers: Signal<Vec<Computer>>,
    invited: Signal<Option<Invitation>>,
    pairing: Signal<String>,
    arrived: Signal<Option<String>>,
    trying: Signal<bool>,
    now_ms: Signal<f64>,
    /// How far the host's clock is ahead of this device's.
    clock_ahead_ms: Signal<f64>,
    tunnels: Signal<Vec<Tunnel>>,
    tunnel_watch: Stored<tunnels::TunnelWatch>,
    client: Stored<Client>,
    shells: Shells,
    simulators: Simulators,
    canvases: Signal<Vec<Canvas>>,
    pending_canvases: Signal<Vec<PendingCanvas>>,
    plugin_answers: Signal<Vec<PluginAnswerEntry>>,
    plugin_answer_seq: Stored<u64>,
    plugin_update_preview: Signal<Option<icebow_proto::PluginUpdatePreview>>,
    preview_commands: Signal<Vec<IncomingPreviewCommand>>,
    preview_command_seq: Stored<u64>,
    app_asks: Signal<Vec<(String, AppAct)>>,
    sounds: Signal<AskedSounds>,
    notices: Signal<Vec<PluginNoticeCommand>>,
    /// The dictation this host makes out now, and who hears what comes of it.
    dictated: Stored<Option<(String, tokio::sync::mpsc::UnboundedSender<SpeechNews>)>>,
    source_items: Signal<Option<(String, String, Vec<PluginSourceItem>)>>,
    source_query_seq: Signal<u64>,
    role_invoked: Signal<Option<RoleInvocation>>,
    ended: Signal<bool>,
    owner: Owner,
    root_owner: Stored<Option<Owner>>,
}

/// Two hosts are the same only when they are the same connection. Turning on the local host replaces
/// one with another in the same folder, and what follows the current host has to notice that.
impl PartialEq for Host {
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner
    }
}

impl Eq for Host {}

#[cfg(test)]
thread_local! {
    /// What this thread asked of hosts, none of which hears it in a test.
    static ASKED: std::cell::RefCell<Vec<Call>> = const { std::cell::RefCell::new(Vec::new()) };
    static TAKEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn note_asked(call: &Call) {
    ASKED.with_borrow_mut(|asked| asked.push(call.clone()));
}

/// Has the hosts of this thread take what they are asked, as connected ones do.
#[cfg(test)]
pub(crate) fn take_all_asked() {
    TAKEN.set(true);
}

/// Has the hosts of this thread take nothing more, as ones with too much on its way to them do.
#[cfg(test)]
pub(crate) fn take_no_asked() {
    TAKEN.set(false);
}

/// Takes what was asked of hosts on this thread since the last time.
#[cfg(test)]
pub(crate) fn take_asked() -> Vec<Call> {
    ASKED.with_borrow_mut(std::mem::take)
}

/// What a host's plugins had to play or stop here.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct AskedSounds {
    /// Whether the link was lost before these, which ended all that the host had to play until then.
    pub(crate) afresh: bool,
    pub(crate) commands: Vec<PluginAudioCommand>,
}

impl AskedSounds {
    fn afresh() -> Self {
        Self { afresh: true, commands: Vec::new() }
    }
}

impl Host {
    pub(crate) fn host_name(&self) -> Option<SharedString> {
        self.host_name.get().filter(|_| self.has_host())
    }

    pub(crate) fn computer_name(&self) -> SharedString {
        if self.elsewhere {
            self.host_name().unwrap_or_else(|| tr("settings.workspace.your_host"))
        } else {
            this_computer()
        }
    }

    /// Whether sessions can move from and to it, which an older Icebow cannot do.
    pub(crate) fn moves_sessions(&self) -> bool {
        self.moves_sessions.get()
    }

    pub(crate) fn elsewhere(&self) -> bool {
        self.elsewhere
    }

    /// Whether GitHub integration is enabled on this host (on by default).
    pub(crate) fn github_enabled(&self) -> bool {
        !self.settings().is_some_and(|settings| settings.github_disabled)
    }

    pub(crate) fn asker(&self) -> icebow_client::Asker {
        self.client.with(|client| client.asker())
    }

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
            let initial_host_name: Option<SharedString> =
                paired_now.then(|| icebow_link::host_name(place.home())).flatten().map(SharedString::from);
            let cache_home = place.home().clone();
            let cache_expected_host =
                (cache_enabled && paired_now).then(|| icebow_link::host_of(&cache_home)).flatten();
            let client = Client::connect_incremental(place.host(), move |update| {
                let _ = heard.send(update);
            });
            client.answers_as_app();
            let client = stored(client);
            let link = signal(Link::Connecting);
            let ended = signal(false);
            let owner = Owner::current();
            let sessions = signal(Vec::new());
            let sessions_structure_rev = signal(0);
            let host_load = computed(move || {
                let _ = sessions_structure_rev.get();
                sessions.with_untracked(|all| HostLoad::from_sessions(all))
            });
            let host = Self {
                shells: Shells::new(client, link, !elsewhere),
                simulators: Simulators::new(client, ended, owner),
                canvases: signal(Vec::new()),
                pending_canvases: signal(Vec::new()),
                plugin_answers: signal(Vec::new()),
                plugin_answer_seq: stored(0),
                plugin_update_preview: signal(None),
                preview_commands: signal(Vec::new()),
                preview_command_seq: stored(0),
                app_asks: signal(Vec::new()),
                sounds: signal(AskedSounds::default()),
                notices: signal(Vec::new()),
                dictated: stored(None),
                source_items: signal(None),
                source_query_seq: signal(0),
                role_invoked: signal(None),
                link,
                offline_settled: signal(false),
                reconnecting_quietly: signal(false),
                offline_gen: stored(0),
                offline_timer_enabled: listen,
                cache_enabled,
                cache_dirty: stored(false),
                cache_gen: stored(Arc::new(AtomicU64::new(0))),
                step_json_cache: stored(Arc::new(cache::StepJsonCache::default())),
                transport: signal(None),
                sessions,
                sessions_structure_rev,
                host_load,
                sidecars_rev: signal(0),
                session_by_id: stored(HashMap::new()),
                session_ids: signal(HashSet::new()),
                sessions_heard: signal(false),
                flush_drafts_after_snapshot: stored(false),
                projects: signal(Vec::new()),
                chosen: signal(Vec::new()),
                chosen_cloud_repo: signal(None),
                chose_none_explicit: signal(false),
                agent: signal(None),
                branching: signal(None),
                branches: signal(None),
                chooses_branches: signal(false),
                supports_board: signal(false),
                supports_team_tasks: signal(false),
                supports_team_start: signal(false),
                supports_managed_repos: signal(false),
                moves_sessions: signal(false),
                supports_auto_merge: signal(false),
                rewinds_files: signal(false),
                switches_mid_turn: signal(false),
                git: repositories::GitActs::new(),
                words: sessions::WordsSaid::new(),
                forge_repos: signal(ForgeReposCacheState::default()),
                managed_statuses: signal(HashMap::new()),
                managed_errors: signal(HashMap::new()),
                teams: signal(hear::Teams::default()),
                github: signal(GitHubCache::default()),
                after_acts: stored(HashMap::new()),
                adding: signal(None),
                listing: signal(None),
                file_listing: signal(None),
                tree: signal(FileTree::default()),
                file_edits: files::edits::FileEdits::new(),
                browse_queue: stored(VecDeque::new()),
                rex_peers: signal(Vec::new()),
                rex_peers_loading: signal(false),
                rex_list: signal(None),
                rex: signal(RexCache::default()),
                rex_feed: stored(rex::RexTerminalFeed::default()),
                rex_pending_ops: stored(rex::PendingRexQueue::default()),
                rex_stream_ready: signal(false),
                rex_stream_unsupported: signal(false),
                rex_stream_state_rev: signal(0),
                rex_text_rev: signal(0),
                kept: signal(None),
                found: signal(None),
                found_query: stored(None),
                patched: signal(None),
                steps: stored(HashMap::new()),
                fleeting: stored(HashMap::new()),
                timeline_rev: stored(HashMap::new()),
                sent_along: signal(HashMap::new()),
                pending_first_attachments: signal(HashMap::new()),
                unfolded: stored(HashMap::new()),
                cards: card_inputs::KeptCards::load(place.home()),
                background: signal(None),
                tray: signal(None),
                pictures: shared.pictures,
                shown_host: shared.shown_host,
                open: signal(None),
                drafts: shared.drafts,
                team_draft: shared.team_draft,
                trouble: shared.trouble,
                sending_count: signal(0),
                outgoing: stored(HashMap::new()),
                pending_sends: signal(HashMap::new()),
                pending_follow_up_messages: signal(HashMap::new()),
                pending_roles: signal(HashMap::new()),
                pending_sidecar_messages: signal(HashMap::new()),
                pending_role_seq: stored(0),
                quiet_sends: stored(Vec::new()),
                answering: answering::Answering::new(),
                starting: signal(None),
                start_seq: stored(0),
                started_view: signal(None),
                side_by_side: shared.side_by_side,
                wrap_lines: shared.wrap_lines,
                shown: signal(None),
                reviewing: signal(None),
                opened_file: signal(None),
                pending_picture_file: stored(None),
                read_file_target: stored(None),
                saved_linked: signal(HashMap::new()),
                artifacts: signal(HashMap::new()),
                pending_artifact_open: stored(None),
                files: signal(None),
                saved: signal(HashMap::new()),
                place: stored(place),
                elsewhere,
                own_host_id: stored(None),
                settings: signal(None),
                forge_clis: signal(None),
                forge_clis_probe: stored(None),
                forge_clis_gen: stored(0),
                checking_agents: signal(false),
                updating: signal(None),
                permissions: signal(None),
                looking: signal(None),
                asking: signal(None),
                asking_at_computer: signal(false),
                password_ask: signal(None),
                activity: signal(HostActivity::default()),
                pushes: signal(false),
                host_name: signal(initial_host_name),
                home: signal(None),
                shows_screen: signal(false),
                screen_control: signal(false),
                clipboard_sync: HostClipboardSync::new(),
                devices: signal(Vec::new()),
                computers: signal(Vec::new()),
                invited: signal(None),
                pairing: signal(String::new()),
                arrived: signal(None),
                trying: signal(false),
                now_ms: signal(unix_ms()),
                clock_ahead_ms: signal(0.0),
                tunnels: signal(Vec::new()),
                tunnel_watch: stored(tunnels::TunnelWatch::default()),
                client,
                ended,
                owner,
                root_owner,
            };
            if let Some(expected_host) = cache_expected_host {
                let hydrate_gen = host.cache_gen.with(|g| g.load(Ordering::Acquire));
                if listen {
                    // Hydrate `snapshot_cache.json` off the UI thread so cold startup never blocks
                    // on disk I/O or JSON parsing before the first frame paints.
                    let expected_for_apply = expected_host.clone();
                    spawn(async move {
                        let loaded = off_thread(move || cache::load(&cache_home, Some(&expected_host))).await.flatten();
                        if let Some(cached) = loaded {
                            host.hydrate_cached_snapshot(cached, hydrate_gen, &expected_for_apply);
                        }
                    });
                } else if let Some(cached) = cache::load(&cache_home, Some(&expected_host)) {
                    host.hydrate_cached_snapshot(cached, hydrate_gen, &expected_host);
                }
            }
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
            const MAX_COALESCE_BATCH: usize = 64;
            const STREAM_FRAME_MS: f64 = 16.0;
            let mut pending = Vec::with_capacity(16);
            let mut last_flush_ms = unix_ms() - STREAM_FRAME_MS;
            while let Some(first) = updates.recv().await {
                if self.ended.get_untracked() {
                    break;
                }
                pending.clear();
                let mut stream_only = hear::is_coalescable_streaming_update(&first);
                pending.push(first);
                while pending.len() < MAX_COALESCE_BATCH {
                    match updates.try_recv() {
                        Ok(next) => {
                            stream_only &= hear::is_coalescable_streaming_update(&next);
                            pending.push(next);
                        }
                        Err(_) => break,
                    }
                }
                // Trailing-edge 60Hz (16ms) coalescing for rapid streaming updates: the first
                // update after >= 16ms flushes with zero latency; subsequent sub-frame bursts
                // wait out the remainder of the 16ms frame unless an interactive/control update arrives.
                if stream_only && pending.len() < MAX_COALESCE_BATCH {
                    let elapsed = (unix_ms() - last_flush_ms).max(0.0);
                    if elapsed < STREAM_FRAME_MS {
                        let deadline_ms = last_flush_ms + STREAM_FRAME_MS;
                        while pending.len() < MAX_COALESCE_BATCH {
                            let remaining = deadline_ms - unix_ms();
                            if remaining <= 0.5 {
                                break;
                            }
                            let wait = Duration::from_millis(remaining.ceil() as u64);
                            tokio::select! {
                                biased;
                                maybe = updates.recv() => match maybe {
                                    Some(next) => {
                                        let urgent = !hear::is_coalescable_streaming_update(&next);
                                        pending.push(next);
                                        if urgent {
                                            break;
                                        }
                                    }
                                    None => break,
                                },
                                () = timer(wait) => break,
                            }
                        }
                        while pending.len() < MAX_COALESCE_BATCH {
                            match updates.try_recv() {
                                Ok(next) => pending.push(next),
                                Err(_) => break,
                            }
                        }
                    }
                }
                if pending.len() == 1 {
                    if let Some(update) = pending.pop() {
                        self.hear(update);
                    }
                } else {
                    let coalesced = hear::coalesce_updates(std::mem::take(&mut pending));
                    batch(|| {
                        for update in coalesced {
                            if self.ended.get_untracked() {
                                break;
                            }
                            self.hear(update);
                        }
                    });
                }
                last_flush_ms = unix_ms();
            }
        });
    }

    fn spawn_clock_loop(self) {
        spawn(async move {
            loop {
                timer(TICK).await;
                if untracked(|| self.ended.try_get()).unwrap_or(true) {
                    break;
                }
                if untracked(lifecycle) != Lifecycle::Background {
                    let _ = self.now_ms.try_set(self.clock().now_ms());
                }
            }
        });
    }

    pub(crate) fn trying(&self) -> bool {
        self.trying.get()
    }

    /// Lightweight structural active-session workload counters for fleet routing.
    pub(crate) fn load(&self) -> HostLoad {
        self.host_load.get()
    }

    pub(crate) fn place(&self) -> Place {
        self.place.get()
    }

    pub(crate) fn with_home<R>(&self, f: impl FnOnce(&Path) -> R) -> R {
        self.place.with(|place| f(place.home().as_path()))
    }

    pub(crate) fn home_eq(&self, path: &Path) -> bool {
        self.place.with(|place| place.home().as_path() == path)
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
            _ if self.elsewhere => self.say(tr("app.host.this_device_already_has_a_host_and_keeps")),
            _ => self.say(tr("app.host.that_pairing_code_is_for_another_device")),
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

    fn forget_sessions_and_drafts(&self) {
        self.step_json_cache.with(|c| c.clear());
        self.sessions.set(Vec::new());
        self.sessions_structure_rev.update(|v| *v = v.wrapping_add(1));
        self.sidecars_rev.update(|v| *v = v.wrapping_add(1));
        self.sync_session_signals(&[]);
        self.drop_session_signals(|_| false);
        self.sessions_heard.set(false);
        self.projects.set(Vec::new());
        self.chosen.set(Vec::new());
        self.chosen_cloud_repo.set(None);
        self.chose_none_explicit.set(false);
        self.agent.set(None);
        self.branching.set(None);
        self.branches.set(None);
        self.chooses_branches.set(false);
        self.supports_board.set(false);
        self.supports_team_tasks.set(false);
        self.supports_team_start.set(false);
        self.supports_managed_repos.set(false);
        self.moves_sessions.set(false);
        self.supports_auto_merge.set(false);
        self.rewinds_files.set(false);
        self.switches_mid_turn.set(false);
        self.git.forget();
        self.words.forget();
        self.forge_repos.set(ForgeReposCacheState::default());
        self.managed_statuses.set(HashMap::new());
        self.managed_errors.set(HashMap::new());
        self.teams.set(hear::Teams::default());
        self.answering.forget();
        self.after_acts.with(HashMap::clear);
        self.sent_along.set(HashMap::new());
        self.pending_first_attachments.set(HashMap::new());
        self.pending_sends.set(HashMap::new());
        self.pending_follow_up_messages.set(HashMap::new());
        self.pending_roles.set(HashMap::new());
        self.pending_sidecar_messages.set(HashMap::new());
        self.unfolded.with(HashMap::clear);
        self.cards.forget(self.place().home());
        self.open_as(None);
        self.starting.set(None);
        self.started_view.set(None);
        self.sending_count.set(0);
        self.outgoing.with(HashMap::clear);
        self.pending_sends.set(HashMap::new());
        self.pending_roles.set(HashMap::new());
        self.pending_sidecar_messages.set(HashMap::new());
        self.quiet_sends.with(Vec::clear);
        self.drafts.forget_host(self.place().home());
    }

    fn forget_views_and_files(&self) {
        self.github.set(GitHubCache::default());
        self.adding.set(None);
        self.listing.set(None);
        self.file_listing.set(None);
        self.tree.set(FileTree::default());
        self.browse_queue.with(VecDeque::clear);
        self.kept.set(None);
        self.found.set(None);
        self.found_query.replace(None);
        self.patched.set(None);
        self.background.set(None);
        self.tray.set(None);
        self.canvases.set(Vec::new());
        self.pending_canvases.set(Vec::new());
        self.plugin_answers.set(Vec::new());
        self.plugin_update_preview.set(None);
        self.preview_commands.set(Vec::new());
        self.app_asks.set(Vec::new());
        self.sounds.set(AskedSounds::afresh());
        self.notices.set(Vec::new());
        self.dictated.replace(None);
        self.source_items.set(None);
        self.source_query_seq.set(0);
        self.role_invoked.set(None);
        self.shown.set(None);
        self.reviewing.set(None);
        self.opened_file.set(None);
        self.file_edits.retain(|_| false);
        self.pending_picture_file.replace(None);
        self.read_file_target.replace(None);
        self.saved_linked.set(HashMap::new());
        self.artifacts.set(HashMap::new());
        self.pending_artifact_open.replace(None);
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
        self.asking.set(None);
        self.asking_at_computer.set(false);
        self.password_ask.set(None);
        self.activity.set(HostActivity::default());
        self.pushes.set(false);
        self.host_name.set(None);
        self.home.set(None);
        self.shows_screen.set(false);
        self.screen_control.set(false);
        self.devices.set(Vec::new());
        self.computers.set(Vec::new());
        self.invited.set(None);
        self.rex_peers.set(Vec::new());
        self.rex_peers_loading.set(false);
        self.rex_list.set(None);
        self.rex.set(RexCache::default());
        self.rex_feed.with(|f| {
            f.set_targets(None, &[], true);
        });
        self.rex_pending_ops.with(|q| *q = Default::default());
        self.rex_stream_ready.set(false);
        self.rex_stream_unsupported.set(false);
        self.simulators.forget();
        self.shells.forget();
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
        let prev_repo = self.first_repository_id_untracked();
        if let Some(intent) = self.adding.get_untracked() {
            let known = self.projects.get_untracked();
            let new = projects.iter().find(|project| !known.iter().any(|known| known.id == project.id));
            if let Some(new) = new {
                batch(|| {
                    if intent == AddProjectIntent::SelectOnly {
                        self.chosen_cloud_repo.set(None);
                        self.chosen.set(vec![new.id.clone()]);
                        self.chose_none_explicit.set(false);
                    }
                    self.adding.set(None);
                });
            }
        }
        if let Some(cloud) = self.chosen_cloud_repo.get_untracked() {
            let key = canonical_remote_key(&cloud.host, &cloud.repo);
            if let Some(materialized) =
                projects.iter().find(|project| project.canonical_repo_key().as_deref() == Some(key.as_str()))
            {
                let id = materialized.id.clone();
                batch(|| {
                    self.chosen_cloud_repo.set(None);
                    self.chosen.set(vec![id]);
                    self.chose_none_explicit.set(false);
                });
            }
        }
        self.chosen.update(|chosen| chosen.retain(|id| projects.iter().any(|project| project.id == *id)));
        self.managed_statuses.update(|map| map.retain(|id, _| projects.iter().any(|p| p.id == *id)));
        self.managed_errors.update(|map| map.retain(|id, _| projects.iter().any(|p| p.id == *id)));
        self.projects.set(projects);
        self.drop_repo_specific_branching_if_repo_changed(prev_repo);
        self.mark_cache_dirty();
    }

    fn task(&self, task: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| drop(spawn(task)));
    }

    pub(crate) fn spawn_task(&self, task: impl std::future::Future<Output = ()> + 'static) {
        self.task(task);
    }

    pub(crate) fn ask(&self, call: Call) -> bool {
        #[cfg(test)]
        {
            note_asked(&call);
            if TAKEN.get() {
                return true;
            }
        }
        self.client.with(|client| client.ask(call))
    }

    pub(crate) fn command(&self, call: Call) {
        if !self.ask(call) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    pub(super) fn begin_sending(&self) -> SendingGuard {
        self.sending_count.update(|n| *n = n.saturating_add(1));
        SendingGuard(self.sending_count)
    }

    pub(crate) fn say(&self, trouble: impl Into<SharedString>) {
        let trouble = trouble.into();
        let seq = TROUBLE_SEQ.fetch_add(1, Ordering::Relaxed);
        self.trouble.set(Some((seq, trouble)));
        let shown = self.trouble;
        self.task(async move {
            timer(TROUBLE_SHOWS).await;
            if shown.with_untracked(|now| now.as_ref().is_some_and(|(id, _)| *id == seq)) {
                let _ = shown.try_set(None);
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
        let _ = self.reconnecting_quietly.try_set(true);
        self.owner.run(|| {
            set_timeout(RECONNECT_QUIET, move || {
                if self.offline_gen.try_with(|g| *g == epoch) == Some(true) {
                    let _ = self.reconnecting_quietly.try_set(false);
                }
            });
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
        });
    }

    pub(crate) fn clear_offline_grace(self) {
        let _ = self.offline_gen.try_with(|g| {
            *g = g.wrapping_add(1);
        });
        let _ = self.offline_settled.try_set(false);
        let _ = self.reconnecting_quietly.try_set(false);
    }

    /// The link as the person is shown it: still connected for a moment after a drop, while it
    /// reconnects, so a short drop goes unseen.
    pub(crate) fn shown_link(&self) -> Link {
        if self.reconnecting_quietly.get() { Link::Connected } else { self.link.get() }
    }

    /// Whether the person is shown this computer as connected; see [`Host::shown_link`].
    pub(crate) fn looks_connected(&self) -> bool {
        self.reconnecting_quietly.get() || self.connected()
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

    /// The clock the times this host tells are of.
    pub(crate) fn clock(&self) -> HostClock {
        HostClock::new(self.clock_ahead_ms)
    }

    pub(crate) fn has_host(&self) -> bool {
        self.link.with(|link| *link != Link::Unpaired)
    }

    pub(crate) fn can_send(&self) -> bool {
        self.looks_connected() && self.sending_count.get() == 0 && !self.start_unanswered()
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

    /// Presses `button` of the simulator shown.
    pub(crate) fn press_simulator(&self, button: SimulatorButton) {
        let host = *self;
        self.task(async move {
            if let Err(why) = host.simulators.press(button).await {
                host.say(why);
            }
        });
    }

    /// Saves the whole screen of the simulator shown as a picture on this device.
    pub(crate) fn save_simulator_screenshot(&self) {
        let host = *self;
        self.task(async move {
            match host.simulators.screenshot().await {
                Ok(Some((name, png))) => {
                    let name = tr_args("app.screens_simulator.name_screenshot", &[("name", &name)]);
                    host.save_picture(name, png, Rc::new(|| {}));
                }
                Ok(None) => {}
                Err(why) => host.say(why),
            }
        });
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

    /// The Canvases to open now, each given once: while the person is `quoting`, only those they
    /// asked for.
    pub(crate) fn take_ready_canvas_opens(&self, open_session: Option<&SessionId>, quoting: bool) -> Vec<CanvasKey> {
        let has_ready = self.pending_canvases.with_untracked(|pending| {
            !pending.is_empty()
                && self.canvases.with_untracked(|canvases| {
                    pending.iter().any(|waiting| waiting.key.is_ready(open_session, canvases))
                })
        });
        if !has_ready {
            return Vec::new();
        }
        let mut ready = Vec::new();
        self.canvases.with_untracked(|canvases| {
            self.pending_canvases.update(|pending| {
                ready = take_ready_canvases(pending, open_session, canvases, quoting);
            });
        });
        ready
    }

    /// Opens the Canvas `key` once it can show: `asked` for by the person, or by itself.
    pub(super) fn queue_canvas_open(&self, key: CanvasKey, asked: bool) {
        self.pending_canvases.update(|pending| queue_pending_canvas(pending, key, asked));
    }

    pub(super) fn remove_pending_canvas(&self, key: &CanvasKey) {
        if self.pending_canvases.with_untracked(|pending| pending.iter().any(|existing| existing.key == *key)) {
            self.pending_canvases.update(|pending| {
                remove_pending_canvas_key(pending, key);
            });
        }
    }

    pub(crate) fn plugin_answers(&self) -> Vec<PluginAnswerEntry> {
        self.plugin_answers.get()
    }

    pub(crate) fn role_invoked(&self) -> Option<RoleInvocation> {
        self.role_invoked.get()
    }

    /// Whether going back to a message can put the files back too.
    pub(crate) fn rewinds_files(&self) -> bool {
        self.rewinds_files.get_untracked()
    }

    /// Whether it merges a pull request by itself once checks pass.
    pub(crate) fn supports_auto_merge(&self) -> bool {
        self.supports_auto_merge.get()
    }

    pub(crate) fn supports_board(&self) -> bool {
        self.supports_board.get()
    }

    /// Whether the teams it keeps have tasks, which an older Icebow does not know.
    pub(crate) fn supports_team_tasks(&self) -> bool {
        self.supports_team_tasks.get()
    }

    pub(crate) fn team_for(&self, root: &SessionId) -> Option<TeamSnapshot> {
        self.teams.with(|teams| teams.get(root).cloned())
    }

    /// What to ask to show the team led by `root`, which the host does not send by itself, and on which
    /// connection: nothing when it is all here, or while the host cannot be asked.
    pub(crate) fn missing_of_team(&self, root: &SessionId) -> Option<(Call, u64)> {
        self.connected().then(|| self.teams.with(|teams| teams.missing(root))).flatten()
    }

    /// Whether the team led by `root` could not be read, and is not until `read_team_anew`.
    pub(crate) fn gave_up_on_team(&self, root: &SessionId) -> bool {
        self.teams.with(|teams| teams.gave_up(root))
    }

    pub(crate) fn read_team_anew(&self, root: &SessionId) {
        self.teams.update(|teams| teams.read_anew(root));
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
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn consult_sidecar(
        &self,
        raw_text: String,
        agent: &str,
        handle: &str,
        agent_name: &str,
        body: String,
        model: Option<String>,
        effort: Option<String>,
        access: SidecarAccess,
        context_mode: SidecarContextMode,
        target_host: Option<HostId>,
        target_computer: Option<SharedString>,
        existing_bound: Option<(Host, SessionId)>,
    ) {
        let (open, home) = (self.open.get_untracked(), self.place().home().clone());
        let starts = open.is_none();
        let branching = untracked(|| self.can_branch().then(|| self.branching()));
        let chose = self.branching.get_untracked();
        let taken = self.take_role_draft(raw_text, starts);
        let mut text = body;
        if !taken.quotes.is_empty() {
            let mut prefix = String::new();
            for quote in &taken.quotes {
                for line in quote.words.lines() {
                    prefix.push_str("> ");
                    prefix.push_str(line);
                    prefix.push('\n');
                }
                if !quote.reply.trim().is_empty() {
                    prefix.push_str(quote.reply.trim());
                    prefix.push('\n');
                }
                prefix.push('\n');
            }
            text = format!("{prefix}{text}");
        }
        let (pending_role, pending_sidecar_message) = if let Some((sidecar_host, sidecar_id)) = existing_bound {
            let busy = match target_computer.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
                Some(comp) => tr_args("app.host.packing_context_computer", &[("computer", &comp)]),
                None => tr("app.host.sending"),
            };
            let seq = sidecar_host.add_pending_sidecar_message(&sidecar_id, text.clone(), busy);
            (None, Some((sidecar_host, sidecar_id, seq)))
        } else {
            let pending_role = open.as_ref().map(|parent| {
                let seq = self.pending_role_seq.with(|s| {
                    *s += 1;
                    *s
                });
                let role_steps_before = self.steps_signal(parent).with_untracked(|steps| {
                    steps
                        .as_deref()
                        .map(Vec::as_slice)
                        .unwrap_or_default()
                        .iter()
                        .filter(|s| s.by == icebow_client::By::Role)
                        .count()
                });
                let entry = PendingRole {
                    seq,
                    handle: SharedString::from(handle.to_owned()),
                    agent: SharedString::from(agent_name.to_owned()),
                    asked: SharedString::from(text.clone()),
                    read_only: access == SidecarAccess::ReadOnly,
                    host: target_host.clone(),
                    computer: target_computer.clone(),
                    role_steps_before,
                    sending_since_ms: unix_ms() as u64,
                };
                batch(|| {
                    self.pending_roles.update(|all| {
                        all.entry(parent.clone()).or_default().push(entry);
                    });
                    self.bump_timeline_rev(parent);
                });
                seq
            });
            (pending_role, None)
        };
        let outgoing = Outgoing {
            line: (home.clone(), open.clone()),
            reply: None,
            said: taken.clone(),
            branching: chose,
            team: None,
            optimistic_follow_up: false,
            pending_follow_up_message: None,
            pending_role,
            pending_sidecar_message,
        };
        let (local_files, host_files) = match files_for(&home, taken.attached) {
            Ok(files) => files,
            Err(elsewhere) => {
                let why = tr_args_string(
                    "app.host.remove_files_from_host_before_asking_who",
                    &[("host", &elsewhere), ("who", &agent), ("computer", &self.computer_name())],
                );
                return self.put_back(outgoing, why);
            }
        };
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
                target_host,
                ..ConsultSidecar::default()
            })
        };
        self.give_with_files(local_files, outgoing, make_call);
    }

    /// Gives the host what `make_call` makes of `files` as it knows them: where they are, or, on
    /// another computer, where they went once they are there.
    fn give_with_files(
        &self,
        files: Vec<PathBuf>,
        outgoing: Outgoing,
        make_call: impl FnOnce(Vec<String>) -> Call + 'static,
    ) {
        if !self.elsewhere || files.is_empty() {
            return self.give(make_call(where_they_are(&files)), outgoing);
        }
        let sending = self.begin_sending();
        let host = *self;
        self.task(async move {
            let uploaded = host.hand_over(files).await;
            drop(sending);
            match uploaded {
                Ok(files) => {
                    if let (Some(session_id), Some(seq)) = (&outgoing.line.1, outgoing.pending_follow_up_message) {
                        host.finish_pending_follow_up_upload(session_id, seq);
                    }
                    host.give(make_call(files), outgoing);
                }
                Err(why) => host.put_back(outgoing, why),
            }
        });
    }

    pub(crate) fn run(&self, session: &SessionId, command: SharedString) {
        match self.connected() {
            true => self.shells.run(session.clone(), command.to_string()),
            false => self.say(tr("common.host_did_not_hear")),
        }
    }

    /// Asks the agents again whether they are signed in and refreshes their quota.
    pub(crate) fn check_agents(&self) {
        self.checking_agents.set(true);
        if !self.ask(Call::CheckAgents {}) {
            self.checking_agents.set(false);
            self.say(tr("common.host_did_not_hear"));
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

    pub(crate) fn started_session(&self) -> Option<(SessionId, u64)> {
        self.started_view.get()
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

    /// Reads the host's latest settings by reference without cloning the entire [`HostSettings`]
    /// tree (agents, slash commands, Tailscale metadata, etc.).
    pub(crate) fn with_settings<R>(&self, f: impl FnOnce(Option<&HostSettings>) -> R) -> R {
        self.settings.with(|settings| f(settings.as_ref()))
    }

    pub(crate) fn look_settings(&self) {
        self.ask(Call::Settings {});
    }

    pub(crate) fn set(&self, key: &str, value: &str) {
        if key == "agent" && self.agent.get_untracked().is_none() {
            self.drafts.clear_preferred_for(self.place().home());
        } else if let Some(option_id) = self.draft_option_for_setting_key(key) {
            self.drafts.clear_preferred_option(self.place().home(), option_id);
        }
        if !self.ask(Call::Set { key: key.to_owned(), value: value.to_owned() }) {
            self.say(tr("common.host_did_not_hear"));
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
            self.say(tr("common.host_did_not_hear"));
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

    pub(crate) fn attached_from(&self, session: &SessionId) -> Option<String> {
        self.sent_along.with(|all| all.get(session).map(|along| along.from.clone()))
    }
}

mod answering;
mod cache;
mod card_inputs;
mod files;
pub(crate) use files::{edits::FileEdit, tree::FileTree};
mod forge;
pub(crate) use forge::{AfterAct, ForgeAct, ForgeGroup, GitHubCache, everyones};
mod hear;
mod pending;
mod repositories;
mod rex;
pub(crate) use rex::{RexServerIdentity, RexSizeMismatch, is_local_rex_endpoint, layout_resize_split};
mod send;
mod sessions;
pub(crate) use sessions::{with_all_sessions, with_all_sessions_sidecars, with_all_sessions_structural};
mod tunnels;
mod types;
use self::pending::{PendingFollowUp, PendingFollowUpMessage, PendingRole, PendingSidecarMessage, PendingStart};
#[cfg(test)]
use files::pictures::linked_file_name;
#[cfg(test)]
use files::pictures::{drawn_as_svg, picture_bytes, picture_data_uri, picture_file_name};
#[cfg(test)]
mod tests;
