pub mod checks;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    device::{Area, HostActivity, Key, KeyModifiers, MouseButton, PointerPhase, Simulator, SimulatorId, Touch},
    errand::{JobId, JobShell, JobSync},
    files::HandedFile,
    git::{Branching, ForgeKind, GitHubApproval, GitHubKind, GitHubLink, MergeMethod, ReviewVerdict},
    id::{DeviceId, HostId, ProjectId, Seq, SessionId},
    plugin::PluginProposal,
    session::{Asker, Event},
    settings::{Chosen, HostSettings, RexAddMode, RexListSnapshot, RexPaneSnapshot, RexSplitDirection, RexSplitSide},
    stage::{
        canvas::{Canvas, CanvasDisplay, CanvasFocus, CanvasPatch, CanvasScope},
        preview::PreviewCommand,
    },
    terminal::{Cells, Ran, Shell, TerminalId},
    wire::{Bytes, Hello},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Frame {
    Hello(Hello),
    Req {
        id: u64,
        #[serde(flatten)]
        call: Call,
    },
    Res {
        id: u64,
        #[serde(flatten)]
        answer: Answer,
    },
    Event(Event),
    /// Contiguous UTF-8 pieces of one serialized Event, published only when complete.
    EventPart {
        text: String,
        last: bool,
    },
    ResponsePart {
        text: String,
        last: bool,
    },
    Replay {
        session: SessionId,
        finished: bool,
    },
    Item {
        session: SessionId,
        seq: Seq,
        #[serde(default, skip_serializing_if = "is_zero")]
        at: u64,
        #[serde(flatten)]
        item: Item,
    },
    Saying {
        session: SessionId,
        text: String,
    },
    Busy {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Settings(Box<HostSettings>),
    Reach {
        reach: Vec<String>,
    },
    Asking {
        asking: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        at_computer: bool,
    },
    Activity(HostActivity),
    Output {
        terminal: TerminalId,
        data: Bytes,
        #[serde(default, skip_serializing_if = "is_false")]
        fresh: bool,
    },
    /// Text a program in the terminal copied (OSC 52), for the clipboard of the device that typed
    /// into the terminal last, or opened it.
    Copied {
        terminal: TerminalId,
        text: String,
    },
    Terminals {
        terminals: Vec<Shell>,
    },
    Simulators {
        simulators: Vec<Simulator>,
    },
    Canvas {
        canvas: Box<Canvas>,
    },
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
    /// Live Rex sessions/blocks snapshot pushed when any client creates, closes, or renames
    /// a Rex session or pane.
    RexList(Box<RexListSnapshot>),
    /// Live terminal output & OSC 7501 metadata pushed for a watched Rex pane.
    RexPane(Box<RexPaneSnapshot>),
    /// Live binary stream chunk (`rex.data.terminal.v1` snapshot + raw PTY bytes, or VT fallback)
    /// pushed for a watched Rex pane.
    RexOutput {
        host_id: String,
        session_id: String,
        block_id: String,
        data: Bytes,
        #[serde(default, skip_serializing_if = "is_false")]
        fresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nonce: Option<u64>,
    },
    /// Stream or snapshot error pushed when `Call::RexWatch` cannot connect to or read a watched
    /// Rex pane.
    RexError {
        host_id: String,
        session_id: String,
        block_id: String,
        error: String,
    },
    Bye {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    #[serde(rename = "shell.subscribe")]
    Subscribe { cursor: Option<Seq> },
    /// Subscribes to live shell events without downloading the full historical session snapshot.
    /// Sends only `session` (if specified) in the initial snapshot, then streams live `Event::Session`
    /// updates normally.
    #[serde(rename = "shell.subscribe_light")]
    SubscribeLight {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    #[serde(rename = "sessions.watch")]
    Watch { session: SessionId, cursor: Option<Seq> },
    #[serde(rename = "sessions.send")]
    Send(Saying),
    /// Invokes a `@provider` sidecar bound to an existing session, or starts a new draft session
    /// with the sidecar active when `session` is `None`.
    #[serde(rename = "sessions.consult")]
    Consult(ConsultSidecar),
    /// Unbinds and archives the active sidecar for `(session, agent)` so the next invocation starts fresh.
    #[serde(rename = "sessions.resetSidecar")]
    ResetSidecar { session: SessionId, agent: String },
    /// Lists bound provider sidecars and their current status for `session`.
    #[serde(rename = "sessions.listSidecars")]
    ListSidecars { session: SessionId },
    /// Reads the latest output (and optional history) of a bound provider sidecar for `session`.
    #[serde(rename = "sessions.readSidecar")]
    ReadSidecar {
        session: SessionId,
        agent: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_history: bool,
    },
    /// Reads the latest output (and optional history) of the parent Main session for a bound sidecar.
    #[serde(rename = "sessions.readMain")]
    ReadMain {
        session: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_history: bool,
    },
    /// Merges portable cross-device config (instructions) into this host using LWW timestamps.
    #[serde(rename = "config.sync")]
    SyncConfig { config: crate::SharedConfig },
    #[serde(rename = "sessions.option")]
    Prefer { session: SessionId, option: String, value: String },
    /// Goes on with another of the host's agents in a session that is not working: it is told
    /// what came before. When `resume` is true, immediately starts a turn on the new agent to
    /// continue where the previous agent stopped.
    #[serde(rename = "sessions.agent")]
    SwitchAgent {
        session: SessionId,
        agent: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        resume: bool,
    },
    #[serde(rename = "sessions.withdraw")]
    Withdraw { session: SessionId, held: String },
    #[serde(rename = "sessions.release")]
    Release { session: SessionId },
    #[serde(rename = "results.attached")]
    Attached { session: SessionId },
    #[serde(rename = "sessions.describe")]
    Describe { session: SessionId },
    #[serde(rename = "files.put")]
    Attach {
        #[serde(default)]
        id: Option<String>,
        name: String,
        at: u64,
        data: Bytes,
    },
    #[serde(rename = "sessions.settle")]
    Settle { session: SessionId },
    /// Settles a helper session started by another session when its parent settles, only if it is
    /// resting with no running background tasks, no pending offers, and no human-authored turns.
    #[serde(rename = "sessions.settleHelper")]
    SettleHelper { session: SessionId },
    #[serde(rename = "sessions.archive")]
    Archive { session: SessionId, archived: bool },
    #[serde(rename = "sessions.pin")]
    Pin { session: SessionId, pinned: bool },
    /// Adds or removes an extra in-place context repository on an open session.
    /// The primary folder (`position = 0`) and worktree-backed folders cannot be removed.
    #[serde(rename = "sessions.project")]
    SessionProject { session: SessionId, project: ProjectId, include: bool },
    /// Updates or clears the unsent composer draft text synced across devices for `session`.
    #[serde(rename = "sessions.draft")]
    Draft {
        session: SessionId,
        #[serde(default)]
        text: String,
        #[serde(default)]
        origin: String,
    },
    #[serde(rename = "sessions.watchCi")]
    WatchCi { session: SessionId, watch: bool },
    #[serde(rename = "sessions.openPr")]
    OpenPr { session: SessionId, open: bool },
    #[serde(rename = "github.list")]
    GitHubList {
        /// None lists them across every project of the host on GitHub.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        kind: GitHubKind,
        #[serde(default)]
        state: String,
        #[serde(default)]
        query: String,
    },
    #[serde(rename = "github.detail")]
    GitHubDetail { project: ProjectId, kind: GitHubKind, number: u64 },
    #[serde(rename = "github.link")]
    GitHubLink { session: SessionId, link: GitHubLink },
    #[serde(rename = "github.unlink")]
    GitHubUnlink {
        session: SessionId,
        kind: GitHubKind,
        number: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        forge: Option<ForgeKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        forge_host: Option<String>,
    },
    #[serde(rename = "github.merge")]
    GitHubMerge {
        project: ProjectId,
        number: u64,
        expected_head_sha: String,
        #[serde(default)]
        method: MergeMethod,
        #[serde(default)]
        session: Option<SessionId>,
    },
    /// Deletes the branch a merged pull request left, on GitHub and in the project's repository.
    #[serde(rename = "github.deleteBranch")]
    GitHubDeleteBranch { project: ProjectId, number: u64 },
    /// Opens a pull request that reverts a merged one.
    #[serde(rename = "github.revert")]
    GitHubRevert { project: ProjectId, number: u64 },
    /// Posts a conversation comment on a pull request or issue.
    #[serde(rename = "github.comment")]
    GitHubComment { project: ProjectId, kind: GitHubKind, number: u64, body: String },
    /// Reads the trimmed failing CI log tail for a pull request check directly from a project.
    #[serde(rename = "github.checkLog")]
    GitHubCheckLog {
        project: ProjectId,
        commit: String,
        check: String,
        #[serde(default)]
        url: String,
        #[serde(default)]
        tail_lines: Option<u32>,
    },
    /// Lists the changed files and unified diff patches for a pull request.
    #[serde(rename = "github.pullFiles")]
    GitHubPullFiles {
        project: ProjectId,
        number: u64,
        #[serde(default)]
        head: String,
    },
    #[serde(rename = "github.review")]
    GitHubReview {
        project: ProjectId,
        number: u64,
        verdict: ReviewVerdict,
        #[serde(default)]
        body: String,
        #[serde(default)]
        expected_head_sha: Option<String>,
        #[serde(default)]
        session: Option<SessionId>,
    },
    #[serde(rename = "github.watchPr")]
    GitHubWatchPr {
        session: SessionId,
        #[serde(default)]
        number: Option<u64>,
        #[serde(default)]
        auto_wake: Option<bool>,
        watch: bool,
    },
    #[serde(rename = "github.dismissOffer")]
    GitHubDismissOffer { session: SessionId },
    #[serde(rename = "github.ciLogs")]
    GitHubCiLogs {
        session: SessionId,
        #[serde(default)]
        check: Option<String>,
        #[serde(default)]
        tail_lines: Option<u32>,
    },
    #[serde(rename = "github.requestApproval")]
    GitHubRequestApproval {
        session: SessionId,
        approval: GitHubApproval,
        #[serde(default)]
        wait: u64,
    },
    /// Registers a forge host (e.g. `gitlab.com` or self-hosted GitLab/Gitea) and stores or
    /// clears its token in the host OS Keychain.
    #[serde(rename = "forge.setConnection")]
    SetForgeConnection {
        kind: ForgeKind,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account: Option<String>,
    },
    /// Verifies a forge sign-in key (provided or already stored) against the forge's user API.
    #[serde(rename = "forge.verifyConnection")]
    VerifyForgeConnection {
        kind: ForgeKind,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
    },
    /// Probes locally installed forge CLIs (`gh`, `glab`) and reports authentication status.
    #[serde(rename = "forge.probeCli")]
    ProbeForgeCli {},
    /// Imports an authenticated CLI login (e.g. `glab auth token`) into the host's forge vault.
    #[serde(rename = "forge.importCli")]
    ImportForgeCli { kind: ForgeKind, host: String },
    /// Starts a browser sign-in through the host's installed forge CLI (GitHub device code) and
    /// returns the one-time code and verification URL; the CLI finishes in the background.
    #[serde(rename = "forge.startCliLogin")]
    StartForgeCliLogin { kind: ForgeKind },
    /// Signs the host's forge CLI out (GitHub: `gh auth logout`) and returns fresh CLI statuses.
    #[serde(rename = "forge.cliLogout")]
    ForgeCliLogout { kind: ForgeKind },
    /// Removes a forge connection and deletes its stored token from the host OS Keychain.
    #[serde(rename = "forge.removeConnection")]
    RemoveForgeConnection { kind: ForgeKind, host: String },
    /// Icebow came to the front on a device: the host looks at once for work that landed.
    #[serde(rename = "app.inFront")]
    InFront {},
    #[serde(rename = "requests.answer")]
    Choose {
        session: SessionId,
        request: String,
        choice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        override_agent: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        override_chosen: Vec<Chosen>,
    },
    #[serde(rename = "requests.reply")]
    Reply { session: SessionId, request: String, answers: Vec<crate::QuestionAnswer> },
    #[serde(rename = "results.open")]
    Open { session: SessionId },
    #[serde(rename = "results.openIn")]
    OpenIn { session: SessionId, opener: String },
    /// Opens a file of a session's folders, as its words name it (`src/moon.rs`, from its first
    /// folder), in the editor the host opens things in, on the host's own screen.
    #[serde(rename = "results.openFile")]
    OpenFile { session: SessionId, path: String },
    /// Reads a file linked in `session` (such as an agent artifact or a file in the session's
    /// folders) so any device can display it inside Icebow.
    #[serde(rename = "results.readFile")]
    ReadFile { session: SessionId, path: String },
    /// Lists user-facing artifacts belonging to `session` (e.g. Antigravity `brain/` artifacts and
    /// handed-over files), ordered most recently modified first.
    #[serde(rename = "results.artifacts")]
    ListArtifacts { session: SessionId },
    #[serde(rename = "sessions.stop")]
    Stop { session: SessionId },
    /// Resumes a stopped session with its current agent from where it left off.
    #[serde(rename = "sessions.resume")]
    Resume { session: SessionId },
    /// Immediately stops a stuck/quiet running turn and triggers Icebow's recovery retry now.
    #[serde(rename = "sessions.recoverNow")]
    RecoverNow { session: SessionId },
    /// Snoozes an active quiet-turn warning so a long-running command or wait continues undisturbed.
    #[serde(rename = "sessions.keepWaiting")]
    KeepWaiting { session: SessionId },
    /// Sends a non-destructive mid-turn check-in to a quiet running agent without stopping it.
    #[serde(rename = "sessions.nudgeQuiet")]
    NudgeQuiet { session: SessionId },
    /// Compacts a resting session's context via native provider compaction or host-driven fresh handoff.
    #[serde(rename = "sessions.compact")]
    Compact {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
        #[serde(default)]
        mode: crate::CompactMode,
    },
    #[serde(rename = "sessions.fork")]
    Fork {
        session: SessionId,
        #[serde(default)]
        before: Option<u64>,
    },
    #[serde(rename = "sessions.rewind")]
    Rewind {
        session: SessionId,
        to: u64,
        #[serde(default)]
        then: Option<Saying>,
    },
    #[serde(rename = "projects.add")]
    AddProject { path: String },
    #[serde(rename = "projects.remove")]
    RemoveProject { project: ProjectId },
    #[serde(rename = "folders.list")]
    Folders {
        #[serde(default)]
        path: Option<String>,
    },
    #[serde(rename = "files.browse")]
    BrowseFiles {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        show_hidden: bool,
        #[serde(default)]
        sort: crate::BrowseSort,
    },
    #[serde(rename = "projects.branches")]
    Branches { project: ProjectId },
    #[serde(rename = "devices.invite")]
    Invite {},
    #[serde(rename = "devices.list")]
    Devices {},
    #[serde(rename = "host.relays")]
    SetRelays { relays: String },
    #[serde(rename = "devices.remove")]
    RemoveDevice { device: DeviceId },
    #[serde(rename = "devices.name")]
    NameDevice { device: DeviceId, name: String },
    #[serde(rename = "devices.trust")]
    Trust { device: DeviceId, name: String },
    /// The token Apple's push service reaches this device by, in hex, and whether it is one of its
    /// sandbox, for a development build: the host pushes its sessions' news to it. With them the key,
    /// in hex, the host seals what its notices say with, which only this device opens: without one,
    /// they say only that a session has news. It answers whether this host pushes.
    #[serde(rename = "devices.push")]
    Push {
        token: String,
        sandbox: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
    },
    /// Forgets the push token this device gave, so the host pushes nothing to it until it gives
    /// one again. It answers that this host no longer pushes.
    #[serde(rename = "devices.unpush")]
    Unpush {},
    #[serde(rename = "host.settings")]
    Settings {},
    /// Like `host.settings`, but omits per-agent slash-command catalogs to keep peer errand
    /// payloads small over WAN/relay links.
    #[serde(rename = "host.brief_settings")]
    BriefSettings {},
    /// Compact peer overview (`Described`) for `list_computers` / `list_agents` without downloading
    /// full session history or slash-command catalogs.
    #[serde(rename = "host.overview")]
    PeerOverview {},
    #[serde(rename = "host.set")]
    Set { key: String, value: String },
    /// Asks the host's agents again whether they are signed in, and those that said no what they
    /// offer.
    #[serde(rename = "agents.check")]
    CheckAgents {},
    /// The folders where the agents' own apps kept sessions since `since_ms` that are not here yet.
    #[serde(rename = "history.kept")]
    Kept { since_ms: u64 },
    /// Brings in the sessions the agents' own apps kept since `since_ms` in `folders`, as past work,
    /// newest first; `passed` are folders the person chose not to bring sessions from, now or later.
    #[serde(rename = "history.bringIn")]
    BringIn {
        since_ms: u64,
        folders: Vec<String>,
        #[serde(default)]
        passed: Vec<String>,
    },
    #[serde(rename = "agents.install")]
    InstallAgent { agent: String },
    #[serde(rename = "agents.uninstall")]
    UninstallAgent { agent: String },
    #[serde(rename = "agents.signOut")]
    SignOutAgent { agent: String },
    #[serde(rename = "agents.useResetTicket")]
    UseResetTicket {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket_id: Option<String>,
    },
    #[serde(rename = "agents.update")]
    UpdateAgents {},
    #[serde(rename = "permissions.list")]
    Permissions {},
    #[serde(rename = "permissions.ask")]
    Allow { permission: String },
    #[serde(rename = "permissions.need")]
    Need {
        session: SessionId,
        permission: String,
        #[serde(default)]
        why: String,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "tasks.output")]
    TaskOutput { session: SessionId, task: String },
    #[serde(rename = "tasks.stop")]
    StopTask { session: SessionId, task: String },
    /// Starts or stops a host-managed background watch (GitHub Actions workflow run or workspace
    /// command) that surfaces in the session's Background Tasks and automatically wakes the session
    /// when it finishes.
    #[serde(rename = "tasks.watch")]
    WatchBackground {
        session: SessionId,
        #[serde(default)]
        name: String,
        #[serde(default)]
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workflow: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_done: Option<String>,
        #[serde(default = "default_rex_submit")]
        wake_on_done: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_seconds: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stop: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    #[serde(rename = "changes.patch")]
    Patch {
        session: SessionId,
        #[serde(default)]
        turn: Option<u64>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        all_turns: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
    #[serde(rename = "visuals.draw")]
    Draw { session: SessionId, title: String, svg: String },
    #[serde(rename = "canvas.open")]
    CanvasOpen {
        session: SessionId,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        title: String,
        html: String,
        #[serde(default)]
        state: Value,
        #[serde(default)]
        focus: CanvasFocus,
        #[serde(default)]
        display: CanvasDisplay,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
    },
    #[serde(rename = "canvas.update")]
    CanvasUpdate {
        session: SessionId,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        html: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        patches: Vec<CanvasPatch>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<Value>,
    },
    #[serde(rename = "canvas.read")]
    CanvasRead {
        session: SessionId,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        #[serde(default, skip_serializing_if = "is_false")]
        include_html: bool,
    },
    #[serde(rename = "canvas.event")]
    CanvasEvent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        action: String,
        #[serde(default)]
        payload: Value,
    },
    #[serde(rename = "canvas.state")]
    CanvasSetState {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        #[serde(default)]
        patch: Value,
    },
    #[serde(rename = "canvas.close")]
    CanvasClose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
    },
    /// Publishes a standalone snapshot of a Canvas to Cloudflare Drop via `cf deploy ./public --temporary-account`.
    #[serde(rename = "canvas.share")]
    CanvasShare {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        /// Current UI theme token map (`dark`, `bg`, `fg`, ...) baked into the exported snapshot.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        theme: Option<Value>,
    },
    #[serde(rename = "preview.command")]
    PreviewCommand { session: SessionId, command: PreviewCommand },
    #[serde(rename = "preview.reply")]
    PreviewReply {
        request_id: String,
        ok: bool,
        #[serde(default)]
        result: Value,
    },
    #[serde(rename = "preview.status")]
    PreviewStatus {
        open: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    #[serde(rename = "plugins.list")]
    ListPlugins {},
    #[serde(rename = "plugins.add")]
    AddPlugin { path: String },
    #[serde(rename = "plugins.installBuiltIn")]
    InstallBuiltInPlugin { plugin: String },
    #[serde(rename = "plugins.addMcp")]
    AddMcpPlugin {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        command: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        secret_env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auth_provider: Option<String>,
    },
    #[serde(rename = "plugins.propose")]
    ProposePlugin {
        session: SessionId,
        proposal: PluginProposal,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "plugins.remove")]
    RemovePlugin { plugin: String },
    #[serde(rename = "plugins.reload")]
    ReloadPlugin { plugin: String },
    #[serde(rename = "plugins.checkUpdates")]
    CheckPluginUpdates {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
    #[serde(rename = "plugins.previewUpdate")]
    PreviewPluginUpdate { plugin: String },
    #[serde(rename = "plugins.applyUpdate")]
    ApplyPluginUpdate { plugin: String, expected_hash: String },
    #[serde(rename = "plugins.enable")]
    SetPluginEnabled {
        plugin: String,
        enabled: bool,
        /// When `true`, toggles only this host via a local override without updating synced state.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        local_only: bool,
    },
    /// Exports a custom/shared plugin's directory bundle so a paired client can relay it to another host.
    #[serde(rename = "plugins.exportBundle")]
    ExportPluginBundle { plugin: String, expected_hash: String },
    /// Imports a custom/shared plugin bundle relayed from a paired host after hash verification.
    #[serde(rename = "plugins.importBundle")]
    ImportPluginBundle { bundle: crate::PluginBundle },
    /// Converts a local-folder plugin into a synced bundle plugin so paired computers can install it.
    #[serde(rename = "plugins.share")]
    SharePlugin { plugin: String },
    /// Sets which paired host owns global `schedules` for a synced plugin (empty clears ownership).
    #[serde(rename = "plugins.setScheduleHost")]
    SetPluginScheduleHost { plugin: String, host_id: String },
    #[serde(rename = "plugins.call")]
    PluginCall {
        plugin: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canvas: Option<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        call_id: String,
        method: String,
        #[serde(default)]
        params: Value,
    },
    #[serde(rename = "plugins.tools")]
    ListPluginTools {},
    #[serde(rename = "plugins.readSkill")]
    ReadPluginSkill {
        plugin: String,
        skill: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    #[serde(rename = "plugins.toolCall")]
    PluginToolCall {
        session: SessionId,
        plugin: String,
        tool: String,
        #[serde(default)]
        arguments: Value,
    },
    #[serde(rename = "plugins.setConfig")]
    SetPluginConfig {
        plugin: String,
        key: String,
        #[serde(default)]
        value: Value,
    },
    #[serde(rename = "plugins.setSecret")]
    SetPluginSecret {
        plugin: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    #[serde(rename = "plugins.querySource")]
    QueryPluginSource {
        prefix: String,
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    #[serde(rename = "plugins.cardAction")]
    PluginCardAction {
        session: SessionId,
        plugin: String,
        card_id: String,
        action_id: String,
        #[serde(default)]
        payload: Value,
    },
    /// Lists host-owned OAuth connection accounts and configured BYO OAuth apps.
    #[serde(rename = "connectors.list")]
    ListConnectors {},
    /// Configures or clears a user-supplied (BYO) OAuth 2.0 client app for `provider` (e.g. `google`).
    #[serde(rename = "connectors.configureApp")]
    ConfigureOAuthApp {
        provider: String,
        client_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_secret: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authorize_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_url: Option<String>,
    },
    /// Starts a PKCE OAuth 2.0 flow on the host (loopback on desktop, or `icebow://oauth/callback`
    /// for remote mobile clients that forward only `(code, state)` back via `connectors.finishAuth`).
    #[serde(rename = "connectors.startAuth")]
    StartConnectorAuth {
        provider: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        scopes: Vec<String>,
        #[serde(default)]
        mobile_callback: bool,
    },
    /// Completes a pending PKCE OAuth flow on the host after receiving `(code, state)`.
    #[serde(rename = "connectors.finishAuth")]
    FinishConnectorAuth {
        state: String,
        code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// Connects `provider` with a personal API key instead of an OAuth sign-in. The key goes
    /// straight into the host's Keychain and syncs to paired hosts like a token.
    #[serde(rename = "connectors.addKey")]
    AddConnectorKey {
        provider: String,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// Removes a host-owned OAuth connection and deletes its Keychain tokens.
    #[serde(rename = "connectors.remove")]
    RemoveConnector { id: String },
    /// Discovers `authorize_url` and `token_url` from a domain's OIDC well-known configuration.
    #[serde(rename = "connectors.discoverOAuth")]
    DiscoverOAuth { issuer: String },
    /// Exports requested connection secrets so a paired client can sync them into another host's
    /// Keychain vault over encrypted `icebow/2`.
    #[serde(rename = "connectors.exportSecrets")]
    ExportConnectorSecrets {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        forges: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        oauth_apps: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        accounts: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        plugins: Vec<crate::PluginSecretRef>,
    },
    /// Imports connection secrets synced from a paired host into this host's Keychain vault.
    #[serde(rename = "connectors.importSecrets")]
    ImportConnectorSecrets { bundle: crate::ConnectorSecretBundle },
    #[serde(rename = "sessions.busy")]
    Busy {
        session: SessionId,
        #[serde(default)]
        text: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call: Option<String>,
    },
    #[serde(rename = "files.find")]
    Find {
        #[serde(default)]
        session: Option<SessionId>,
        #[serde(default)]
        projects: Vec<ProjectId>,
        query: String,
    },
    #[serde(rename = "host.reach")]
    Reach {},
    #[serde(rename = "hosts.join")]
    Join { host: HostId, reach: Vec<String>, name: String },
    #[serde(rename = "results.files")]
    Files { session: SessionId },
    #[serde(rename = "hosts.list")]
    Computers {},
    #[serde(rename = "hosts.introduce")]
    Introduce { host: HostId, device: DeviceId, name: String },
    #[serde(rename = "devices.vouch")]
    Vouch { device: DeviceId, name: String, of: DeviceId },
    #[serde(rename = "devices.disown")]
    Disown { of: DeviceId },
    #[serde(rename = "hosts.unasked")]
    Unasked { host: HostId, unasked: bool },
    #[serde(rename = "errands.ask")]
    Errand {
        session: SessionId,
        #[serde(default)]
        computer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capability: Option<String>,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        folders: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chosen: Vec<Chosen>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branching: Option<Branching>,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "errands.computers")]
    Survey {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computer: Option<String>,
    },
    #[serde(rename = "errands.agents")]
    ListAgents {
        #[serde(default)]
        computer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        refresh: bool,
    },
    /// Asks the host to probe its installed agents for fresh option/model catalogs.
    #[serde(rename = "agents.probe")]
    ProbeAgents {},
    #[serde(rename = "claims.take")]
    Claim {
        session: SessionId,
        what: String,
        #[serde(default)]
        why: String,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "claims.release")]
    ReleaseClaim {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        what: Option<String>,
    },
    #[serde(rename = "errands.wait")]
    AwaitErrand {
        errand: String,
        #[serde(default)]
        wait: u64,
    },
    /// Runs an agentless command on a paired computer (orchestrated by the requesting host).
    #[serde(rename = "errands.run")]
    RunOnComputer {
        session: SessionId,
        #[serde(default)]
        computer: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default)]
        shell: JobShell,
        #[serde(default)]
        sync: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifacts: Vec<String>,
        #[serde(default)]
        timeout_secs: u64,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "errands.job_wait")]
    AwaitRemoteJob {
        job: String,
        #[serde(default)]
        wait: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    #[serde(rename = "errands.job_stop")]
    StopRemoteJob {
        job: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
    },
    /// Starts an agentless job on this host (`jobs.start`).
    #[serde(rename = "jobs.start")]
    StartJob {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default)]
        shell: JobShell,
        #[serde(default)]
        sync: JobSync,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifacts: Vec<String>,
        #[serde(default)]
        timeout_secs: u64,
    },
    #[serde(rename = "jobs.status")]
    JobStatus {
        job: JobId,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "jobs.stop")]
    StopJob { job: JobId },
    #[serde(rename = "jobs.files")]
    JobFiles { job: JobId },
    /// Lists active agentless background jobs on this host (`jobs.list`).
    #[serde(rename = "jobs.list")]
    ListJobs {},
    #[serde(rename = "screen.look")]
    Look {
        #[serde(default)]
        display: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<Area>,
        width: u32,
        /// Optional hash of the last picture shown by this client; when the captured pixels match,
        /// the host replies `{ "unchanged": true }` instead of re-encoding and sending a JPEG.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<u64>,
        /// Optional JPEG quality hint (40..=90) to trade sharpness for speed while actively dragging.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quality: Option<u8>,
    },
    #[serde(rename = "screen.click")]
    Click {
        display: usize,
        x: f64,
        y: f64,
        #[serde(default, skip_serializing_if = "MouseButton::is_left")]
        button: MouseButton,
        #[serde(default = "default_clicks", skip_serializing_if = "is_one")]
        clicks: u8,
    },
    #[serde(rename = "screen.pointer")]
    Pointer {
        display: usize,
        x: f64,
        y: f64,
        phase: PointerPhase,
        #[serde(default, skip_serializing_if = "MouseButton::is_left")]
        button: MouseButton,
    },
    #[serde(rename = "screen.scroll")]
    Scroll { display: usize, x: f64, y: f64, dx: f64, dy: f64 },
    #[serde(rename = "screen.type")]
    Type { text: String },
    #[serde(rename = "screen.press")]
    Press {
        key: Key,
        #[serde(default, skip_serializing_if = "KeyModifiers::is_empty")]
        modifiers: KeyModifiers,
    },
    #[serde(rename = "screen.hotkey")]
    Hotkey {
        key: String,
        #[serde(default, skip_serializing_if = "KeyModifiers::is_empty")]
        modifiers: KeyModifiers,
    },
    #[serde(rename = "screen.clipboard_get")]
    ClipboardGet {},
    #[serde(rename = "screen.clipboard_set")]
    ClipboardSet {
        text: String,
        #[serde(default, skip_serializing_if = "is_false")]
        paste: bool,
    },
    #[serde(rename = "simulators.look")]
    LookAtSimulator { simulator: SimulatorId, width: u32 },
    #[serde(rename = "simulators.touch")]
    TouchSimulator { simulator: SimulatorId, touch: Touch },
    #[serde(rename = "terminals.list")]
    Terminals {},
    #[serde(rename = "terminals.read")]
    ReadTerminal {
        #[serde(default)]
        session: Option<SessionId>,
        #[serde(default)]
        terminal: Option<TerminalId>,
        #[serde(default)]
        tail_lines: Option<u32>,
    },
    #[serde(rename = "terminals.open")]
    OpenTerminal {
        #[serde(default)]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        projects: Vec<ProjectId>,
        size: Cells,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    #[serde(rename = "terminals.run")]
    Run {
        session: SessionId,
        command: String,
        size: Cells,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    /// Runs an agent's own sign-in, one of the ways it offers, in a terminal of its own.
    #[serde(rename = "agents.sign_in")]
    SignIn {
        agent: String,
        way: String,
        size: Cells,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
    },
    #[serde(rename = "terminals.attach")]
    AttachTerminal { terminal: TerminalId },
    #[serde(rename = "terminals.detach")]
    DetachTerminal { terminal: TerminalId },
    #[serde(rename = "terminals.input")]
    Input { terminal: TerminalId, data: Bytes },
    #[serde(rename = "terminals.resize")]
    Resize { terminal: TerminalId, size: Cells },
    #[serde(rename = "terminals.close")]
    CloseTerminal { terminal: TerminalId },
    /// Starts a session-scoped dev server inside a managed terminal, waiting until it becomes ready
    /// (loopback port/URL detected, `ready_pattern` matched, or early exit) or `wait` seconds elapse.
    #[serde(rename = "dev_servers.start")]
    StartDevServer {
        session: SessionId,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ready_pattern: Option<String>,
        #[serde(default)]
        wait: u64,
    },
    /// Stops one dev server (by terminal id or name) or all dev servers belonging to `session`.
    #[serde(rename = "dev_servers.stop")]
    StopDevServer {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
    /// Lists configured Rex servers and their live sessions/blocks over built-in Tailscale.
    #[serde(rename = "rex.list")]
    RexList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
    },
    /// Adds (or updates) a Rex server reachable over built-in Tailscale.
    #[serde(rename = "rex.add_host")]
    RexAddHost {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
    },
    /// Removes a configured Rex server.
    #[serde(rename = "rex.remove_host")]
    RexRemoveHost { id: String },
    /// Enables or disables automatic connection to a configured Rex server.
    #[serde(rename = "rex.set_enabled")]
    RexSetEnabled { id: String, enabled: bool },
    /// Enables or disables phone push notifications when panes on a Rex server become blocked.
    #[serde(rename = "rex.set_notify_blocked")]
    RexSetNotifyBlocked { id: String, notify_blocked: bool },
    /// Sends a message/input to a Rex terminal block over built-in Tailscale.
    #[serde(rename = "rex.send")]
    RexSend {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
        message: String,
        #[serde(default = "default_rex_submit")]
        submit: bool,
        #[serde(default = "default_rex_submit")]
        notify_on_done: bool,
        #[serde(default)]
        include_reply_hint: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "is_zero")]
        wait_seconds: u64,
    },
    /// Reads screen/scrollback text and OSC 7501 status from a Rex terminal block.
    #[serde(rename = "rex.read")]
    RexRead {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<usize>,
    },
    /// Creates a new Rex session with a terminal block over built-in Tailscale.
    #[serde(rename = "rex.start")]
    RexStart {
        #[serde(default)]
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        #[serde(default = "default_rex_submit")]
        notify_on_done: bool,
        #[serde(default)]
        include_reply_hint: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "is_zero")]
        wait_seconds: u64,
    },
    /// Starts or stops live streaming updates (`Frame::RexPane` + `Frame::RexOutput`) for one or
    /// more Rex terminal blocks (e.g. all visible split panes in the active Rex window).
    #[serde(rename = "rex.watch")]
    RexWatch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
        /// Optional list of all block IDs in `session` to stream simultaneously. When empty, falls
        /// back to `[block]` for single-pane compatibility.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        blocks: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lines: Option<usize>,
        /// Request ANSI/VT stream snapshots instead of `GHOSTSNP` binary snapshots (for clients
        /// without `libghostty-vt`, such as Android and Linux).
        #[serde(default, skip_serializing_if = "is_false")]
        vt_only: bool,
        /// Optional client viewport cell width so the daemon can auto-fit remaining watchers when
        /// another watcher (e.g. a mobile phone) disconnects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cols: Option<u16>,
        /// Optional client viewport cell height paired with `cols`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rows: Option<u16>,
        /// When true, updates the active watcher's viewport dimensions in place without restarting
        /// the live stream or replaying a fresh snapshot.
        #[serde(default, skip_serializing_if = "is_false")]
        update_viewport: bool,
        /// When true, forces a fresh upstream snapshot replay for already-watched blocks (e.g.
        /// Refresh / Reconnect button).
        #[serde(default, skip_serializing_if = "is_false")]
        force_refresh: bool,
    },
    /// Writes raw interactive keystrokes/bytes directly to a Rex terminal block.
    #[serde(rename = "rex.write")]
    RexWrite { host: String, session: String, block: String, data: Bytes },
    /// Requests a new column/row size for a Rex terminal block.
    #[serde(rename = "rex.resize")]
    RexResize { host: String, session: String, block: String, cols: u16, rows: u16 },
    /// Creates a new shell terminal window or split pane inside an existing Rex session.
    #[serde(rename = "rex.add_pane")]
    RexAddPane {
        host: String,
        session: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor_block: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default)]
        mode: RexAddMode,
    },
    /// Moves the split divider between two Rex blocks (`session.resize_pane`).
    #[serde(rename = "rex.resize_split")]
    RexResizeSplit {
        host: String,
        session: String,
        before_block: String,
        after_block: String,
        direction: RexSplitDirection,
        ratio: f32,
    },
    /// Moves a Rex block into a new split beside an anchor block (`session.move_block`).
    #[serde(rename = "rex.move_pane")]
    RexMovePane {
        host: String,
        session: String,
        block: String,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    },
    /// Swaps the positions of two Rex blocks in place (`session.swap_blocks`).
    #[serde(rename = "rex.swap_panes")]
    RexSwapPanes { host: String, session: String, block: String, other_block: String },
    /// Zooms or unzooms a Rex block inside its window (`session.zoom_block`).
    #[serde(rename = "rex.zoom_pane")]
    RexZoomPane {
        host: String,
        session: String,
        block: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zoom: Option<bool>,
    },
    /// Moves a tiled Rex block into a new floating layer (`session.float_block`).
    #[serde(rename = "rex.float_pane")]
    RexFloatPane { host: String, session: String, block: String, bounds: [f32; 4] },
    /// Moves or resizes a floating layer (`session.resize_layer`).
    #[serde(rename = "rex.resize_layer")]
    RexResizeLayer { host: String, session: String, layer_id: String, bounds: [f32; 4] },
    /// Raises a floating layer to the front of its window (`session.raise_layer`).
    #[serde(rename = "rex.raise_layer")]
    RexRaiseLayer { host: String, session: String, layer_id: String },
    /// Minimizes or restores a floating layer (`session.set_layer_state`).
    #[serde(rename = "rex.set_layer_state")]
    RexSetLayerState {
        host: String,
        session: String,
        layer_id: String,
        minimized: bool,
        #[serde(default)]
        focus: bool,
    },
    /// Focuses a Rex block and makes its window active (`session.focus_block`).
    #[serde(rename = "rex.focus_pane")]
    RexFocusPane { host: String, session: String, block: String },
    /// Closes one terminal block inside a Rex session (`block.close`).
    #[serde(rename = "rex.close_pane")]
    RexClosePane { host: String, session: String, block: String },
    /// Closes an entire window (and all its split panes) inside a Rex session (`session.close_window`).
    #[serde(rename = "rex.close_window")]
    RexCloseWindow { host: String, session: String, window: String },
    /// Renames a Rex session's label (`session.set_label`).
    #[serde(rename = "rex.rename_session")]
    RexRenameSession { host: String, session: String, label: String },
    /// Destroys a Rex session and all of its windows and panes (`session.destroy`).
    #[serde(rename = "rex.delete_session")]
    RexDeleteSession { host: String, session: String },
    /// Lists peers currently visible on Icebow's built-in Tailscale tailnet.
    #[serde(rename = "rex.tailnet_peers")]
    RexTailnetPeers {},
}

