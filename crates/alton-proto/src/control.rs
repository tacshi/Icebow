use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    canvas::{Canvas, CanvasFocus, CanvasPatch, CanvasScope},
    device::{Area, HostActivity, Key, Simulator, SimulatorId, Touch},
    errand::{JobId, JobShell, JobSync},
    files::HandedFile,
    git::{Branching, GitHubApproval, GitHubKind, GitHubLink, MergeMethod, ReviewVerdict},
    id::{DeviceId, HostId, ProjectId, Seq, SessionId},
    plugin::PluginProposal,
    preview::PreviewCommand,
    session::{Asker, Event},
    settings::{Chosen, HostSettings},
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
    /// Invokes a configured `@role` sidecar bound to an existing session, or starts a new draft
    /// session with the role sidecar active when `session` is `None`.
    #[serde(rename = "sessions.invokeRole")]
    InvokeRole(InvokeRole),
    /// Unbinds and archives the active sidecar for `(session, role)` so the next invocation starts fresh.
    #[serde(rename = "sessions.resetRole")]
    ResetRole { session: SessionId, role: String },
    /// Lists bound roles and their current status for `session` (also used by Alton MCP tools).
    #[serde(rename = "sessions.listRoles")]
    ListRoles { session: SessionId },
    /// Reads the latest output (and optional history) of a bound `@role` sidecar for `session`.
    #[serde(rename = "sessions.readRole")]
    ReadRoleResult {
        session: SessionId,
        role: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_history: bool,
    },
    /// Pauses (or resumes) every role hook in `session`, for scratch work.
    #[serde(rename = "sessions.muteRoleHooks")]
    MuteRoleHooks { session: SessionId, muted: bool },
    /// Saves or deletes (`role: None`) a `@role` in `<ALTON_HOME>/roles.json`.
    #[serde(rename = "roles.save")]
    SaveRole {
        handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role: Option<crate::RoleSpec>,
    },
    /// Restores built-in role templates into `<ALTON_HOME>/roles.json` (adding any missing defaults).
    #[serde(rename = "roles.restoreDefaults")]
    RestoreDefaultRoles {},
    /// Merges portable cross-device config (roles and instructions) into this host using LWW timestamps.
    #[serde(rename = "config.sync")]
    SyncConfig { config: crate::SharedConfig },
    /// Lists configured `@role` definitions and installed agents on this host (for MCP tools).
    #[serde(rename = "roles.listConfigs")]
    ListRoleConfigs {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_templates: bool,
    },
    /// Proposes creating, updating, or deleting a `@role` via a confirmation card in `session`.
    #[serde(rename = "roles.configure")]
    ConfigureRole {
        session: SessionId,
        proposal: crate::RoleConfigProposal,
        #[serde(default)]
        wait: u64,
    },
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
    GitHubUnlink { session: SessionId, kind: GitHubKind, number: u64 },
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
    /// Alton came to the front on a device: the host looks at once for work that landed.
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
    /// folders) so any device can display it inside Alton.
    #[serde(rename = "results.readFile")]
    ReadFile { session: SessionId, path: String },
    #[serde(rename = "sessions.stop")]
    Stop { session: SessionId },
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
        command: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        secret_env: BTreeMap<String, String>,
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
    SetPluginEnabled { plugin: String, enabled: bool },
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
    },
    #[serde(rename = "screen.click")]
    Click { display: usize, x: f64, y: f64 },
    #[serde(rename = "screen.type")]
    Type { text: String },
    #[serde(rename = "screen.press")]
    Press { key: Key },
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

    /// Legacy alias for [`Self::sidecar`].
    pub fn role(handle: &str, body: &str) -> Self {
        Self::sidecar(handle, body)
    }

    /// Legacy alias for [`Self::quoted_sidecar`].
    pub fn quoted_role(&self) -> Option<(&str, &str)> {
        self.quoted_sidecar()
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<SessionId>,
    /// Bound `@role` handles referenced inline in this message (their latest outputs are injected).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<String>,
    /// `@provider` agent IDs/handles referenced mid-sentence in this message (injects latest
    /// sidecar reply when present, or hints Main to call `consult`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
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
    /// Permission boundary enforced by Alton's ACP guard (defaults to `ReadOnly`).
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

/// Request payload for `sessions.invokeRole`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvokeRole {
    /// Existing parent session, or `None` when invoked from a blank New Session composer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// Role handle (e.g. `"reviewer"`, `"brainstormer"`).
    pub role: String,
    /// Prompt text after the leading `@role` (empty falls back to the role's `default_ask`).
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Optional one-off agent override when invoking an unconfigured role (or alongside saving).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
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
    /// File referenced by this step (clickable to open in Alton's file viewer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<StepFile>,
    /// Subagent or swarm delegation metadata when this step launched a subagent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Box<StepSubagent>>,
}

