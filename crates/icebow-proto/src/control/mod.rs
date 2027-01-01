mod card;
mod catalog;
pub mod checks;
mod frame;
mod git_act;
mod items;
mod schedule_act;
mod search;

pub use card::{
    PluginCardBlock, PluginCardColumn, PluginCardListItem, PluginCardOption, card_payload, check_card_action,
    parse_card_blocks, submitting_action,
};

pub use catalog::{
    AppAct, ICEBOW, SETTINGS, SETTINGS_REQUEST, Setting, SettingChange, SettingGuard, SettingKind, SettingNow,
    SettingPlace, setting,
};
pub use frame::Frame;
pub use git_act::{Checkout, GitAct, LooseFile};
pub use items::{
    Brought, ConsultSidecar, Delivery, Item, MAX_SUBAGENT_STEPS, Mention, MissedMirror, Point, Quote,
    STEP_PROMPT_INLINE_CHARS, Saying, SidecarMirror, StepDetail, StepFile, StepKind, StepPrompt, StepPromptAnswer,
    StepStatus, StepSubagent, StepTool, SubagentStep, Todo, TodoState,
};
use items::{default_canvas_producer, is_false};
pub use schedule_act::{ScheduleAct, ScheduleWords};
pub use search::{PastLook, PastSeek, SessionMatch};

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    device::{Area, Key, KeyModifiers, MouseButton, PointerPhase, SimulatorId, Touch, WebDoor},
    errand::{JobId, JobShell, JobSync},
    git::{
        Branching, ForgeAuthor, ForgeKind, ForgeQuery, GitHubApproval, GitHubKind, GitHubLink, MergeMethod,
        ReviewVerdict,
    },
    id::{DeviceId, HostId, ProjectId, Seq, SessionId},
    plugin::PluginProposal,
    rex::{RexAddMode, RexSplitDirection, RexSplitSide},
    session::moving::{MoveAct, MoveInAct},
    settings::Chosen,
    stage::{
        canvas::{CanvasDisplay, CanvasFocus, CanvasPatch},
        preview::PreviewCommand,
    },
    terminal::{Cells, TerminalId},
    wire::Bytes,
};

/// Which push notification service reaches a mobile device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    #[default]
    Apns,
    Fcm,
}