fn default_rex_submit() -> bool {
    true
}

/// Words the person quoted from a session, and what they said about them
/// there and then. Without a reply it goes as the words alone, as quotes
/// always did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Quote {
    pub words: String,
    pub reply: String,
}

impl From<&str> for Quote {
    fn from(words: &str) -> Self {
        Self { words: words.to_owned(), reply: String::new() }
    }
}

impl Quote {
    /// A quote of a picture: its words show it, by `name`, from `address` (a picture kept beside
    /// its session is pointed at by [`crate::HandedFile::in_words`]).
    pub fn picture(name: &str, address: &str) -> Self {
        let name: String = name.chars().filter(|c| !matches!(c, '[' | ']' | '\n' | '\r')).collect();
        Self::from(format!("![{}](<{address}>)", name.trim()).as_str())
    }

    /// A quote of a `@provider` (or legacy `@role`) sidecar's reply, attributed to `handle` so
    /// Main's composer and sent bubble show where it came from without changing the wire format.
    pub fn sidecar(handle: &str, body: &str) -> Self {
        let handle = handle.trim().trim_start_matches('@');
        Self::from(format!("From @{handle}:\n{}", body.trim()).as_str())
    }

    /// The sidecar handle and quoted body when this quote came from [`Self::sidecar`].
    pub fn quoted_sidecar(&self) -> Option<(&str, &str)> {
        let rest = self.words.strip_prefix("From @")?;
        let (handle, body) = rest.split_once(":\n")?;
        let valid = !handle.is_empty() && handle.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        let body = body.trim();
        (valid && !body.is_empty()).then_some((handle, body))
    }

