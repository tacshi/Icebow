//! The sessions around a pull request or an issue: which one works on it, which one waits to merge
//! it, and whether any is at work now.

use icebow_proto::{AutoMerge, AutoMergeStop, PrWatchState, PullSummary, SessionId, SessionState, SessionSummary};

/// How a pull request stands with merging by itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AutoMerging {
    /// The session that waits to merge it, or else one linked to it that could.
    pub(super) session: Option<SessionId>,
    pub(super) agreed: Option<AutoMerge>,
    pub(super) stopped: Option<AutoMergeStop>,
}

pub(super) fn auto_merging(all: &[SessionSummary], pr: &PullSummary) -> AutoMerging {
    let watches = |watch: &PrWatchState| {
        watch.number == pr.number
            && watch.forge == pr.forge
            && (watch.url.is_empty() || pr.url.is_empty() || watch.url.eq_ignore_ascii_case(&pr.url))
    };
    let watched = || all.iter().filter_map(|s| Some((s, s.pr_watch.as_ref().filter(|w| watches(w))?)));
    if let Some((session, agreed)) = watched().find_map(|(s, watch)| Some((s, watch.auto_merge.clone()?))) {
        return AutoMerging { session: Some(session.id.clone()), agreed: Some(agreed), stopped: None };
    }
    // A session merges one pull request by itself at a time.
    let free = |s: &&SessionSummary| s.pr_watch.as_ref().is_none_or(|watch| watch.auto_merge.is_none());
    AutoMerging {
        session: linked(all, &pr.linked_sessions).find(free).map(|s| s.id.clone()),
        agreed: None,
        stopped: watched().find_map(|(_, watch)| watch.auto_merge_stopped.clone()),
    }
}

/// Those of `all` that `ids` name, in their order.
fn linked<'a>(all: &'a [SessionSummary], ids: &'a [SessionId]) -> impl Iterator<Item = &'a SessionSummary> {
    ids.iter().filter_map(|id| all.iter().find(|s| s.id == *id))
}

/// Whether a person would carry on in `session`: it is not put away, nor another session's helper.
pub(super) fn is_worker(session: &SessionSummary) -> bool {
    !session.archived && session.role.is_none()
}

fn workers<'a>(all: &'a [SessionSummary], ids: &'a [SessionId]) -> impl Iterator<Item = &'a SessionSummary> {
    linked(all, ids).filter(|s| is_worker(s))
}

/// The session of `all` that works on `pr`: of those linked to it, the one that has its branch
/// checked out, or else the one last active.
pub(super) fn session_on(all: &[SessionSummary], pr: &PullSummary) -> Option<SessionId> {
    let on_branch = |s: &&SessionSummary| s.worktree_branch.as_ref().is_some_and(|b| *b == pr.head_branch);
    let linked = || workers(all, &pr.linked_sessions);
    linked().find(on_branch).or_else(|| linked().next()).map(|s| s.id.clone())
}

/// The session among those named by `ids` that is at it now, one that waits for the person first,
/// and whether it does.
pub(super) fn at_it<'a>(all: &'a [SessionSummary], ids: &'a [SessionId]) -> Option<(&'a SessionSummary, bool)> {
    let is = |state| workers(all, ids).find(|s| s.state == state);
    is(SessionState::Waiting).map(|s| (s, true)).or_else(|| is(SessionState::Running).map(|s| (s, false)))
}

#[cfg(test)]
mod tests {
    use icebow_proto::MergeMethod;

    use super::*;
    use crate::screens::github::pulls_tests::session;

    fn known(id: &str) -> SessionSummary {
        SessionSummary { id: SessionId(id.into()), ..session() }
    }

    fn ids(names: &[&str]) -> Vec<SessionId> {
        names.iter().map(|id| SessionId((*id).into())).collect()
    }

    #[test]
    fn a_pull_request_is_merged_by_the_session_that_waits_or_a_linked_one_that_is_free() {
        let watching = |id: &str, watch: PrWatchState| SessionSummary { pr_watch: Some(watch), ..known(id) };
        let url = |n: u64| format!("https://github.com/ada/icebow/pull/{n}");
        let agreed = AutoMerge { head_sha: "abc1234".into(), method: MergeMethod::Squash, title: String::new() };
        let watch = |n: u64, auto_merge| PrWatchState { number: n, url: url(n), auto_merge, ..Default::default() };
        let linked_sessions = ids(&["busy", "free"]);
        let pr = PullSummary { number: 7, url: url(7), linked_sessions, ..PullSummary::default() };

        let busy = watching("busy", watch(8, Some(agreed.clone())));
        let mut free = watching("free", watch(7, None));
        let found = auto_merging(&[busy.clone(), free.clone()], &pr);
        assert_eq!((found.session, found.agreed), (Some(SessionId("free".into())), None));

        free.pr_watch.as_mut().unwrap().auto_merge_stopped = Some(AutoMergeStop::ChangesRequested);
        let found = auto_merging(&[busy.clone(), free.clone()], &pr);
        assert_eq!(found.stopped, Some(AutoMergeStop::ChangesRequested));

        free.pr_watch = Some(watch(7, Some(agreed.clone())));
        let found = auto_merging(&[busy.clone(), free], &pr);
        assert_eq!((found.session, found.agreed), (Some(SessionId("free".into())), Some(agreed)));

        let elsewhere = PullSummary { url: "https://github.com/bob/other/pull/8".into(), number: 8, ..pr };
        assert_eq!(auto_merging(&[busy], &elsewhere), AutoMerging::default());
    }

    #[test]
    fn a_pull_request_is_carried_on_by_the_linked_session_on_its_branch_or_the_last_active() {
        let on = |id: &str, branch: &str| SessionSummary { worktree_branch: Some(branch.into()), ..known(id) };
        let pr = |linked: &[&str]| PullSummary {
            number: 7,
            head_branch: "tide-fix".into(),
            linked_sessions: ids(linked),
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

    #[test]
    fn the_session_at_it_is_the_one_that_waits_for_the_person_before_one_that_runs() {
        let state = |id: &str, state| SessionSummary { state, ..known(id) };
        let all = [
            state("done", SessionState::Done),
            state("runs", SessionState::Running),
            state("asks", SessionState::Waiting),
            SessionSummary { archived: true, ..state("away", SessionState::Running) },
        ];
        let found = |names: &[&str]| at_it(&all, &ids(names)).map(|(s, asks)| (s.id.0.clone(), asks));
        assert_eq!(found(&["done", "runs", "asks"]), Some(("asks".into(), true)));
        assert_eq!(found(&["done", "runs"]), Some(("runs".into(), false)));
        assert_eq!(found(&["done", "away", "gone"]), None);
    }
}
