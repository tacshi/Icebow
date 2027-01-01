use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use icebow_proto::{Call, Choice, ChoiceKind, Permission, Request, SessionId};

use crate::{
    agent::waits_for,
    host::{Host, Reply},
    machine::permissions,
};

/// Verifies that any session-scoped `Call` coming from an ACP agent subprocess names the exact
/// `SessionId` bound to that subprocess, failing closed when unbound or mismatched.
pub(super) fn agent_local_call_matches_session(call: &Call, bound: Option<&SessionId>) -> bool {
    let matches_bound = |claimed: &SessionId| bound == Some(claimed);
    let matches_opt = |claimed: &Option<SessionId>| claimed.as_ref().is_some_and(|s| bound == Some(s));
    match call {
        Call::ListPluginTools {}
        | Call::ReadPluginSkill { .. }
        | Call::Survey { .. }
        | Call::ListAgents { .. }
        | Call::ListSchedules { .. }
        | Call::AwaitErrand { .. }
        | Call::Terminals {}
        | Call::RexList { .. }
        | Call::RexRead { .. } => true,
        Call::Busy { session, .. }
        | Call::PluginToolCall { session, .. }
        | Call::ProposePlugin { session, .. }
        | Call::PastSessions { session, .. }
        | Call::ActOnSchedule { session, .. }
        | Call::MoveMember { session, .. }
        | Call::ReadSettings { session, .. }
        | Call::ChangeSettings { session, .. }
        | Call::ReportScheduleOutcome { session, .. }
        | Call::Errand { session, .. }
        | Call::Claim { session, .. }
        | Call::ReleaseClaim { session, .. }
        | Call::Need { session, .. }
        | Call::NeedUnlocked { session, .. }
        | Call::Draw { session, .. }
        | Call::CanvasOpen { session, .. }
        | Call::CanvasUpdate { session, .. }
        | Call::CanvasRead { session, .. }
        | Call::PreviewCommand { session, .. }
        | Call::ListSidecars { session }
        | Call::ForgeQuery { session, .. }
        | Call::GitHubLink { session, .. }
        | Call::GitHubWatchPr { session, .. }
        | Call::WatchBackground { session, .. }
        | Call::GitHubCiLogs { session, .. }
        | Call::GitHubRequestApproval { session, .. }
        | Call::RunOnComputer { session, .. }
        | Call::StartDevServer { session, .. }
        | Call::StopDevServer { session, .. }
        | Call::TeamRead { session, .. }
        | Call::BoardPost { session, .. }
        | Call::BoardTask { session, .. } => matches_bound(session),
        Call::ReadSidecar { session, child, .. } => child.is_none() && matches_bound(session),
        Call::ReadMain { session, direct, .. }
        | Call::ReadMainDiff { session, direct, .. }
        | Call::ReadMainFile { session, direct, .. }
        | Call::BrowseMainFiles { session, direct, .. } => !*direct && matches_bound(session),
        Call::Consult(req) => {
            req.remote_parent.is_none()
                && req.remote_parent_host.is_none()
                && req.remote_child.is_none()
                && matches_opt(&req.session)
        }
        Call::AwaitRemoteJob { session, .. }
        | Call::StopRemoteJob { session, .. }
        | Call::ReadTerminal { session, .. } => matches_opt(session),
        Call::RexSend { from_session, .. } | Call::RexStart { from_session, .. } => matches_opt(from_session),
        _ => false,
    }
}

/// Returns the rejection message when an ACP agent subprocess invokes a forbidden or
/// cross-session local RPC.
pub(super) fn agent_local_call_error(call: &Call, bound: Option<&SessionId>) -> Option<&'static str> {
    if !super::policy::is_allowed_agent_local_call(call) {
        return Some("Agent subprocesses may only invoke MCP tool calls on the host control socket.");
    }
    if !agent_local_call_matches_session(call, bound) {
        return Some("Agent subprocesses may only act for their own Icebow session.");
    }
    None
}

pub(super) fn check_agent_peer(
    host: &Host,
    cached: Option<&SessionId>,
    peer_pid: Option<u32>,
    call: &Call,
) -> Option<&'static str> {
    let resolved;
    let bound = match cached {
        Some(session) => Some(session),
        None => {
            resolved = peer_pid.and_then(|pid| host.agent_peer_session(pid));
            resolved.as_ref()
        }
    };
    agent_local_call_error(call, bound)
}
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How long the person has at least to switch it on in the system's settings, which only open once they
/// answered.
const SWITCHES_ON: Duration = Duration::from_secs(20);