    /// The name and address of the picture this quotes, when it quotes one.
    pub fn quoted_picture(&self) -> Option<(&str, &str)> {
        let inside = self.words.trim().strip_prefix("![")?.strip_suffix(')')?;
        let (name, address) = inside.split_once("](")?;
        let address = address.strip_prefix('<').and_then(|bare| bare.strip_suffix('>')).unwrap_or(address);
        let plain = |part: &str| !part.contains(['\n', '[', ']']);
        (plain(name) && plain(address) && !address.is_empty() && !address.contains(['<', '>']))
            .then_some((name, address))
    }

    /// This quote with the address of the picture it quotes changed to what `change` says, or as
    /// it is when it quotes no picture or `change` says nothing.
    pub fn picture_at(&self, change: impl FnOnce(&str) -> Option<String>) -> Self {
        match self.quoted_picture().and_then(|(name, address)| Some((name, change(address)?))) {
            Some((name, address)) => Self { reply: self.reply.clone(), ..Self::picture(name, &address) },
            None => self.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Replied {
    words: String,
    reply: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum QuoteForm {
    Words(String),
    Replied(Replied),
}

impl Serialize for Quote {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self.reply.is_empty() {
            true => to.serialize_str(&self.words),
            false => Replied { words: self.words.clone(), reply: self.reply.clone() }.serialize(to),
        }
    }
}

impl<'de> Deserialize<'de> for Quote {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        Ok(match QuoteForm::deserialize(from)? {
            QuoteForm::Words(words) => Self { words, reply: String::new() },
            QuoteForm::Replied(Replied { words, reply }) => Self { words, reply },
        })
    }
}

mod quotes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::Quote;

    pub(super) fn serialize<S: Serializer>(quotes: &[Quote], to: S) -> Result<S::Ok, S::Error> {
        match quotes {
            [] => to.serialize_none(),
            [one] => one.serialize(to),
            many => many.serialize(to),
        }
    }

    /// A list is tried first: a quote's own form, read as a struct, would take a list of two.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Quoted {
        Many(Vec<Quote>),
        One(Quote),
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Quote>, D::Error> {
        Ok(match Option::<Quoted>::deserialize(from)? {
            None => Vec::new(),
            Some(Quoted::One(one)) => vec![one],
            Some(Quoted::Many(many)) => many,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saying {
    pub text: String,
    #[serde(default)]
    pub projects: Vec<ProjectId>,
    #[serde(default)]
    pub session: Option<SessionId>,
    #[serde(default, with = "quotes")]
    pub about: Vec<Quote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Host-local file or folder paths chosen directly on the host computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<SessionId>,
    /// `@provider` agent IDs/handles referenced mid-sentence in this message (injects latest
    /// sidecar reply when present, or hints Main to call `consult`).
    #[serde(default, skip_serializing_if = "Vec::is_empty", alias = "roles")]
    pub providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brought: Vec<Brought>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<Chosen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Asker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ran: Option<Ran>,
    /// Where a new session's work goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branching: Option<Branching>,
    /// GitHub PRs or issues linked to a new session on creation.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<GitHubLink>,
}

/// Request payload for `sessions.consult`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsultSidecar {
    /// Existing parent session, or `None` when invoked from a blank New Session composer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Provider handle, agent ID, or display name (e.g. `"codex"`, `"codex-acp"`, `"Codex"`).
    pub agent: String,
    /// Optional model override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning/effort override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Permission boundary enforced by Icebow's ACP guard (defaults to `ReadOnly`).
    #[serde(default)]
    pub access: crate::SidecarAccess,
    /// Context automatically packed from the parent session (defaults to `Auto`).
    #[serde(default)]
    pub context_mode: crate::SidecarContextMode,
    /// Prompt text to send to the sidecar.
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Host-local file or folder paths chosen directly on the host computer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host_files: Vec<String>,
    /// When true, resets any existing sidecar thread for `(session, agent)` before asking.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset: bool,
    /// Optional wait duration in seconds (used by MCP `consult` to block until the sidecar finishes;
    /// `None` returns immediately after dispatching so the UI opens Right Stage live).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_seconds: Option<u64>,
    /// Target projects when `session` is `None` (blank New Session).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<ProjectId>,
    /// Explicit folders when `session` is `None`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// Worktree/branching choice when `session` is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branching: Option<Branching>,
    /// Chosen main agent for the newly created draft session when `session` is `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brought {
    pub title: String,
    pub on: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<String>,
}

fn default_clicks() -> u8 {
    1
}

fn is_one(count: &u8) -> bool {
    *count == 1
}

fn is_zero(at: &u64) -> bool {
    *at == 0
}

fn is_false(flag: &bool) -> bool {
    !*flag
}

fn default_canvas_producer() -> String {
    crate::CANVAS_PRODUCER_AGENT.to_owned()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Ok(Value),
    Error(String),
}

fn is_step_done(status: &StepStatus) -> bool {
    *status == StepStatus::Done
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Done,
    Running,
    Failed,
    #[serde(other)]
    Unknown,
}

/// Semantic kind of an agent timeline step, used to pick a matching icon and working animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Think,
    Command,
    Search,
    Read,
    Edit,
    Web,
    Tool,
    Subagent,
    Plan,
    Guardian,
    Comment,
    Automation,
    #[default]
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepFile {
    /// File path (absolute, `~/...`, or relative to the session's folders).
    pub path: String,
    /// Optional 1-based inclusive `(start, end)` line range (e.g. `(560, 630)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
}

impl StepFile {
    /// Address passed to `results.readFile` / `results.openFile`, preserving any line range.
    pub fn target(&self) -> String {
        match self.lines {
            Some((start, end)) if start == end => format!("{}#L{start}", self.path),
            Some((start, end)) => format!("{}#L{start}-L{end}", self.path),
            None => self.path.clone(),
        }
    }
}

/// Structured metadata for a delegated subagent or swarm worker step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepSubagent {
    /// Human-readable role or delegated task title (e.g. `"Settings Overflow Auditor"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// Optional subagent type/preset when distinct from `role` (e.g. `"research"`, `"Explore"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Optional model override when non-default (e.g. `"pro"`, `"haiku"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional workspace isolation mode when non-default (e.g. `"branch"`, `"share"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Delegated prompt / brief given to the subagent (preserved when result arrives).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief: Option<String>,
    /// Optional concise live activity note (e.g. `"Reading mod.rs"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// Optional provider subagent/task id (e.g. `conversationId`) for correlating live updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// Optional worker count when spawning a homogeneous group (e.g. swarm `×3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
}

/// Maximum single-line inline prompt length before a resolved card exposes an expandable drawer
/// so the full untruncated prompt or answer remains readable.
pub const STEP_PROMPT_INLINE_CHARS: usize = 120;

/// One question and the person's recorded answer from a resolved question card.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepPromptAnswer {
    /// Short label for the question when provided (e.g. `"Database"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    /// Full question text shown on the card.
    pub question: String,
    /// Formatted answer (picked option names and/or written text), empty when skipped/unanswered.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
}

/// Structured context from a resolved approval, permission, or question card, stored on a moment
/// step so the timeline shows what was asked inline and expands longer details on demand.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepPrompt {
    /// Prompt or subject of the card (omitted for plan cards where the plan tile sits directly
    /// above the moment).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Additional card context (command, script preview, folder, explanation) when distinct from
    /// `title`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
    /// The choice label the person picked (e.g. `"Allow"`, `"Decline"`), or `None` for question
    /// forms and expired prompts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
    /// Question/answer pairs for a resolved or skipped question-form card.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<StepPromptAnswer>,
    /// Whether the card expired before the person answered.
    #[serde(default, skip_serializing_if = "is_false")]
    pub expired: bool,
}

impl StepPrompt {
    pub fn is_expandable(&self) -> bool {
        if self.what.as_deref().is_some_and(|w| !w.trim().is_empty()) {
            return true;
        }
        if self.answers.len() > 1 {
            return true;
        }
        if let [only] = self.answers.as_slice() {
            return only.question.contains('\n')
                || only.question.chars().count() > STEP_PROMPT_INLINE_CHARS
                || only.answer.contains('\n')
                || only.answer.chars().count() > STEP_PROMPT_INLINE_CHARS;
        }
        self.title.contains('\n') || self.title.chars().count() > STEP_PROMPT_INLINE_CHARS
    }
}

/// Optional structured details attached to an agent timeline step (command/output drawer and/or
/// clickable file reference).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StepDetail {
    /// Stable tool call id so later updates fold onto the same step in-place.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "is_step_done")]
    pub status: StepStatus,
    /// Semantic kind of this step (command, read, edit, search, think, tool, web, subagent, plan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StepKind>,
    /// Paired computer name when this step ran remotely (rendered as an inline host chip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
    /// Shell command or tool query shown at the top of an expanded step drawer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Working directory where `command` ran, formatted compactly (`~/...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Bounded, ANSI-stripped command/tool output or diff preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Whether `output` was truncated to fit the storage budget.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
    /// Exit code reported for a command step, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// File referenced by this step (clickable to open in Icebow's file viewer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<StepFile>,
    /// Subagent or swarm delegation metadata when this step launched a subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Box<StepSubagent>>,
    /// Resolved approval, permission, or question card metadata for a moment step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<Box<StepPrompt>>,
}