impl StepDetail {
    pub fn is_expandable(&self) -> bool {
        self.command.as_deref().is_some_and(|text| !text.trim().is_empty())
            || self.output.as_deref().is_some_and(|text| !text.trim().is_empty())
            || self.exit_code.is_some()
            || self.subagent.as_ref().is_some_and(|s| s.brief.as_deref().is_some_and(|b| !b.trim().is_empty()))
    }

    pub fn is_empty(&self) -> bool {
        self.id.is_empty()
            && self.status == StepStatus::Done
            && self.kind.is_none()
            && self.computer.is_none()
            && !self.is_expandable()
            && self.file.is_none()
            && self.subagent.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum Item {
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
    /// Compact inline card linking to a bound `@role` sidecar session in the Right Stage.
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
    /// A role's hook offering to run it, for the person to take with one tap: `why` it is
    /// offered, and what the role would be `ask`ed.
    RoleOffer {
        handle: String,
        label: String,
        event: crate::RoleHookEvent,
        why: String,
        ask: String,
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
    /// Not begun, and so any state added later that this Alton does not know.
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
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Base;

    fn wire(frame: &Frame) -> Value {
        serde_json::to_value(frame).unwrap()
    }

    #[test]
    fn a_request_reads_as_the_protocol_document_shows_it() {
        let call = Call::Send(Saying {
            text: "Fix the test".into(),
            projects: vec![ProjectId("p2".into())],
            ..Saying::default()
        });
        let frame = Frame::Req { id: 7, call };
        let params = json!({ "text": "Fix the test", "projects": ["p2"], "session": null, "about": null });
        let json = json!({ "frame": "req", "id": 7, "method": "sessions.send", "params": params });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn where_a_new_sessions_work_goes_is_carried_in_branching() {
        let from_main = Saying {
            text: "Fix the test".into(),
            branching: Some(Branching::New { from: Base::Trunk }),
            ..Saying::default()
        };
        let params = serde_json::to_value(&from_main).unwrap();
        assert_eq!(params["branching"], json!({ "kind": "new", "from": "trunk" }));
        assert_eq!(serde_json::from_value::<Saying>(params).unwrap(), from_main);
    }

    #[test]
    fn an_answer_is_ok_or_an_error() {
        let ok = Frame::Res { id: 7, answer: Answer::Ok(json!({ "session": "w1" })) };
        assert_eq!(wire(&ok), json!({ "frame": "res", "id": 7, "ok": { "session": "w1" } }));
        let error: Frame =
            serde_json::from_value(json!({ "frame": "res", "id": 8, "error": "no such session" })).unwrap();
        assert_eq!(error, Frame::Res { id: 8, answer: Answer::Error("no such session".into()) });
    }

    #[test]
    fn events_and_items_carry_their_place() {
        let gone = Frame::Event(Event::Gone { seq: Seq(4), id: SessionId("w1".into()) });
        assert_eq!(wire(&gone), json!({ "frame": "event", "kind": "gone", "seq": 4, "id": "w1" }));
        let step = Frame::Item {
            session: SessionId("w1".into()),
            seq: Seq(2),
            at: 0,
            item: Item::Step { text: "Reading".into(), moment: false, detail: None },
        };
        let json = json!({ "frame": "item", "session": "w1", "seq": 2, "item": "step", "text": "Reading" });
        assert_eq!(wire(&step), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), step);
        let attached = Item::Step { text: "Attached notes.txt".into(), moment: true, detail: None };
        let json = json!({ "item": "step", "text": "Attached notes.txt", "moment": true });
        assert_eq!(serde_json::to_value(&attached).unwrap(), json);
        assert_eq!(serde_json::from_value::<Item>(json).unwrap(), attached);
        let detailed = Item::Step {
            text: "Find state.sqlite path usage".into(),
            moment: false,
            detail: Some(StepDetail {
                id: "call_1".into(),
                status: StepStatus::Done,
                kind: Some(StepKind::Search),
                computer: Some("ROCKYPC".into()),
                command: Some("rg -n state.sqlite src".into()),
                cwd: Some("~/Alton".into()),
                output: Some("src/main.rs:1:state.sqlite".into()),
                cut: false,
                exit_code: Some(0),
                file: Some(StepFile { path: "src/main.rs".into(), lines: Some((10, 20)) }),
                subagent: None,
            }),
        };
        let detailed_json = serde_json::to_value(&detailed).unwrap();
        assert_eq!(serde_json::from_value::<Item>(detailed_json).unwrap(), detailed);
        let unknown_kind = json!({
            "item": "step",
            "text": "Future step",
            "detail": { "kind": "future_kind" }
        });
        let Item::Step { detail: Some(parsed), .. } = serde_json::from_value::<Item>(unknown_kind).unwrap() else {
            panic!("step with detail")
        };
        assert_eq!(parsed.kind, Some(StepKind::Other));
        let sub_step = Item::Step {
            text: "Subagent \u{00b7} Settings Auditor".into(),
            moment: false,
            detail: Some(StepDetail {
                id: "sub_1".into(),
                status: StepStatus::Running,
                subagent: Some(Box::new(StepSubagent {
                    role: "Settings Auditor".into(),
                    kind: Some("research".into()),
                    brief: Some("Audit settings.".into()),
                    activity: Some("Reading plugins.rs".into()),
                    agent_id: Some("conv-1".into()),
                    ..StepSubagent::default()
                })),
                ..StepDetail::default()
            }),
        };
        let sub_json = serde_json::to_value(&sub_step).unwrap();
        assert_eq!(serde_json::from_value::<Item>(sub_json).unwrap(), sub_step);
        let timed = json!({ "frame": "item", "session": "w1", "seq": 3, "at": 1700, "item": "step", "text": "Run" });
        let Frame::Item { at, .. } = serde_json::from_value::<Frame>(timed).unwrap() else { panic!("an item") };
        assert_eq!(at, 1700);
    }

    #[test]
    fn the_sessions_a_message_points_at_name_the_computer_only_of_those_elsewhere() {
        let here = Mention { title: "Chart the tides".into(), on: None };
        let there = Mention { title: "Build for Windows".into(), on: Some("The studio PC".into()) };
        let mentions = Item::Mentions { sessions: vec![here, there] };
        let json = json!({ "item": "mentions", "sessions": [
            { "title": "Chart the tides" },
            { "title": "Build for Windows", "on": "The studio PC" },
        ] });
        assert_eq!(serde_json::to_value(&mentions).unwrap(), json);
        assert_eq!(serde_json::from_value::<Item>(json).unwrap(), mentions);
    }

    #[test]
    fn to_dos_go_and_are_kept_as_the_plan_they_were_called_before() {
        let todos = Item::Todos { items: vec![Todo { text: "Run the tests".into(), state: TodoState::Going }] };
        let json = json!({ "item": "plan", "items": [{ "text": "Run the tests", "state": "going" }] });
        assert_eq!(serde_json::to_value(&todos).unwrap(), json);
        assert_eq!(serde_json::from_value::<Item>(json).unwrap(), todos);
    }

    #[test]
    fn a_to_do_skipped_or_failed_goes_as_done_with_how_it_ended_for_apps_that_know_only_done() {
        let todo = |state| Todo { text: "Run the tests".into(), state };
        for (state, ended) in [(TodoState::Skipped, "skipped"), (TodoState::Failed, "failed")] {
            let json = json!({ "text": "Run the tests", "state": "done", "ended": ended });
            assert_eq!(serde_json::to_value(todo(state)).unwrap(), json);
            assert_eq!(serde_json::from_value::<Todo>(json).unwrap(), todo(state));
        }
        let done = json!({ "text": "Run the tests", "state": "done" });
        assert_eq!(serde_json::to_value(todo(TodoState::Done)).unwrap(), done, "a step done carries nothing more");
        let later = json!({ "text": "Run the tests", "state": "done", "ended": "handed_over" });
        assert_eq!(serde_json::from_value::<Todo>(later).unwrap(), todo(TodoState::Done), "an ending added later");
        let unheard = json!({ "text": "Run the tests", "state": "paused" });
        assert_eq!(serde_json::from_value::<Todo>(unheard).unwrap(), todo(TodoState::Waiting), "a state added later");
        let bare = json!({ "text": "Run the tests" });
        assert_eq!(serde_json::from_value::<Todo>(bare).unwrap(), todo(TodoState::Waiting));
    }

    #[test]
    fn an_item_of_a_kind_added_later_is_skipped_not_refused() {
        let later = json!({ "frame": "item", "session": "w1", "seq": 3, "item": "terminal_mark", "at": 12 });
        let Frame::Item { item, .. } = serde_json::from_value::<Frame>(later).unwrap() else { panic!("an item") };
        assert_eq!(item, Item::Unknown);
    }

    #[test]
    fn a_point_names_the_message_it_goes_back_before_and_a_rewind_the_message_it_took_out() {
        let point = Item::Point { of: 4, point: Point { cursor: "before:a1".into(), fork: true, rewind: false } };
        let json = json!({ "item": "point", "of": 4, "cursor": "before:a1", "fork": true });
        assert_eq!(serde_json::to_value(&point).unwrap(), json);
        assert_eq!(serde_json::from_value::<Item>(json).unwrap(), point);
        let rewound = Item::Rewound { to: 4 };
        assert_eq!(serde_json::to_value(&rewound).unwrap(), json!({ "item": "rewound", "to": 4 }));
        let instead = Saying { text: "Use rust".into(), session: Some(SessionId("w1".into())), ..Saying::default() };
        let edit =
            Frame::Req { id: 3, call: Call::Rewind { session: SessionId("w1".into()), to: 4, then: Some(instead) } };
        let json = wire(&edit);
        assert_eq!((&json["method"], &json["params"]["to"]), (&json!("sessions.rewind"), &json!(4)));
        assert_eq!(json["params"]["then"]["text"], "Use rust");
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), edit);
        let fork = json!({ "frame": "req", "id": 4, "method": "sessions.fork", "params": { "session": "w1" } });
        let Frame::Req { call, .. } = serde_json::from_value::<Frame>(fork).unwrap() else { panic!("a request") };
        assert_eq!(call, Call::Fork { session: SessionId("w1".into()), before: None });
    }

    #[test]
    fn compact_call_and_compacted_item_round_trip() {
        let call = Frame::Req {
            id: 9,
            call: Call::Compact {
                session: SessionId("w1".into()),
                instructions: Some("keep auth diff".into()),
                mode: crate::CompactMode::FreshHandoff,
            },
        };
        let encoded = wire(&call);
        assert_eq!(encoded["method"], "sessions.compact");
        assert_eq!(encoded["params"]["mode"], "fresh_handoff");
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), call);

