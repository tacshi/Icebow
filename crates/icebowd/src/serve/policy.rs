//! What kind of call each is: whether an agent may ask it, whether it is answered beside the others,
//! and whether it is for the screen.

use icebow_proto::Call;

use crate::machine::screen::Input as ScreenInput;

/// Strict allowlist of `LocalDoor` RPCs that `icebowd tool` (or any process in an ACP agent's
/// child process tree) is permitted to invoke. Blocks UI approval/escalation RPCs such as
/// `Choose`, `Reply`, `Unasked`, `Set`, `AddPlugin`, `AddMcpPlugin`, `SetPluginSecret`,
/// `GitHubMerge`, `GitHubAutoMerge`, `GitHubReview`, `StartJob`, `OpenTerminal`, `Run`, `Input`,
/// and `RexAddHost`.
pub(super) fn is_allowed_agent_local_call(call: &Call) -> bool {
    matches!(
        call,
        Call::Busy { .. }
            | Call::ListPluginTools {}
            | Call::ReadPluginSkill { .. }
            | Call::PluginToolCall { .. }
            | Call::ProposePlugin { .. }
            | Call::Survey { .. }
            | Call::ListAgents { .. }
            | Call::ListSchedules { .. }
            | Call::PastSessions { .. }
            | Call::ActOnSchedule { .. }
            | Call::MoveMember { .. }
            | Call::ReadSettings { .. }
            | Call::ChangeSettings { .. }
            | Call::ReportScheduleOutcome { .. }
            | Call::Errand { .. }
            | Call::AwaitErrand { .. }
            | Call::Claim { .. }
            | Call::ReleaseClaim { .. }
            | Call::Need { .. }
            | Call::NeedUnlocked { .. }
            | Call::Draw { .. }
            | Call::CanvasOpen { .. }
            | Call::CanvasUpdate { .. }
            | Call::CanvasRead { .. }
            | Call::PreviewCommand { .. }
            | Call::Consult(_)
            | Call::ListSidecars { .. }
            | Call::ReadSidecar { .. }
            | Call::ReadMain { .. }
            | Call::ReadMainDiff { .. }
            | Call::ReadMainFile { .. }
            | Call::BrowseMainFiles { .. }
            | Call::ForgeQuery { .. }
            | Call::GitHubLink { .. }
            | Call::GitHubWatchPr { .. }
            | Call::WatchBackground { .. }
            | Call::GitHubCiLogs { .. }
            | Call::GitHubRequestApproval { .. }
            | Call::RunOnComputer { .. }
            | Call::AwaitRemoteJob { .. }
            | Call::StopRemoteJob { .. }
            | Call::Terminals {}
            | Call::ReadTerminal { .. }
            | Call::StartDevServer { .. }
            | Call::StopDevServer { .. }
            | Call::RexList { .. }
            | Call::RexSend { .. }
            | Call::RexRead { .. }
            | Call::RexStart { .. }
            | Call::TeamRead { .. }
            | Call::BoardPost { from_user: false, author_session: None, .. }
            | Call::BoardTask { from_user: false, author_session: None, .. }
    )
}

