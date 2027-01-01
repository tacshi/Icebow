mod control;
mod device;
mod errand;
mod files;
mod git;
mod id;
mod plugin;
mod rex;
mod session;
mod settings;
mod stage;
mod sync;
mod terminal;
mod wire;

pub use control::checks;
pub use control::{
    Answer, Brought, Call, Checkout, ConsultSidecar, Delivery, Frame, GitAct, Item, LooseFile, MAX_SUBAGENT_STEPS,
    Mention, MissedMirror, PastLook, PastSeek, Point, PushKind, Quote, STEP_PROMPT_INLINE_CHARS, Saying, ScheduleAct,
    ScheduleWords, SessionMatch, SidecarMirror, StepDetail, StepFile, StepKind, StepPrompt, StepPromptAnswer,
    StepStatus, StepSubagent, StepTool, SubagentStep, Todo, TodoState,
};
pub use control::{
    AppAct, ICEBOW, SETTINGS, SETTINGS_REQUEST, Setting, SettingChange, SettingGuard, SettingKind, SettingNow,
    SettingPlace, setting,
};
pub use control::{
    PluginCardBlock, PluginCardColumn, PluginCardListItem, PluginCardOption, card_payload, check_card_action,
    parse_card_blocks, submitting_action,
};
pub use device::{
    Area, AudioKind, AudioPace, AudioPlay, AudioState, ClaimedDevice, ClipboardContent, Display, Edge, HostActivity,
    Key, KeyModifiers, MAX_AUDIO_BYTES, MouseButton, PasswordAsk, Permission, PermissionStep, Permissions, Picture,
    PluginAudioCommand, PluginRecognizer, PointerPhase, Prompt, RecognizerState, SPEECH_RATE, Simulator,
    SimulatorButton, SimulatorId, SimulatorPicture, SpeechNews, Spot, System, Touch, WebDoor, claimed_devices,
    format_claim_with_simulators, format_device_claim,
};
pub use errand::{
    Computer, Described, DescribedAgent, DescribedConfig, Errand, ErrandState, GpuUtilization, JobId, JobShell,
    JobState, JobStatus, JobSummary, JobSync, MachineResources, MemoryPressure, RemoteJob, StartMode, THIS_COMPUTER,
};
pub use files::{
    ArtifactFile, BrowseSort, FileDraft, FileEntry, FileListing, FileStatus, FileTaking, FileWritten, FolderEntry,
    FolderListing, Found, FoundFile, HandedFile, ShownFile, change_pictures, shows_kept_pictures,
};
pub use git::{
    AutoMerge, AutoMergeStop, Base, BranchLeft, Branches, Branching, CheckItem, CheckRollup, ForgeAnswer, ForgeAuthor,
    ForgeCapabilities, ForgeCliStatus, ForgeConnectionSummary, ForgeKind, ForgeQuery, ForgeRemote, ForgeRepo,
    ForgeRepos, ForgeReposResponse, GitHubApproval, GitHubComment, GitHubDetail, GitHubKind, GitHubLink, GitHubList,
    IssueDetail, IssueSummary, KnownBranch, MergeMethod, Mergeability, OpenPull, PrOffer, PrWatchState, PullDetail,
    PullFile, PullSummary, ReviewDecision, ReviewThread, ReviewVerdict,
};
pub use id::{
    DeviceId, HostId, ProjectId, SESSION_ID_ALPHABET, SESSION_ID_RANDOM_LEN, Seq, SessionId, is_generated_session_id,
    is_legacy_session_id, is_session_id_char, parse_legacy_session_id, valid_session_id,
};
pub use plugin::ConnectorCredential;
pub use plugin::{
    BuiltInPlugin, ConnectorAccountSummary, ConnectorSecretBundle, ConnectorSecretEntry, ConnectorStatus,
    ForgeSecretEntry, HapticControllerInfo, HapticEvent, HapticEventKind, HapticPlayRequest, HapticStatus,
    HapticTarget, HapticTriggerMode, HapticTriggerRequest, HapticTriggerSide, MAX_ACTION_PATCH_BYTES,
    MAX_ACTION_TEXT_BYTES, MAX_HAPTIC_DURATION_MS, MAX_HAPTIC_EVENTS, MAX_HAPTIC_TIMELINE_MS, MAX_PINNED_DOCK_ITEMS,
    MAX_PLUGIN_ACTIONS, MAX_PLUGIN_BUNDLE_BYTES, MAX_PLUGIN_BUNDLE_FILES, MAX_PLUGIN_CARD_ACTIONS,
    MAX_PLUGIN_DOCK_ITEMS, MAX_PLUGIN_DRAFT_BYTES, MAX_PLUGIN_LINKS_PER_SESSION, MAX_PLUGIN_WEBHOOKS,
    MAX_SOURCE_ITEM_ID_LEN, MAX_SYNCED_MCP_MANIFEST_BYTES, OAuthAppSecretEntry, OAuthAppSummary, PluginActionAnswer,
    PluginActionItem, PluginActionSpec, PluginActionTarget, PluginAgentModel, PluginAuthSpec, PluginBundle,
    PluginCardAction, PluginCardTone, PluginCommandAnswer, PluginCommandGives, PluginCommandSpec, PluginConfigChoice,
    PluginConfigField, PluginConfigKind, PluginConfigServer, PluginDockBadge, PluginDockBadgeTone, PluginDockItem,
    PluginForgeSummary, PluginHapticCommand, PluginIcon, PluginLink, PluginNetworkAccess, PluginNoticeCommand,
    PluginOpenerSpec, PluginProposal, PluginProposalAction, PluginScheduleSummary, PluginScorecard, PluginSecretEntry,
    PluginSecretRef, PluginSecretStatus, PluginSourceInfo, PluginSourceItem, PluginSourceKind, PluginSourceSpec,
    PluginSummary, PluginSyncState, PluginTier, PluginToolApproval, PluginToolSpec, PluginToolSummary,
    PluginUpdatePreview, PluginUpdateStatus, PluginWebhookState, PluginWebhookStatus, PluginWebhookSummary,
    PluginWebhookVerifyKind, StartedConnectorAuth, WebhookInboxSecretEntry, decode_plugin_tool_name,
    encode_plugin_tool_name, valid_plugin_id, valid_plugin_tool_name, valid_source_item_id,
};
pub use rex::{
    DEFAULT_REX_PORT, REX_FLOAT_MIN_SIZE, REX_SPLIT_MAX_RATIO, REX_SPLIT_MIN_RATIO, RexAddMode, RexBlockInfo,
    RexFloatingLayerInfo, RexHostConfig, RexHostDetail, RexHostState, RexHostStatus, RexLayoutNode, RexListSnapshot,
    RexPairInfo, RexPaneSnapshot, RexSendOutcome, RexSessionInfo, RexSplitDirection, RexSplitSide, RexStartOutcome,
    RexWindowInfo, canonical_rex_sync_key, clamp_rex_floating_bounds, clamp_rex_split_ratio, clean_rex_pwd,
    extract_https_urls, is_rex_agent_pane, is_rex_loopback_host, is_rex_safe_reply_back_pane, parse_rex_pair_url,
    rex_endpoint_is_local, rex_endpoint_matches_machine, rex_host_requires_tailscale,
    rex_label_is_default_for_local_machine, suggest_rex_host_icon,
};
pub use session::error as session_error;
pub use session::moving::{
    COPY_KEPT_MS, MoveAct, MoveInAct, MoveLook, MoveMet, MoveStage, MoveStop, MovedRepo, SessionMove,
};
pub use session::notice;
pub use session::plugin_message::{
    clean_message_text, clean_plugin_title, parse_plugin_message, plugin_short_name, session_plugin_origin,
};
pub use session::routing;
pub use session::schedule_message::{
    ParsedScheduledPrompt, PreviousRunNote, SessionSchedule, clean_scheduled_prompt, parse_scheduled_prompt,
};
pub use session::sidecar::{
    ProviderHandle, SidecarAccess, SidecarContextMode, find_provider, provider_handle, provider_handles,
    resolve_provider_handle, valid_sidecar_handle,
};
pub use session::team::task::{
    MAX_TASK_DETAILS_BYTES, MAX_TASK_TITLE_CHARS, MAX_TEAM_TASKS, TeamTask, TeamTaskEdit, TeamTaskStatus,
};
pub use session::team::{
    BoardPost, MAX_BOARD_POST_BYTES, MAX_BOARD_SNAPSHOT_POSTS, NO_POSTS, SessionTeam, TeamMember, TeamMemberState,
    TeamSnapshot, TeamStart, TeamStartMember, TurnReport, parse_board_mentions,
};
pub use session::{
    Asker, Changes, Choice, ChoiceKind, Ci, CiState, Claim, CompactMode, CompactionStatus, CompactionTrigger,
    ContextUsage, Device, ErrandOffer, Event, FileChangeKind, GitWork, Handed, Held, MAX_DRAFT_BYTES,
    ManagedProjectStatus, Numeric, Opener, Patched, PatchedFile, PatchedProject, PatchedTurn, Paused, PrepareFailure,
    PrepareFailureKind, Project, PullRequest, Question, QuestionAnswer, Recovery, Request, RequestDetail, SessionDraft,
    SessionSidecar, SessionState, SessionSummary, StallWarning, Task, TaskState, UNLOCK_REQUEST,
};
pub use settings::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentModelChoice, AgentOffer, AgentOption, AgentQuota, AgentSource,
    AgentTeamAccess, Bringing, Chosen, DEFAULT_TEAM_MAX_LIVE, DEFAULT_TEAM_MAX_WAKES, EmbeddedTailscaleState,
    EmbeddedTailscaleStatus, Fetched, Gate, GateCheck, GateVerdict, HostSettings, HourRange, Instruction, KeepAwake,
    KeeperState, KeptBy, KeptFolder, MAX_TEAM_MAX_LIVE, MAX_TEAM_MAX_WAKES, MIN_TEAM_MAX_LIVE, MIN_TEAM_MAX_WAKES,
    MachineGpu, MachineInfo, Memory, Missed, OnMiss, OnOverlap, OptionChoice, OptionKind, PinnedRelease, ProxyMode,
    ProxySettings, QuotaCredits, QuotaWindow, ResetTicket, ResetTickets, RunOutcome, RunRecord, Schedule,
    ScheduleKeeper, SchedulePolicy, SignIn, TailscaleLoginRequest, TailscalePeer, TailscaleStatus, When,
    active_option_name, match_option_choice, normalize_effort_choice_name,
};
pub use stage::{
    canvas::{
        CANVAS_BASE_CSS, CANVAS_INLINE_DEFAULT_HEIGHT, CANVAS_INLINE_MAX_HEIGHT, CANVAS_INLINE_MIN_HEIGHT,
        CANVAS_OFFLINE_CSP, CANVAS_PRODUCER_AGENT, Canvas, CanvasCsp, CanvasDisplay, CanvasEvent, CanvasFocus,
        CanvasMcpApp, CanvasPatch, CanvasScope, CanvasShareResult, CloudflareAccount, MAX_CANVAS_HTML,
        MAX_CANVAS_MCP_PAYLOAD, MAX_CANVAS_STATE, build_canvas_csp, build_standalone_canvas_html,
        canvas_mobile_fit_script, clamp_canvas_height, merge_json_state, prepare_canvas_html,
        prepare_canvas_html_with_csp, sanitize_canvas_csp, sanitize_canvas_csp_domain, valid_canvas_slug,
    },
    preview::{
        MAX_PREVIEW_RESULT, PreviewActKind, PreviewCommand, PreviewFocus, normalize_loopback_url,
        parse_loopback_http_url,
    },
};
pub use sync::{
    MAX_INSTRUCTION_CHARS, MAX_PINNED_SPELLS, MAX_TEMPLATE_CHARS, ProviderInstructions, SharedConfig, SyncedAgentPrefs,
    SyncedBool, SyncedConfigValue, SyncedConnector, SyncedForge, SyncedOAuthApp, SyncedPiece, SyncedPlugin,
    SyncedPluginSource, SyncedRexHost, SyncedSecretMeta, SyncedStringList, SyncedText, SyncedU64,
    normalize_pinned_spells, options_by_present_names, valid_pinned_spell,
};
pub use terminal::{Cells, DevServer, ProgramStatus, Ran, Shell, TerminalId, compact_viewport_repaints};
pub use wire::{
    Bytes, COMPRESSED_FLAG, Feature, FrameError, Hello, MAX_FRAME, MAX_JOINED_FRAME, Reader, agree, encode_wire_bytes,
    try_encode_wire,
};

pub const PROTOCOL: &str = "icebow/2";
