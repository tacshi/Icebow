use icebow_proto::{
    AppAct, Canvas, CanvasScope, CompactionStatus, CompactionTrigger, Computer, Device, DeviceId, GitHubKind,
    HandedFile, HostActivity, HostId, HostSettings, JobId, JobStatus, Opener, PasswordAsk, Permissions,
    PluginAudioCommand, PluginCardAction, PluginCardBlock, PluginCardTone, PluginHapticCommand, PluginNoticeCommand,
    PluginSourceItem, PluginSummary, PluginUpdatePreview, Point, PreviewCommand, Project, ProjectId, SessionId,
    SessionSummary, Shell, Simulator, SimulatorPicture, SpeechNews, TerminalId,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected,
    NoHost,
    Unpaired,
    Unreachable,
    Lost(String),
}

/// A pull request or issue of one of the host's projects.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ForgeItem {
    pub project: ProjectId,
    pub kind: GitHubKind,
    pub number: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanvasRef {
    pub producer: String,
    pub id: String,
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCardRef {
    pub plugin: String,
    pub card_id: String,
    pub subtitle: String,
    pub body: String,
    #[serde(default)]
    pub blocks: Vec<PluginCardBlock>,
    pub tone: PluginCardTone,
    pub actions: Vec<PluginCardAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRef {
    pub handle: String,
    pub label: String,
    pub agent: String,
    pub child: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
}

/// A child session started from this session via `start_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnedRef {
    pub child: SessionId,
    pub computer: String,
    pub here: bool,
    pub agent: String,
    pub model: String,
    pub effort: String,
    pub swapped_from: String,
}

/// A context compaction event folded in-place by `id` in the session timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionRef {
    pub id: String,
    pub status: CompactionStatus,
    pub trigger: CompactionTrigger,
    pub before_tokens: Option<u64>,
    pub after_tokens: Option<u64>,
    pub summary: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub text: String,
    pub by: By,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub about: Vec<icebow_proto::Quote>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<CanvasRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_card: Option<PluginCardRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<RoleRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawned: Option<SpawnedRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compacted: Option<CompactionRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<icebow_proto::StepDetail>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<HandedFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<icebow_proto::Mention>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<icebow_proto::Todo>,
    pub at: u64,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<Point>,
    /// Turn number for `By::Answer` replies so reply actions point at the exact reply on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum By {
    CompletionReview {
        answer: u64,
        accepted: bool,
    },
    Agent,
    AgentSaid,
    Moment,
    Compacted,
    Mentions,
    Picture,
    Todos,
    /// A plan the agent put to the person to approve, kept in the conversation.
    Proposal,
    Person,
    Answer,
    Visual,
    Canvas,
    PluginCard,
    Role,
    /// A child session spawned via `start_session`.
    Spawned,
}