impl StepDetail {
    pub fn is_expandable(&self) -> bool {
        self.command.as_deref().is_some_and(|text| !text.trim().is_empty())
            || self.output.as_deref().is_some_and(|text| !text.trim().is_empty())
            || self.exit_code.is_some()
            || self.subagent.as_ref().is_some_and(|s| s.brief.as_deref().is_some_and(|b| !b.trim().is_empty()))
            || self.prompt.as_ref().is_some_and(|p| p.is_expandable())
    }

    pub fn is_empty(&self) -> bool {
        self.id.is_empty()
            && self.status == StepStatus::Done
            && self.kind.is_none()
            && self.computer.is_none()
            && !self.is_expandable()
            && self.file.is_none()
            && self.subagent.is_none()
            && self.prompt.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum Item {
    CompletionReview {
        answer: u64,
        accepted: bool,
    },
    Step {
        text: String,
        #[serde(default, skip_serializing_if = "is_false")]
        moment: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<StepDetail>,
    },
    Withdrawn {
        held: String,
    },
    Said {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery: Option<Delivery>,
        text: String,
        #[serde(default, with = "quotes")]
        about: Vec<Quote>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<HandedFile>,
    },
    Mentions {
        sessions: Vec<Mention>,
    },
    Message {
        text: String,
        #[serde(default)]
        turn: u64,
    },
    Note {
        text: String,
    },
    Visual {
        title: String,
        svg: String,
    },
    Canvas {
        #[serde(default = "default_canvas_producer")]
        producer: String,
        id: String,
        title: String,
        #[serde(default)]
        rev: u64,
    },
    /// Schema-validated native timeline card posted by a plugin (`sessions.post_card`).
    PluginCard {
        plugin: String,
        card_id: String,
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        subtitle: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        body: String,
        #[serde(default)]
        tone: crate::PluginCardTone,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<crate::PluginCardAction>,
    },
    /// Compact inline card linking to a bound `@provider` sidecar session in the Right Stage.
    Role {
        handle: String,
        label: String,
        #[serde(default)]
        agent: String,
        child: SessionId,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        asked: String,
    },
    /// Compact inline card in a parent session linking to a child session started via `start_session`.
    Spawned {
        child: SessionId,
        #[serde(default)]
        computer: String,
        #[serde(default)]
        here: bool,
        #[serde(default)]
        agent: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        model: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        effort: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        swapped_from: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        asked: String,
    },
    Picture {
        file: HandedFile,
    },
    /// The agent's to-do list, as it stands. Its tag stays "plan", the name kept conversations and
    /// older apps know it by.
    #[serde(rename = "plan")]
    Todos {
        items: Vec<Todo>,
    },
    /// A plan the agent put to the person to approve, kept in the conversation: where they answered
    /// it, or where the agent wrote it, for one that then asks only in words.
    Proposal {
        text: String,
    },
    Point {
        of: u64,
        #[serde(flatten)]
        point: Point,
    },
    Rewound {
        to: u64,
    },
    /// A context compaction event in the session timeline, folded in-place by `id`.
    Compacted {
        id: String,
        #[serde(default)]
        status: crate::CompactionStatus,
        #[serde(default)]
        trigger: crate::CompactionTrigger,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub held: String,
    pub turn: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Point {
    pub cursor: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub fork: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub rewind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Listed", into = "Listed")]
pub struct Todo {
    pub text: String,
    pub state: TodoState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoState {
    Going,
    Done,
    /// Over without being done: the agent passed it by.
    Skipped,
    /// Over without being done: the agent could not do it.
    Failed,
    /// Not begun, and so any state added later that this Icebow does not know.
    #[default]
    #[serde(other)]
    Waiting,
}

/// A to-do as it goes to apps and is kept. One skipped or failed goes as done, with how it ended
/// beside it, so apps that know only waiting, going and done show it as over.
#[derive(Serialize, Deserialize)]
struct Listed {
    text: String,
    #[serde(default)]
    state: TodoState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ended: Option<TodoState>,
}

impl From<Listed> for Todo {
    fn from(Listed { text, state, ended }: Listed) -> Self {
        let state = match (state, ended) {
            (TodoState::Done, Some(ended @ (TodoState::Skipped | TodoState::Failed))) => ended,
            _ => state,
        };
        Todo { text, state }
    }
}

impl From<Todo> for Listed {
    fn from(Todo { text, state }: Todo) -> Self {
        match state {
            TodoState::Skipped | TodoState::Failed => Listed { text, state: TodoState::Done, ended: Some(state) },
            _ => Listed { text, state, ended: None },
        }
    }
}

#[cfg(test)]
mod tests;
