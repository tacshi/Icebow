//! Work a pull request still needs, handed to the session already on it, or to a new one when none is.

use icebow_proto::{Branching, GitHubLink, ProjectId, PullSummary, SessionId, SessionSummary};
use nsh_core::prelude::*;

use super::{super::state::DetailMode, start_session};
use crate::host::Host;

/// The session of `all` that works on `pr`: of those linked to it, the one that has its branch
/// checked out, or else the one last active.
fn session_on(all: &[SessionSummary], pr: &PullSummary) -> Option<SessionId> {
    let linked = || {
        let known = pr.linked_sessions.iter().filter_map(|id| all.iter().find(|s| s.id == *id));
        known.filter(|s| !s.archived && s.role.is_none())
    };
    let on_branch = |s: &&SessionSummary| s.worktree_branch.as_ref().is_some_and(|b| *b == pr.head_branch);
    linked().find(on_branch).or_else(|| linked().next()).map(|s| s.id.clone())
}

/// The session the pull request was opened from, which may be on another computer than the one that
/// shows it, or else the one on `host` that works on it.
fn carrier(host: Host, mode: DetailMode, pr: &PullSummary) -> Option<(Host, SessionId)> {
    let opened_from = match mode {
        DetailMode::Browser(_) => None,
        DetailMode::Stage(desk, _) => desk.stage().opened_github_item().and_then(|item| item.session),
    };
    opened_from
        .filter(|(at, id)| at.with_sessions(|all| all.iter().any(|s| s.id == *id && !s.archived)))
        .or_else(|| host.with_sessions(|all| session_on(all, pr)).map(|id| (host, id)))
}

/// What is asked of a session that carries on a pull request, and what a new one starts with.
pub(super) struct CarryOn {
    pub pr: PullSummary,
    pub project: ProjectId,
    pub link: GitHubLink,
    pub branching: Branching,
    pub prompt: String,
}

impl CarryOn {
    /// Asks the session already on the pull request, and shows it, or starts one if there is none.
    pub(super) fn go(self, host: Host, mode: DetailMode) {
        let Some((at, session)) = untracked(|| carrier(host, mode, &self.pr)) else {
            start_session(host, mode, self.project, self.link, self.branching, self.prompt);
            return;
        };
        if at.send_to(&session, self.prompt) {
            mode.after_session_open();
            mode.desk().open_on(&at, &session);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::github::pulls_tests::session;

    #[test]
    fn a_pull_request_is_carried_on_by_the_linked_session_on_its_branch_or_the_last_active() {
        let on = |id: &str, branch: &str| SessionSummary {
            id: SessionId(id.into()),
            worktree_branch: Some(branch.into()),
            ..session()
        };
        let pr = |linked: &[&str]| PullSummary {
            number: 7,
            head_branch: "tide-fix".into(),
            linked_sessions: linked.iter().map(|id| SessionId((*id).into())).collect(),
            ..PullSummary::default()
        };
        let found = |all: &[SessionSummary], linked: &[&str]| session_on(all, &pr(linked)).map(|id| id.0);
        let mut all = vec![on("author", "tide-fix"), on("other", "other"), on("last", "last")];

        assert_eq!(found(&all, &["last", "other", "author"]).as_deref(), Some("author"));
        assert_eq!(found(&all, &["last", "other"]).as_deref(), Some("last"));
        assert_eq!(found(&all, &["gone"]), None);
        assert_eq!(found(&all, &[]), None, "a session not linked to it is left alone");

        all[0].archived = true;
        assert_eq!(found(&all, &["author"]), None);
    }
}