/// What the person said, given to the host with `Client::say`. What becomes of it is heard with
/// this: `Update::Taken` once the host takes it, or `Update::Unsent` with why when the host refuses
/// it or the connection goes before the host answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Said(pub(crate) u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepDelta {
    /// A new step was appended to the end of the session timeline.
    Push(Box<Step>),
    /// An existing step at `index` was updated in place (e.g. running tool progress, plugin card, compaction, point).
    Replace { index: usize, step: Box<Step> },
    /// The timeline was rewound, removing all steps with `seq >= before_seq`.
    Rewind { before_seq: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Update {
    Link(Link),
    /// The active network transport carrying this remote connection (LAN, Tailscale, direct P2P, or relay).
    Transport(Option<icebow_link::Transport>),
    Host(String),
    Home(String),
    ShowsScreen(bool),
    ScreenControl(bool),
    ChoosesBranches(bool),
    RunsJobs(bool),
    Sessions(Vec<SessionSummary>),
    SessionUpdated(Box<SessionSummary>),
    SessionGone(SessionId),
    Projects(Vec<Project>),
    Steps {
        session: SessionId,
        steps: Vec<Step>,
    },
    StepDelta {
        session: SessionId,
        delta: StepDelta,
    },
    Message {
        session: SessionId,
        text: String,
        turn: u64,
    },
    Saying {
        session: SessionId,
        text: String,
    },
    Busy {
        session: SessionId,
        text: Option<String>,
        /// When it began to be busy with `text`. `None` from a host that does not say.
        since_ms: Option<u64>,
    },
    Started(SessionId),
    Delivery {
        session: SessionId,
        held: String,
        turn: Option<u64>,
    },
    Sent {
        session: SessionId,
        turn: Option<u64>,
        held: Option<String>,
        tracks_delivery: bool,
    },
    Taken(Said),
    Unsent {
        said: Said,
        why: String,
    },
    Opened {
        session: SessionId,
        openers: Vec<Opener>,
        opener: Option<String>,
    },
    Refused(String),
    Devices(Vec<Device>),
    Invited(icebow_link::Invitation),
    /// The address that lets one browser in.
    WebAddress(String),
    Relays(String),
    Pushes(bool),
    Settings(Box<HostSettings>),
    Permissions(Permissions),
    Reach {
        host: HostId,
        reach: Vec<String>,
        name: Option<String>,
    },
    Joined {
        screen: DeviceId,
        name: Option<String>,
    },
    Folders(icebow_proto::FolderListing),
    BrowsedFiles(icebow_proto::FileListing),
    /// The folders where the agents' own apps kept sessions the host does not have yet.
    Kept(Vec<icebow_proto::KeptFolder>),
    Branches(icebow_proto::Branches),
    /// The list `asked` for, or why there is none. The host may tell one asked for earlier later.
    GitHubList {
        asked: Box<icebow_proto::Call>,
        list: Result<Box<icebow_proto::GitHubList>, String>,
    },
    GitHubDetail(Box<icebow_proto::GitHubDetail>),
    /// What [`crate::Client::act_on`] asked to be done to a pull request or issue is over: how it is
    /// now, when the host tells, or why it was not done.
    GitHubActed {
        on: ForgeItem,
        done: Result<Option<Box<icebow_proto::GitHubDetail>>, String>,
    },
    GitHubCheckLog {
        commit: String,
        check: String,
        url: String,
        log: String,
    },
    GitHubPullFiles {
        repo: String,
        number: u64,
        head: String,
        files: Vec<icebow_proto::PullFile>,
    },
    Found(icebow_proto::Found),
    Patched(Box<icebow_proto::Patched>),
    Computers(Vec<Computer>),
    Attached {
        session: SessionId,
        from: String,
        files: Vec<HandedFile>,
    },
    Files {
        session: SessionId,
        from: String,
        files: Vec<HandedFile>,
    },
    JobStarted(JobId),
    JobStatus(Box<JobStatus>),
    JobFiles {
        job: JobId,
        from: String,
        files: Vec<HandedFile>,
    },
    FileRead {
        session: SessionId,
        /// The exact `path` originally sent in `Call::ReadFile`, correlated by JSON-RPC request
        /// `id` in `icebow-client` so origin→worktree remaps, symlinks, `file://` URLs,
        /// percent-encoding, and `#L...` fragments match unambiguously without wire changes.
        requested: Option<String>,
        file: Box<icebow_proto::ShownFile>,
        from: Option<String>,
    },
    Artifacts {
        session: SessionId,
        artifacts: Vec<icebow_proto::ArtifactFile>,
    },
    Picture(Box<icebow_proto::Picture>),
    PictureUnchanged {
        clipboard_seq: Option<u64>,
    },
    PictureRefused(String),
    RemoteClipboard(icebow_proto::ClipboardContent),
    Asking {
        asking: bool,
        at_computer: bool,
        password: Option<PasswordAsk>,
    },
    Activity(HostActivity),
    Printed(Printed),
    Terminals(Vec<Shell>),
    TerminalOpened {
        shell: Shell,
        tag: Option<String>,
    },
    TerminalFailed {
        tag: Option<String>,
        why: String,
    },
    Output {
        terminal: TerminalId,
        data: Vec<u8>,
        fresh: bool,
    },
    Copied {
        terminal: TerminalId,
        text: String,
    },
    Simulators(Vec<Simulator>),
    SimulatorPicture(Box<SimulatorPicture>),
    Canvas(Box<Canvas>),
    CanvasRemoved {
        scope: CanvasScope,
        producer: String,
        id: String,
    },
    PreviewCommand {
        request_id: String,
        session: SessionId,
        command: PreviewCommand,
    },
    /// The host asks this app to do something with its own settings.
    App {
        request: String,
        act: AppAct,
    },
    PluginAnswered {
        scope: CanvasScope,
        plugin: String,
        canvas: String,
        call_id: String,
        result: Result<serde_json::Value, String>,
    },
    Plugins(Vec<PluginSummary>),
    PluginUpdatePreview(Box<PluginUpdatePreview>),
    PluginSourceItems {
        prefix: String,
        query: String,
        items: Vec<PluginSourceItem>,
    },
    PluginHaptic(PluginHapticCommand),
    PluginNotice(PluginNoticeCommand),
    PluginAudio(PluginAudioCommand),
    /// What a plugin's recognizer made of the `dictation` this app asked for.
    Speech {
        dictation: String,
        news: SpeechNews,
    },
    SidecarInvoked {
        parent: SessionId,
        child: SessionId,
        host: Option<HostId>,
        agent: String,
        handle: String,
    },
    RexTailnetPeers(Vec<icebow_proto::TailscalePeer>),
    RexList(Box<icebow_proto::RexListSnapshot>),
    RexRead(Box<icebow_proto::RexPaneSnapshot>),
    RexPane(Box<icebow_proto::RexPaneSnapshot>),
    RexOutput {
        host_id: String,
        session_id: String,
        block_id: String,
        data: Vec<u8>,
        fresh: bool,
        nonce: Option<u64>,
    },
    RexError {
        host_id: String,
        session_id: String,
        block_id: String,
        error: String,
    },
    RexSent(Box<icebow_proto::RexSendOutcome>),
    RexStarted(Box<icebow_proto::RexStartOutcome>),
    RexPaneAdded(Box<icebow_proto::RexStartOutcome>),
    RexAddPaneFailed {
        host: String,
        session: String,
        why: String,
    },
    RexPaneClosed {
        host_id: String,
        session_id: String,
        block_id: String,
    },
    RexSessionRenamed {
        host_id: String,
        session_id: String,
        label: String,
    },
    RexSessionDeleted {
        host_id: String,
        session_id: String,
    },
    SupportsBoard(bool),
    SupportsTeamTasks(bool),
    SupportsTeamStart(bool),
    SupportsManagedRepos(bool),
    SupportsAutoMerge(bool),
    /// Whether sessions can move between it and the person's other computers.
    MovesSessions(bool),
    RewindsFiles(bool),
    SwitchesMidTurn(bool),
    ActsOnGit(bool),
    HasSimulatorTools(bool),
    SearchesSessions(bool),
    /// Where the words of `query` were said in the host's sessions, the latest first.
    SessionMatches {
        query: String,
        matches: Vec<icebow_proto::SessionMatch>,
    },
    /// How the repositories a session works in stand.
    Checkouts {
        session: SessionId,
        checkouts: Vec<icebow_proto::Checkout>,
    },
    /// Something the person asked to do to one of a session's repositories is over: how they all
    /// stand now, or why it was not done.
    GitActed {
        session: SessionId,
        done: Result<Vec<icebow_proto::Checkout>, String>,
    },
    /// The host did not give the team led by `root`, or what it was asked of its board.
    TeamReadFailed {
        root: SessionId,
        why: String,
    },
    /// The host did not take the person's answer to what `session` asks in `request`.
    AnswerRefused {
        session: SessionId,
        request: String,
        why: String,
    },
    /// How many milliseconds the host's clock is ahead of this device's, or behind when below zero.
    ClockAhead(i64),
    ForgeRepos {
        search_remote: bool,
        response: Box<icebow_proto::ForgeReposResponse>,
    },
    ForgeReposFailed {
        search_remote: bool,
        why: String,
    },
    ManagedProjectStatus {
        project: ProjectId,
        status: icebow_proto::ManagedProjectStatus,
    },
    ManagedProjectFailed {
        project: ProjectId,
        why: String,
    },
    Team(Box<icebow_proto::TeamSnapshot>),
    BoardPost {
        root: SessionId,
        post: icebow_proto::BoardPost,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Printed {
    pub session: SessionId,
    pub task: String,
    pub text: String,
    pub cut: bool,
    pub unseen: bool,
}