impl PushKind {
    pub fn is_apns(&self) -> bool {
        matches!(self, Self::Apns)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Apns => "apns",
            Self::Fcm => "fcm",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "fcm" => Self::Fcm,
            _ => Self::Apns,
        }
    }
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
    #[serde(rename = "sessions.unwatch")]
    Unwatch { session: SessionId },
    #[serde(rename = "sessions.send")]
    Send(Saying),
    /// Invokes a `@provider` sidecar bound to an existing session, or starts a new draft session
    /// with the sidecar active when `session` is `None`.
    #[serde(rename = "sessions.consult")]
    Consult(ConsultSidecar),
    /// Unbinds and archives the active sidecar for `(session, agent)` so the next invocation starts fresh.
    #[serde(rename = "sessions.resetSidecar")]
    ResetSidecar { session: SessionId, agent: String },
    /// Updates an active sidecar session's permission level in place without resetting its
    /// conversation history, optionally steering or continuing it so it retries blocked actions.
    #[serde(rename = "sessions.setSidecarAccess")]
    SetSidecarAccess {
        session: SessionId,
        access: crate::SidecarAccess,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        retry: bool,
    },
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
        /// When set, reads that sidecar child session directly on this host (used by peer daemons
        /// proxying `read_sidecar` / `list_sidecars` for a cross-host sidecar).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child: Option<SessionId>,
    },
    /// Reads the latest output (and optional history) of the parent Main session for a bound sidecar.
    #[serde(rename = "sessions.readMain")]
    ReadMain {
        session: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_history: bool,
        /// When true, `session` is the Main parent session ID directly on this host (used when a
        /// cross-host sidecar calls `read_main` over `icebow/2`).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        direct: bool,
        /// Remote sidecar child session ID calling `read_main` (when `direct` is true), so the
        /// parent host can advance that remote binding's `parent_seen_seq` watermark.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_child: Option<SessionId>,
        /// `@handle` of that remote sidecar, so Main's history marks quotes of its own replies
        /// as "[Quoted your earlier reply]" (Send to Main quotes by handle, not agent ID).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_handle: Option<String>,
    },
    /// Reads the live workspace diff (branch commits + uncommitted + untracked files) of the
    /// parent Main session for a bound sidecar.
    #[serde(rename = "sessions.readMainDiff")]
    ReadMainDiff {
        session: SessionId,
        /// Optional relative file path to return the full unified diff for one file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        /// Optional project index (0-based) for multi-repo sessions.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<u32>,
        /// Optional specific turn number (omit for cumulative live session diff).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
        /// When true, `session` is the Main parent session ID directly on this host.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        direct: bool,
    },
    /// Reads a file from the parent Main session's live workspace or artifacts for a bound sidecar.
    #[serde(rename = "sessions.readMainFile")]
    ReadMainFile {
        session: SessionId,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_line: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_line: Option<u32>,
        /// When true, `session` is the Main parent session ID directly on this host.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        direct: bool,
    },
    /// Lists files in a directory or searches file paths inside the parent Main session's live
    /// workspace for a bound sidecar.
    #[serde(rename = "sessions.browseMainFiles")]
    BrowseMainFiles {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        /// When true, `session` is the Main parent session ID directly on this host.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        direct: bool,
    },
    /// Probes a paired peer for known git commit SHAs of matching local repos (and any existing
    /// mirror worktree) so the parent host can build minimal incremental git bundles.
    #[serde(rename = "sessions.sidecarMirrorBase")]
    SidecarMirrorBase {
        parent: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        child: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        repos: Vec<String>,
        /// The `SidecarMirror::name` each of `repos` is sent under, in the same order. Older hosts
        /// leave it empty, and no existing mirror is reported to them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        names: Vec<String>,
    },
    /// Merges portable cross-device config (instructions) into this host using LWW timestamps.
    #[serde(rename = "config.sync")]
    SyncConfig { config: crate::SharedConfig },
    #[serde(rename = "sessions.option")]
    Prefer { session: SessionId, option: String, value: String },
    /// Goes on with another of the host's agents in a session: it is told what came before. When
    /// `resume` is true, immediately starts a turn on the new agent to continue where the previous
    /// agent stopped.
    #[serde(rename = "sessions.agent")]
    SwitchAgent {
        session: SessionId,
        agent: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        resume: bool,
        /// Stops the turn the session is in, if any, for the new agent to go on with at once.
        /// Without it, and on older hosts, a session that is working keeps its agent.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupt: bool,
        /// What the new agent is set to before it begins, such as its model.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chosen: Vec<Chosen>,
    },
    #[serde(rename = "sessions.withdraw")]
    Withdraw { session: SessionId, held: String },
    #[serde(rename = "sessions.release")]
    Release { session: SessionId },
    #[serde(rename = "results.attached")]
    Attached { session: SessionId },
    #[serde(rename = "sessions.describe")]
    Describe { session: SessionId },
    /// Gives the host a file a part at a time, for a page in a browser: it has no way to
    /// the address that `files.take` gives.
    #[serde(rename = "files.put")]
    Attach {
        #[serde(default)]
        id: Option<String>,
        name: String,
        at: u64,
        data: Bytes,
    },
    /// Asks for an address that takes the file `name`, of `bytes` bytes, as one stream. Answered with
    /// [`FileTaking`](crate::FileTaking).
    #[serde(rename = "files.take")]
    TakeFile { name: String, bytes: u64 },
    #[serde(rename = "sessions.settle")]
    Settle { session: SessionId },
    /// Settles a helper session started by another session when its parent settles, only if it is
    /// resting with no running background tasks, no pending offers, and no human-authored turns.
    #[serde(rename = "sessions.settleHelper")]
    SettleHelper { session: SessionId },
    #[serde(rename = "sessions.archive")]
    Archive { session: SessionId, archived: bool },
    /// Permanently deletes archived sessions on this host. When `sessions` is non-empty, only
    /// those archived session IDs are eligible; when empty, all archived sessions are eligible.
    #[serde(rename = "sessions.clearArchived")]
    ClearArchived {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sessions: Vec<SessionId>,
    },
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
        /// Skip GitHub in an all-projects request when the client knows it is signed out.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        exclude_github: bool,
        /// None lists items across the host's supported repositories.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project: Option<ProjectId>,
        kind: GitHubKind,
        #[serde(default)]
        state: String,
        #[serde(default)]
        query: String,
        /// None lists everyone's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author: Option<ForgeAuthor>,
    },
    #[serde(rename = "github.detail")]
    GitHubDetail { project: ProjectId, kind: GitHubKind, number: u64 },
    /// Reads the code hosts connected here for an agent, whether or not `session` has a checkout.
    #[serde(rename = "forge.query")]
    ForgeQuery { session: SessionId, query: ForgeQuery },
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
        /// The title of the commit it makes; the code host's own when empty.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        #[serde(default)]
        session: Option<SessionId>,
    },
    /// Merges a pull request linked to `session` once its checks pass, only while its head is
    /// still `expected_head_sha`.
    #[serde(rename = "github.autoMerge")]
    GitHubAutoMerge {
        project: ProjectId,
        session: SessionId,
        number: u64,
        expected_head_sha: String,
        #[serde(default)]
        method: MergeMethod,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
    },
    #[serde(rename = "github.cancelAutoMerge")]
    GitHubCancelAutoMerge { session: SessionId, number: u64 },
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
    /// Client-facing cached repository listing across connected code hosts.
    #[serde(rename = "forge.repos")]
    ForgeRepos {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        host: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        query: String,
        #[serde(default, skip_serializing_if = "is_false")]
        refresh: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        search_remote: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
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
    /// Reads all of a text file of `session`'s own folders to edit it: one shown with `can_edit`.
    /// Answers with a `FileDraft`.
    #[serde(rename = "results.editFile")]
    EditFile { session: SessionId, path: String },
    /// Writes `text` over a file that was read to be edited at `version`. Answers with a
    /// `FileWritten`.
    #[serde(rename = "results.writeFile")]
    WriteFile { session: SessionId, path: String, text: String, version: String },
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
    /// Retries initial repository fetch / worktree preparation for a stopped session whose
    /// preparation failed or was interrupted by a host restart.
    #[serde(rename = "sessions.retryPrepare")]
    RetryPrepare { session: SessionId },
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
        /// Puts back the files the turns taken out changed, too, on a host with
        /// [`Feature::RewindFiles`](crate::Feature::RewindFiles).
        #[serde(default, skip_serializing_if = "is_false")]
        files: bool,
    },
    /// Asks how the repositories a session works in stand, which `checkouts` answers.
    #[serde(rename = "git.status")]
    GitStatus { session: SessionId },
    /// Does something to the session's folder `at` for the person, and answers as `git.status` does.
    #[serde(rename = "git.act")]
    GitAct {
        session: SessionId,
        at: u32,
        #[serde(flatten)]
        act: GitAct,
    },
    /// Moves a session to another of the person's computers, or looks at what that would take.
    #[serde(rename = "sessions.move")]
    Move {
        session: SessionId,
        #[serde(flatten)]
        act: MoveAct,
    },
    /// Asked by the computer a session moves here from.
    #[serde(rename = "sessions.moveIn")]
    MoveIn {
        session: SessionId,
        #[serde(flatten)]
        act: MoveInAct,
    },
    #[serde(rename = "projects.add")]
    AddProject { path: String },
    #[serde(rename = "projects.remove")]
    RemoveProject { project: ProjectId },
    /// Reports disk usage, linked worktrees, uncommitted changes, stashes, and unpushed commits
    /// for a host-managed repository clone.
    #[serde(rename = "projects.managedStatus")]
    ManagedProjectStatus { project: ProjectId },
    /// Safely removes a host-managed repository clone from disk and the project list. Refuses
    /// while active sessions run, and refuses unsaved work unless `force` is true.
    #[serde(rename = "projects.removeManaged")]
    RemoveManagedProject {
        project: ProjectId,
        #[serde(default, skip_serializing_if = "is_false")]
        force: bool,
    },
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
    /// Opens Icebow in browsers, or closes it there. Answered with the settings.
    #[serde(rename = "web.set")]
    SetWeb { web: Option<WebDoor> },
    /// Asks for the address that lets one browser in, once and within minutes: answered as `web`.
    #[serde(rename = "web.open")]
    OpenWeb {},
    /// Keeps work to begin at its times: new where it has no id. Answered with the settings, as the
    /// next two are.
    #[serde(rename = "schedules.save")]
    SaveSchedule { schedule: crate::Schedule },
    #[serde(rename = "schedules.remove")]
    RemoveSchedule { id: String },
    /// Begins it now, once more than its times say.
    #[serde(rename = "schedules.begin")]
    BeginSchedule { id: String },
    /// Evaluates a schedule's pre-flight gate once without starting a session.
    #[serde(rename = "schedules.testGate")]
    TestScheduleGate {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        projects: Vec<ProjectId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branching: Option<Branching>,
        gate: crate::Gate,
    },
    /// Returns recent historical runs for one schedule (`runs`).
    #[serde(rename = "schedules.runs")]
    ScheduleRuns {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u16>,
    },
    /// Records whether the active scheduled run for `session` found anything needing attention.
    #[serde(rename = "schedules.reportOutcome")]
    ReportScheduleOutcome {
        session: SessionId,
        quiet: bool,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        summary: String,
    },
    /// What is scheduled on `computer`, in words for an agent: all of it, or the one of `id` in full.
    #[serde(rename = "schedules.list")]
    ListSchedules {
        #[serde(default)]
        computer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    /// Does something to a schedule on `computer` for the agent of `session`, once the person, asked
    /// for up to `wait` seconds, allows it.
    #[serde(rename = "schedules.act")]
    ActOnSchedule {
        session: SessionId,
        #[serde(default)]
        computer: String,
        act: ScheduleAct,
        #[serde(default)]
        wait: u64,
    },
    /// The settings that have to do with `about`, or all of them in brief, in words for the agent of
    /// `session`: those of `computer`, and of the app the person uses or the one on `device`.
    #[serde(rename = "settings.read")]
    ReadSettings {
        session: SessionId,
        #[serde(default)]
        computer: String,
        #[serde(default)]
        device: String,
        #[serde(default)]
        about: String,
    },
    /// Changes settings for the agent of `session`: at once where they are the agent's to change,
    /// else once the person, asked for up to `wait` seconds, allows it.
    #[serde(rename = "settings.change")]
    ChangeSettings {
        session: SessionId,
        #[serde(default)]
        computer: String,
        #[serde(default)]
        device: String,
        changes: Vec<SettingChange>,
        #[serde(default)]
        why: String,
        #[serde(default)]
        wait: u64,
    },
    /// Says that this is an app, which answers a `Frame::App`.
    #[serde(rename = "app.opened")]
    AppOpened {},
    #[serde(rename = "app.answer")]
    AppAnswer {
        request: String,
        #[serde(default)]
        settings: Vec<SettingNow>,
        /// Why it did not do what was asked.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        error: String,
    },
    /// How far the app has come with a `Frame::PluginAudio`.
    #[serde(rename = "app.audio")]
    AudioHeard {
        play: String,
        state: crate::AudioState,
        /// Why it failed.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        error: String,
    },
    /// Has `recognizer` of `plugin` turn into text what this app sends as `Call::SpeechSound`, in
    /// place of any dictation of its own that is still going on. All that comes of it, also that it
    /// cannot begin, is told as `Frame::Speech`.
    #[serde(rename = "speech.start")]
    StartSpeech {
        /// What the app calls it.
        dictation: String,
        plugin: String,
        recognizer: String,
        /// The language of the app, such as `zh-Hans`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        language: String,
    },
    /// The next piece of the sound of `dictation` (see `SPEECH_RATE`).
    #[serde(rename = "speech.sound")]
    SpeechSound { dictation: String, data: Bytes },
    /// The person is done: the recognizer has heard all of `dictation`.
    #[serde(rename = "speech.finish")]
    FinishSpeech { dictation: String },
    /// Nothing more is wanted of `dictation`.
    #[serde(rename = "speech.cancel")]
    CancelSpeech { dictation: String },
    #[serde(rename = "devices.remove")]
    RemoveDevice { device: DeviceId },
    #[serde(rename = "devices.name")]
    NameDevice { device: DeviceId, name: String },
    #[serde(rename = "devices.trust")]
    Trust { device: DeviceId, name: String },
    /// The push token Apple's APNs (in hex) or Google's FCM (registration token string) reaches
    /// this device by, and for APNs whether it is one of Apple's sandbox for a development build:
    /// the host pushes its sessions' news to it. With them the key, in hex, the host seals what
    /// its notices say with, which only this device opens: without one, they say only that a
    /// session has news. It answers whether this host pushes.
    #[serde(rename = "devices.push")]
    Push {
        token: String,
        #[serde(default)]
        sandbox: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<String>,
        #[serde(default, skip_serializing_if = "PushKind::is_apns")]
        kind: PushKind,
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
    /// Asks the person to unlock the host's computer for the agent of `session`, and waits up to
    /// `wait` seconds until they have.
    #[serde(rename = "screen.need_unlocked")]
    NeedUnlocked {
        session: SessionId,
        #[serde(default)]
        why: String,
        #[serde(default)]
        wait: u64,
    },
    #[serde(rename = "tasks.output")]
    TaskOutput { session: SessionId, task: String },
    #[serde(rename = "tasks.stop")]
    StopTask { session: SessionId, task: String },
    /// Starts or stops a host-managed background watch (a GitHub Actions workflow run, a process that
    /// already runs, or a workspace command it starts) that surfaces in the session's Background Tasks
    /// and automatically wakes the session when it finishes.
    #[serde(rename = "tasks.watch")]
    WatchBackground {
        session: SessionId,
        #[serde(default)]
        name: String,
        #[serde(default)]
        kind: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<u64>,
        /// The process to watch, which already runs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<u64>,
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
    /// Lists Cloudflare accounts accessible to the host's connected Cloudflare credential.
    #[serde(rename = "canvas.shareAccounts")]
    CanvasShareAccounts {},
    /// Publishes a standalone snapshot of a Canvas to the host's connected Cloudflare account.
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
        /// Target Cloudflare account ID (required when the connected credential can access more
        /// than one Cloudflare account).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        account_id: Option<String>,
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
    /// Replaces a plugin's webhook inbox keys and tokens, deleting the old inbox immediately.
    #[serde(rename = "plugins.replaceWebhook")]
    ReplacePluginWebhook { plugin: String },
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
    #[serde(rename = "plugins.setToolAutoAllow")]
    SetPluginToolAutoAllow { plugin: String, tool: String, auto_allow: bool },
    /// Turns notices from an installed plugin on or off on the host.
    #[serde(rename = "plugins.setNotices")]
    SetPluginNotices { plugin: String, enabled: bool },
    #[serde(rename = "plugins.setProjectConfig")]
    SetPluginProjectConfig {
        plugin: String,
        project: String,
        #[serde(default)]
        values: std::collections::BTreeMap<String, Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        canvas: Option<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        call_id: String,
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
    /// Runs a plugin action declared under `actions` on one reply, selection, file, diff, or pull request.
    #[serde(rename = "plugins.action")]
    PluginAction { plugin: String, action: String, item: crate::PluginActionItem },
    /// Runs a plugin `/spell` command before sending so a `"gives": "draft"` command fills the message box.
    #[serde(rename = "plugins.command")]
    PluginCommand {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
        command: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        args: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<SessionId>,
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
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        webhook_inboxes: Vec<String>,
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
    /// Asks where words were said in this host's sessions, which `matches` answers.
    #[serde(rename = "sessions.search")]
    SearchSessions { query: String },
    /// Looks back at this host's earlier sessions for the agent of `session`, told in words. Only an
    /// agent on this computer asks it.
    #[serde(rename = "sessions.past")]
    PastSessions { session: SessionId, look: PastLook },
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
    Join {
        host: HostId,
        reach: Vec<String>,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        screen: Option<DeviceId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof_ts_ms: Option<u64>,
    },
    #[serde(rename = "results.files")]
    Files { session: SessionId },
    #[serde(rename = "hosts.list")]
    Computers {},
    #[serde(rename = "hosts.introduce")]
    Introduce { host: HostId, device: DeviceId, name: String },
    #[serde(rename = "devices.vouch")]
    Vouch {
        device: DeviceId,
        name: String,
        of: DeviceId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        mobile_only: bool,
    },
    #[serde(rename = "devices.disown")]
    Disown { of: DeviceId },
    #[serde(rename = "hosts.unasked")]
    Unasked { host: HostId, unasked: bool },
    /// Whether leads here move teammates to `host` without asking the person first.
    #[serde(rename = "hosts.movesUnasked")]
    MovesUnasked { host: HostId, unasked: bool },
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
        /// When true (default), the host posts an automatic turn summary to the team board
        /// mentioning the starting session when the child completes a turn.
        #[serde(default = "default_rex_submit", skip_serializing_if = "is_true_flag")]
        report: bool,
        /// The team's task that the new session is to do.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u32>,
        /// How a newly started session relates to the caller (teammate, standalone, or new team).
        #[serde(default, skip_serializing_if = "crate::StartMode::is_default")]
        mode: crate::StartMode,
        /// True when the caller explicitly passed `folders: []` to opt out of inheriting projects.
        #[serde(default, skip_serializing_if = "is_false")]
        no_folders: bool,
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
    /// Gives the password to the system dialog a `PasswordAsk` told of, and to nothing else.
    #[serde(rename = "screen.give_password")]
    GivePassword { window: u64, password: String },
    /// Cancels the system dialog a `PasswordAsk` told of.
    #[serde(rename = "screen.cancel_prompt")]
    CancelPrompt { window: u64 },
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
    /// Answers `simulator_screenshot`: the simulator's whole screen as a PNG, in base64.
    #[serde(rename = "simulators.screenshot")]
    ScreenshotSimulator { simulator: SimulatorId },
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
    /// Adds (or updates) a Rex server reachable over built-in Tailscale, SSH, Unix, or HTTP(S).
    #[serde(rename = "rex.add_host")]
    RexAddHost {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        host: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        /// Optional ordered fallback endpoints tried in sequence if `host` fails.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        endpoints: Vec<String>,
        /// Optional host icon hint (`"computer"`, `"cloud"`, `"rex"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
    },
    /// Updates a configured Rex server's label, icon, and/or ordered endpoints.
    #[serde(rename = "rex.update_host")]
    RexUpdateHost {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoints: Option<Vec<String>>,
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
    /// Moves every pane of the Rex window holding `block` into a split beside an anchor block in
    /// another window of the same session, keeping the arrangement the panes had.
    #[serde(rename = "rex.merge_window")]
    RexMergeWindow {
        host: String,
        session: String,
        block: String,
        anchor_block: String,
        direction: RexSplitDirection,
        side: RexSplitSide,
    },
    /// Moves a Rex block out of its split into a window of its own.
    #[serde(rename = "rex.break_pane")]
    RexBreakPane { host: String, session: String, block: String },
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
    /// Reads the team roster and shared board posts for `session`: the newest, or the first ones after
    /// `since_post`.
    #[serde(rename = "team.read")]
    TeamRead {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_post: Option<u64>,
    },
    /// Posts a message on the team board from the user or a member session (auto-waking `@mentions`).
    #[serde(rename = "board.post")]
    BoardPost {
        session: SessionId,
        body: String,
        /// When true, attributes the post to `"user"` (UI board reply); otherwise derives author from `session`.
        #[serde(default, skip_serializing_if = "is_false")]
        from_user: bool,
        /// Member session ID supplied when a paired peer host proxies a remote member's post.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author_session: Option<SessionId>,
    },
    /// Adds or changes a task of the team, as the person or as a member session, like `BoardPost`.
    #[serde(rename = "board.task")]
    BoardTask {
        session: SessionId,
        edit: crate::TeamTaskEdit,
        #[serde(default, skip_serializing_if = "is_false")]
        from_user: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        author_session: Option<SessionId>,
    },
    /// Promotes an existing solo session into a team lead, immediately activating the team board
    /// and delivering or queuing the lead instructions without dismissing any pending approval.
    #[serde(rename = "team.start")]
    StartTeam { session: SessionId, team: crate::TeamStart },
    /// Peer RPC: wakes/steers a remote team member on this computer with a board update.
    #[serde(rename = "team.deliver_remote")]
    TeamDeliverRemote {
        session: SessionId,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        /// The finished turn this delivers, so a computer whose session already has its result
        /// (it was waiting for it) does not tell it again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<crate::TurnReport>,
    },
    /// Peer RPC: pushes live status/activity/tasks (and optional automatic turn report) from a
    /// remote team member's computer back to `root`'s computer.
    #[serde(rename = "team.remote_sync")]
    TeamRemoteSync {
        root: SessionId,
        member_session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_session: Option<SessionId>,
        /// Monotonic per-host sequence number so stale out-of-order peer updates are ignored.
        #[serde(default, skip_serializing_if = "is_zero")]
        sync_seq: u64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        state: crate::TeamMemberState,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        activity: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tasks: Vec<crate::Task>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_title: Option<String>,
        /// The turn `completed_summary` reports, with how it ended.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completed: Option<crate::TurnReport>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completed_summary: Option<String>,
        /// The member told its parent the result itself, so the report is only logged.
        #[serde(default, skip_serializing_if = "is_false")]
        told: bool,
        #[serde(default = "default_rex_submit", skip_serializing_if = "is_true_flag")]
        report: bool,
        /// When true, the user directly messaged this remote team member, resetting `auto_wakes` on `root`.
        #[serde(default, skip_serializing_if = "is_false")]
        reset_wakes: bool,
    },
    /// Peer RPC: registers a newly started grandchild session with the team's root computer.
    #[serde(rename = "team.register_remote")]
    TeamRegisterRemote {
        root: SessionId,
        member_session: SessionId,
        parent_session: SessionId,
        /// Paired computer `HostId` where `member_session` actually runs (`None` means the calling computer).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        member_host: Option<HostId>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        computer: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        agent_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        agent_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// The team's task it was started for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<u32>,
    },
    /// The agent of `session`, which leads a team, has `member` of it move to `computer`, and hears how
    /// far that got within `wait` seconds.
    #[serde(rename = "team.move_member")]
    MoveMember {
        session: SessionId,
        member: SessionId,
        computer: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "is_false")]
        now: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        left_out: bool,
        #[serde(default, skip_serializing_if = "is_zero")]
        wait: u64,
    },
}

fn is_true_flag(flag: &bool) -> bool {
    *flag
}

fn default_rex_submit() -> bool {
    true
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Ok(Value),
    Error(String),
}

#[cfg(test)]
mod tests;