const ALLOW: &str = "allow";
const NOT_NOW: &str = "not-now";

static NEXT_PERMIT: AtomicU64 = AtomicU64::new(1);

fn asked(permission: &Permission, why: &str) -> Request {
    let choice = |id: &str, name: &str, kind| Choice { id: id.to_owned(), name: name.to_owned(), kind };
    let why = why.trim();
    let seq = NEXT_PERMIT.fetch_add(1, Ordering::Relaxed);
    Request {
        id: format!("permission-{}-{seq}", permission.id),
        title: match permission.title.split_at_checked(1) {
            Some((first, rest)) => format!("Let this computer\u{2019}s agents {}{rest}?", first.to_lowercase()),
            None => format!("Let this computer\u{2019}s agents use {}?", permission.name),
        },
        what: Some(if why.is_empty() { permission.about.clone() } else { why.to_owned() }),
        choices: vec![
            choice(ALLOW, "Allow\u{2026}", ChoiceKind::AllowOnce),
            choice(NOT_NOW, "Not now", ChoiceKind::RejectOnce),
        ],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

async fn allowed(host: &Host, permission: &str) -> Option<Permission> {
    let stand = permissions::stand(host.program()).await;
    stand.needed.into_iter().find(|known| known.id == permission)
}

pub(crate) async fn need(
    host: &Arc<Host>,
    session: &SessionId,
    permission: &str,
    why: &str,
    wait: u64,
) -> Result<String> {
    let stand = permissions::stand(host.program()).await;
    let Some(needed) = stand.needed.iter().find(|known| known.id == permission).cloned() else {
        let known: Vec<String> = stand.needed.iter().map(|known| format!("{} ({})", known.id, known.name)).collect();
        if known.is_empty() {
            bail!("This computer's system asks for nothing Icebow can allow for its agents.")
        }
        bail!("Icebow knows no permission called {permission} here. It knows: {}.", known.join(", "))
    };
    if needed.allowed == Some(true) {
        return Ok(format!(
            "{} is allowed already. If what was refused still fails, the program that was refused may need to be \
             started again.",
            needed.name
        ));
    }
    let request = asked(&needed, why);
    let until = tokio::time::Instant::now() + waits_for(wait);
    match host.ask_person(session, request, waits_for(wait)).await? {
        Reply::Chose(choice) if choice == ALLOW => {}
        Reply::Chose(_) => {
            return Ok(format!(
                "The person chose not to allow {} now. Go on without it, or say in your answer what it is needed for.",
                needed.name
            ));
        }
        Reply::Expired => {
            return Ok(format!(
                "The person has not answered yet about {}. Call this again to go on waiting, or go on without it.",
                needed.name
            ));
        }
        Reply::Ended => bail!("The session ended before the person answered."),
    }
    permissions::ask(permission.to_owned()).await?;
    let until = until.max(tokio::time::Instant::now() + SWITCHES_ON);
    loop {
        if allowed(host, permission).await.is_some_and(|now| now.allowed == Some(true)) {
            return Ok(format!("{} is allowed now. Try again.", needed.name));
        }
        if tokio::time::Instant::now() >= until {
            return Ok(format!(
                "System Settings is open on this computer at {}, and it is not allowed yet. {} Call this again to \
                 go on waiting.",
                needed.name, needed.how
            ));
        }
        tokio::time::sleep(LOOK_AGAIN).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_person_is_asked_in_the_agents_words_or_else_in_what_the_permission_is_for() {
        let screen = Permission {
            id: "screen".into(),
            name: "Screen Recording".into(),
            about: "See the screen.".into(),
            allowed: Some(false),
            how: String::new(),
            askable: true,
            ..Permission::default()
        };
        let request = asked(&screen, "  To take a screenshot of the simulator  ");
        assert_eq!(request.title, "Let this computer\u{2019}s agents use Screen Recording?");
        assert_eq!(request.what.as_deref(), Some("To take a screenshot of the simulator"));
        assert!(request.id.starts_with("permission-screen-"), "unexpected id: {}", request.id);
        let second = asked(&screen, "");
        assert_ne!(request.id, second.id, "consecutive permission requests must carry distinct ids");
        assert_eq!(second.what.as_deref(), Some("See the screen."));
        let kinds: Vec<_> = request.choices.iter().map(|choice| (choice.name.as_str(), choice.kind)).collect();
        assert_eq!(kinds, [("Allow\u{2026}", ChoiceKind::AllowOnce), ("Not now", ChoiceKind::RejectOnce)]);
    }
}