        let minimal = json!({ "frame": "req", "id": 10, "method": "sessions.compact", "params": { "session": "w1" } });
        let Frame::Req { call: parsed, .. } = serde_json::from_value::<Frame>(minimal).unwrap() else {
            panic!("a request");
        };
        assert_eq!(
            parsed,
            Call::Compact { session: SessionId("w1".into()), instructions: None, mode: crate::CompactMode::Auto }
        );

        let compacted = Item::Compacted {
            id: "c1".into(),
            status: crate::CompactionStatus::Completed,
            trigger: crate::CompactionTrigger::Manual,
            before_tokens: Some(168_000),
            after_tokens: Some(31_000),
            summary: "Kept auth state.".into(),
            error: None,
        };
        let encoded_item = serde_json::to_value(&compacted).unwrap();
        assert_eq!(encoded_item["item"], "compacted");
        assert_eq!(encoded_item["status"], "completed");
        assert_eq!(encoded_item["trigger"], "manual");
        assert_eq!(serde_json::from_value::<Item>(encoded_item).unwrap(), compacted);
    }

    #[test]
    fn one_quote_goes_as_words_as_it_always_did_and_several_as_a_list() {
        let quoted = |about: &[&str]| {
            let said = Saying {
                text: "Why?".into(),
                about: about.iter().map(|&words| words.into()).collect(),
                ..Saying::default()
            };
            serde_json::to_value(&said).unwrap()["about"].clone()
        };
        assert_eq!(quoted(&[]), Value::Null);
        assert_eq!(quoted(&["at 02:14"]), json!("at 02:14"));
        assert_eq!(quoted(&["at 02:14", "1.9 s"]), json!(["at 02:14", "1.9 s"]));
        let read =
            |about: Value| serde_json::from_value::<Saying>(json!({ "text": "Why?", "about": about })).unwrap().about;
        assert_eq!(read(json!("at 02:14")), [Quote::from("at 02:14")]);
        assert_eq!(read(json!(["at 02:14", "1.9 s"])), [Quote::from("at 02:14"), Quote::from("1.9 s")]);
        assert!(read(Value::Null).is_empty());
        let older = serde_json::from_value::<Item>(json!({ "item": "said", "text": "Why?" })).unwrap();
        assert_eq!(
            older,
            Item::Said { delivery: None, text: "Why?".into(), about: Vec::new(), from: None, files: Vec::new() }
        );
    }

    #[test]
    fn a_quoted_picture_is_words_that_show_it() {
        let quote = Quote::picture("tide [1].png", "alton:shown/tide%20(1).png");
        assert_eq!(quote.words, "![tide 1.png](<alton:shown/tide%20(1).png>)");
        assert_eq!(quote.quoted_picture(), Some(("tide 1.png", "alton:shown/tide%20(1).png")));
        assert_eq!(Quote::from("![x](http://h/x.png)").quoted_picture(), Some(("x", "http://h/x.png")));
        assert_eq!(Quote::from("see ![x](x.png)").quoted_picture(), None);
        assert_eq!(Quote::from("at 02:14").quoted_picture(), None);
        let replied = Quote { reply: "Why red?".into(), ..quote.clone() };
        let moved = replied.picture_at(|_| Some("/tmp/tide.png".into()));
        assert_eq!(moved.quoted_picture(), Some(("tide 1.png", "/tmp/tide.png")));
        assert_eq!(moved.reply, "Why red?");
        assert_eq!(Quote::from("at 02:14").picture_at(|_| Some("/x".into())), Quote::from("at 02:14"));
    }

    #[test]
    fn a_quoted_role_reply_round_trips_as_plain_quote_words() {
        let quote = Quote::role("@reviewer", "  1. Race in hook\n2. Missing check  ");
        assert_eq!(quote.words, "From @reviewer:\n1. Race in hook\n2. Missing check");
        assert_eq!(quote.quoted_role(), Some(("reviewer", "1. Race in hook\n2. Missing check")));
        let wire = serde_json::to_value(&quote).unwrap();
        assert_eq!(wire, json!("From @reviewer:\n1. Race in hook\n2. Missing check"));
        assert_eq!(serde_json::from_value::<Quote>(wire).unwrap(), quote);
        assert_eq!(Quote::from("at 02:14").quoted_role(), None);
        assert_eq!(Quote::from("From @bad handle:\nhi").quoted_role(), None);
        assert_eq!(Quote::from("From @reviewer:\n   ").quoted_role(), None);
    }

    #[test]
    fn a_quote_with_a_reply_goes_with_its_reply_beside_plain_words() {
        let replied = Quote { words: "at 02:14".into(), reply: "Why so late?".into() };
        let about = vec![replied.clone(), Quote::from("1.9 s")];
        let said = Saying { text: String::new(), about: about.clone(), ..Saying::default() };
        let json = serde_json::to_value(&said).unwrap();
        assert_eq!(json["about"], json!([{ "words": "at 02:14", "reply": "Why so late?" }, "1.9 s"]));
        assert_eq!(serde_json::from_value::<Saying>(json).unwrap().about, about);
        let one = Saying { about: vec![replied.clone()], ..said };
        let json = serde_json::to_value(&one).unwrap();
        assert_eq!(json["about"], json!({ "words": "at 02:14", "reply": "Why so late?" }));
        assert_eq!(serde_json::from_value::<Saying>(json).unwrap().about, [replied]);
    }

    #[test]
    fn asking_for_a_permission_names_it() {
        let frame = Frame::Req { id: 9, call: Call::Allow { permission: "screen".into() } };
        let json =
            json!({ "frame": "req", "id": 9, "method": "permissions.ask", "params": { "permission": "screen" } });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn a_hello_is_a_frame_like_any_other() {
        let hello = Frame::Hello(Hello::ours("0.1.0"));
        assert_eq!(wire(&hello)["frame"], "hello");
        assert_eq!(serde_json::from_value::<Frame>(wire(&hello)).unwrap(), hello);
    }

    #[test]
    fn settings_the_host_sends_unasked_are_the_settings_beside_the_frame() {
        let settings = HostSettings { name: "The studio Mac".into(), agent: "auto".into(), ..HostSettings::default() };
        let frame = Frame::Settings(Box::new(settings));
        let json = wire(&frame);
        assert_eq!(
            (&json["frame"], &json["name"], &json["agent"]),
            (&json!("settings"), &json!("The studio Mac"), &json!("auto"))
        );
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn where_a_host_is_now_is_a_frame_of_its_own() {
        let frame = Frame::Reach { reach: vec!["192.168.1.20:4433".into(), "100.77.132.90:4433".into()] };
        let json = json!({ "frame": "reach", "reach": ["192.168.1.20:4433", "100.77.132.90:4433"] });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn what_a_session_is_busy_with_is_a_frame_and_none_leaves_the_words_out() {
        let session = SessionId("w1".into());
        let drawing = Frame::Busy { session: session.clone(), text: Some("Drawing\u{2026}".into()) };
        let json = json!({ "frame": "busy", "session": "w1", "text": "Drawing\u{2026}" });
        assert_eq!(wire(&drawing), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), drawing);
        let done = Frame::Busy { session, text: None };
        let json = json!({ "frame": "busy", "session": "w1" });
        assert_eq!(wire(&done), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), done);
    }

    #[test]
    fn remote_job_calls_round_trip_with_git_bundle_and_shell_selection() {
        let start = Frame::Req {
            id: 42,
            call: Call::StartJob {
                command: "scripts/build-macos.sh release".into(),
                folder: Some("/Users/me/Code/Alton".into()),
                shell: JobShell::Sh,
                sync: JobSync::GitBundle {
                    bundle_id: "0123456789abcdef".into(),
                    bundle_name: "repo.bundle".into(),
                    patch_id: None,
                    patch_name: None,
                    head: "deadbeef".into(),
                },
                env: BTreeMap::from([("CI".into(), "1".into())]),
                artifacts: vec!["build/*.dmg".into()],
                timeout_secs: 1800,
            },
        };
        let encoded = wire(&start);
        assert_eq!(encoded["method"], "jobs.start");
        assert_eq!(encoded["params"]["shell"], "sh");
        assert_eq!(encoded["params"]["sync"]["kind"], "git_bundle");
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), start);

        let run = Frame::Req {
            id: 43,
            call: Call::RunOnComputer {
                session: SessionId("w1".into()),
                computer: "MacBook Pro".into(),
                command: "scripts/build-macos.sh release".into(),
                summary: Some("Build macOS release".into()),
                folder: None,
                shell: JobShell::Default,
                sync: true,
                artifacts: vec!["build/*.dmg".into()],
                timeout_secs: 1800,
                wait: 50,
            },
        };
        let encoded = wire(&run);
        assert_eq!(encoded["method"], "errands.run");
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), run);

        let files = Frame::Req { id: 44, call: Call::JobFiles { job: JobId("j1".into()) } };
        let encoded = wire(&files);
        assert_eq!(encoded["method"], "jobs.files");
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), files);

        let list_jobs = Frame::Req { id: 45, call: Call::ListJobs {} };
        let encoded = wire(&list_jobs);
        assert_eq!(encoded["method"], "jobs.list");
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), list_jobs);

        let legacy_survey = json!({ "frame": "req", "id": 46, "method": "errands.computers", "params": {} });
        assert_eq!(
            serde_json::from_value::<Frame>(legacy_survey).unwrap(),
            Frame::Req { id: 46, call: Call::Survey { computer: None } }
        );
        let targeted_survey = Frame::Req { id: 47, call: Call::Survey { computer: Some("Studio PC".into()) } };
        let encoded = wire(&targeted_survey);
        assert_eq!(encoded["method"], "errands.computers");
        assert_eq!(encoded["params"]["computer"], "Studio PC");
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), targeted_survey);
    }

    #[test]
    fn asking_frame_defaults_at_computer_and_omits_when_false() {
        let legacy = json!({ "frame": "asking", "asking": true });
        assert_eq!(
            serde_json::from_value::<Frame>(legacy.clone()).unwrap(),
            Frame::Asking { asking: true, at_computer: false }
        );
        assert_eq!(wire(&Frame::Asking { asking: true, at_computer: false }), legacy);
        let at_computer = Frame::Asking { asking: true, at_computer: true };
        let encoded = wire(&at_computer);
        assert_eq!(encoded, json!({ "frame": "asking", "asking": true, "at_computer": true }));
        assert_eq!(serde_json::from_value::<Frame>(encoded).unwrap(), at_computer);
    }
}
