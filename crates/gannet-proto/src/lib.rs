mod base64;
mod canvas;
mod control;
mod errand;
mod files;
mod frame;
mod git;
mod hello;
mod id;
mod job;
mod permission;
mod screen;
mod session;
mod settings;
mod simulator;
mod terminal;

pub use base64::Bytes;
pub use canvas::{
    CANVAS_PRODUCER_AGENT, Canvas, CanvasEvent, CanvasFocus, CanvasPatch, CanvasScope, MAX_CANVAS_HTML,
    MAX_CANVAS_STATE, merge_json_state, valid_canvas_slug,
};
pub use control::{
    Answer, Asker, Brought, Call, Delivery, Frame, InvokeRole, Item, Mention, Point, Quote, Saying, Todo, TodoState,
};
pub use errand::{Computer, Described, DescribedAgent, Errand, ErrandState, THIS_COMPUTER};
pub use files::{
    FolderEntry, FolderListing, Found, FoundFile, HandedFile, ShownFile, change_pictures, shows_kept_pictures,
};
pub use frame::{FrameError, MAX_FRAME, Reader, encode};
pub use git::{
    Base, BranchLeft, Branches, Branching, CheckItem, CheckRollup, GitHubApproval, GitHubComment, GitHubDetail,
    GitHubKind, GitHubLink, GitHubList, IssueDetail, IssueSummary, KnownBranch, MergeMethod, Mergeability, OpenPull,
    PrOffer, PrWatchState, PullDetail, PullFile, PullSummary, ReviewDecision, ReviewThread, ReviewVerdict,
};
pub use hello::{Hello, agree};
pub use id::{DeviceId, HostId, ProjectId, Seq, SessionId};
pub use job::{JobId, JobShell, JobState, JobStatus, JobSync, RemoteJob};
pub use permission::{Permission, Permissions};
pub use screen::{Area, Display, HostActivity, Key, Picture, Prompt};
pub use session::notice;
pub use session::{
    Changes, Choice, ChoiceKind, Chosen, Ci, CiState, Claim, Device, ErrandOffer, Event, FileChangeKind, Handed, Held,
    Numeric, Opener, Patched, PatchedFile, PatchedProject, PatchedTurn, Paused, Project, PullRequest, Question,
    QuestionAnswer, Request, RequestDetail, SessionRole, SessionState, SessionSummary, Task, TaskState,
};
pub use settings::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOffer, AgentOption, AgentQuota, Bringing, Fetched, HostSettings,
    Instruction, KeepAwake, KeptBy, KeptFolder, OptionChoice, QuotaCredits, QuotaWindow, ResetTicket, ResetTickets,
    RoleAccess, RoleAgentChoice, RoleConfigAction, RoleConfigProposal, RoleContextMode, RoleHook, RoleHookEvent,
    RoleHookMode, RoleOffer, RoleSpec, RoleSyncEntry, SharedConfig, SignIn, SyncedPiece, SyncedText,
    active_option_name, built_in_role_templates, default_model_name, is_effort_option, is_model_option,
    match_option_choice, optional_role_templates, valid_role_handle,
};
pub use simulator::{Simulator, SimulatorButton, SimulatorId, SimulatorPicture, Spot, System, Touch};

pub use terminal::{Cells, Ran, Shell, TerminalId};

pub const PROTOCOL: &str = "gannet/2";