/// Whether `call` may take a while, so that the connection goes on meanwhile.
pub(super) fn is_slow(call: &Call) -> bool {
    matches!(
        call,
        Call::Need { .. }
            | Call::NeedUnlocked { .. }
            | Call::Permissions {}
            | Call::Allow { .. }
            | Call::Errand { .. }
            | Call::Survey { .. }
            | Call::ListAgents { .. }
            | Call::ListSchedules { .. }
            | Call::ActOnSchedule { .. }
            | Call::MoveMember { .. }
            | Call::ReadSettings { .. }
            | Call::ChangeSettings { .. }
            | Call::AwaitErrand { .. }
            | Call::RunOnComputer { .. }
            | Call::AwaitRemoteJob { .. }
            | Call::StopRemoteJob { .. }
            | Call::Claim { .. }
            | Call::Look { .. }
            | Call::Click { .. }
            | Call::Pointer { .. }
            | Call::Scroll { .. }
            | Call::Type { .. }
            | Call::Press { .. }
            | Call::Hotkey { .. }
            | Call::GivePassword { .. }
            | Call::CancelPrompt { .. }
            | Call::ClipboardGet {}
            | Call::ClipboardSet { .. }
            | Call::OpenWeb {}
            | Call::Send(_)
            | Call::Branches { .. }
            | Call::OpenPr { .. }
            | Call::Consult(_)
            | Call::TeamRead { .. }
            | Call::BoardPost { .. }
            | Call::BoardTask { .. }
            | Call::StartTeam { .. }
            | Call::TeamDeliverRemote { .. }
            | Call::TeamRemoteSync { .. }
            | Call::TeamRegisterRemote { .. }
            | Call::ProbeAgents {}
            | Call::Kept { .. }
            | Call::Find { .. }
            | Call::SearchSessions { .. }
            | Call::PastSessions { .. }
            | Call::Fork { .. }
            | Call::Rewind { .. }
            | Call::GitStatus { .. }
            | Call::GitAct { .. }
            | Call::Move { .. }
            | Call::MoveIn { .. }
            | Call::Compact { .. }
            | Call::Invite {}
            | Call::Reach {}
            | Call::Introduce { .. }
            | Call::LookAtSimulator { .. }
            | Call::TouchSimulator { .. }
            | Call::ScreenshotSimulator { .. }
            | Call::Folders { .. }
            | Call::BrowseFiles { .. }
            | Call::OpenIn { .. }
            | Call::OpenFile { .. }
            | Call::ReadFile { .. }
            | Call::EditFile { .. }
            | Call::WriteFile { .. }
            | Call::BeginSchedule { .. }
            | Call::TestScheduleGate { .. }
            | Call::ListArtifacts { .. }
            | Call::Patch { .. }
            | Call::StartJob { .. }
            | Call::JobStatus { .. }
            | Call::StopJob { .. }
            | Call::Attach { .. }
            | Call::TakeFile { .. }
            | Call::GitHubList { .. }
            | Call::GitHubDetail { .. }
            | Call::ForgeQuery { .. }
            | Call::GitHubLink { .. }
            | Call::GitHubMerge { .. }
            | Call::GitHubAutoMerge { .. }
            | Call::GitHubDeleteBranch { .. }
            | Call::GitHubRevert { .. }
            | Call::GitHubComment { .. }
            | Call::GitHubCheckLog { .. }
            | Call::GitHubPullFiles { .. }
            | Call::GitHubReview { .. }
            | Call::GitHubCiLogs { .. }
            | Call::GitHubRequestApproval { .. }
            | Call::ProbeForgeCli {}
            | Call::VerifyForgeConnection { .. }
            | Call::ImportForgeCli { .. }
            | Call::StartForgeCliLogin { .. }
            | Call::ForgeCliLogout { .. }
            | Call::DiscoverOAuth { .. }
            | Call::StartConnectorAuth { .. }
            | Call::AddConnectorKey { .. }
            | Call::FinishConnectorAuth { .. }
            | Call::WatchBackground { .. }
            | Call::OpenTerminal { .. }
            | Call::Run { .. }
            | Call::SignIn { .. }
            | Call::StartDevServer { .. }
            | Call::ProposePlugin { .. }
            | Call::AddPlugin { .. }
            | Call::InstallBuiltInPlugin { .. }
            | Call::AddMcpPlugin { .. }
            | Call::RemovePlugin { .. }
            | Call::ReloadPlugin { .. }
            | Call::CheckPluginUpdates { .. }
            | Call::PreviewPluginUpdate { .. }
            | Call::ApplyPluginUpdate { .. }
            | Call::SetPluginEnabled { .. }
            | Call::SetPluginConfig { .. }
            | Call::SetPluginToolAutoAllow { .. }
            | Call::SetPluginNotices { .. }
            | Call::SetPluginProjectConfig { .. }
            | Call::ExportPluginBundle { .. }
            | Call::ImportPluginBundle { .. }
            | Call::SharePlugin { .. }
            | Call::SetPluginScheduleHost { .. }
            | Call::ReplacePluginWebhook { .. }
            | Call::QueryPluginSource { .. }
            | Call::PluginCardAction { .. }
            | Call::PluginAction { .. }
            | Call::PluginCommand { .. }
            | Call::PluginCall { .. }
            | Call::PluginToolCall { .. }
            | Call::CanvasShareAccounts {}
            | Call::CanvasShare { .. }
            | Call::PreviewCommand { .. }
            | Call::UninstallAgent { .. }
            | Call::SignOutAgent { .. }
            | Call::UseResetTicket { .. }
            | Call::RexList { .. }
            | Call::RexAddHost { .. }
            | Call::RexUpdateHost { .. }
            | Call::RexRemoveHost { .. }
            | Call::RexSetEnabled { .. }
            | Call::RexSetNotifyBlocked { .. }
            | Call::RexSend { .. }
            | Call::RexRead { .. }
            | Call::RexStart { .. }
            | Call::RexAddPane { .. }
            | Call::RexResizeSplit { .. }
            | Call::RexMovePane { .. }
            | Call::RexMergeWindow { .. }
            | Call::RexBreakPane { .. }
            | Call::RexSwapPanes { .. }
            | Call::RexZoomPane { .. }
            | Call::RexFloatPane { .. }
            | Call::RexResizeLayer { .. }
            | Call::RexRaiseLayer { .. }
            | Call::RexSetLayerState { .. }
            | Call::RexFocusPane { .. }
            | Call::RexClosePane { .. }
            | Call::RexCloseWindow { .. }
            | Call::RexRenameSession { .. }
            | Call::RexDeleteSession { .. }
            | Call::RexTailnetPeers {}
    ) || matches!(
        call,
        Call::Set { key, .. }
            if matches!(key.as_str(), "tailscale_embedded" | "tailscale_login" | "tailscale_logout")
    )
}

/// What `call` does on the screen, if it is for the screen.
pub(super) fn screen_input(call: &Call) -> Option<ScreenInput> {
    match call {
        Call::Click { display, x, y, button, clicks } => {
            Some(ScreenInput::Click { display: *display, x: *x, y: *y, button: *button, clicks: *clicks })
        }
        Call::Pointer { display, x, y, phase, button } => {
            Some(ScreenInput::Pointer { display: *display, x: *x, y: *y, phase: *phase, button: *button })
        }
        Call::Scroll { display, x, y, dx, dy } => {
            Some(ScreenInput::Scroll { display: *display, x: *x, y: *y, dx: *dx, dy: *dy })
        }
        Call::Type { text } => Some(ScreenInput::Type(text.clone())),
        Call::Press { key, modifiers } => Some(ScreenInput::Press { key: *key, modifiers: *modifiers }),
        Call::Hotkey { key, modifiers } => Some(ScreenInput::Hotkey { key: key.clone(), modifiers: *modifiers }),
        Call::ClipboardSet { text, paste } => Some(ScreenInput::ClipboardSet { text: text.clone(), paste: *paste }),
        Call::GivePassword { window, password } => {
            Some(ScreenInput::GivePassword { window: *window, password: password.clone() })
        }
        Call::CancelPrompt { window } => Some(ScreenInput::CancelPrompt { window: *window }),
        _ => None,
    }
}
