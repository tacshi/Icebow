//! A pull request that merges by itself once its checks pass: which session's host does it, how it
//! stands, and why it was given up.

use icebow_proto::{
    AutoMerge, AutoMergeStop, Call, MergeMethod, PrWatchState, PullDetail, PullSummary, SessionId, SessionSummary,
};
use nsh_core::prelude::*;

use super::{act, asked, check_sort_rank};
use crate::{
    host::{GitHubAct, Host},
    i18n::{Tr, tr, tr_args, tr_args_string},
    ui::{GitHubTone, Icon, NavFocusable, Size, Variant, button, gh_status},
};

/// How the pull request shown stands with merging by itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct AutoMerging {
    /// The session that waits to merge it, or else one linked to it that could.
    pub session: Option<SessionId>,
    pub agreed: Option<AutoMerge>,
    pub stopped: Option<AutoMergeStop>,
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
    let linked = pr.linked_sessions.iter().filter_map(|id| all.iter().find(|s| s.id == *id));
    AutoMerging {
        session: linked.into_iter().find(free).map(|s| s.id.clone()),
        agreed: None,
        stopped: watched().find_map(|(_, watch)| watch.auto_merge_stopped.clone()),
    }
}

/// Whether there is something to wait for: checks still run or are about to start, and none has failed.
pub(super) fn awaits_checks(detail: &PullDetail) -> bool {
    let any = |rank| detail.checks.iter().any(|c| check_sort_rank(c) == rank);
    detail.checks_to_come || (any(2) && !any(0))
}

pub(super) fn method_into(method: MergeMethod) -> SharedString {
    match method {
        MergeMethod::Squash => tr("app.github_detail.squash_into"),
        MergeMethod::Merge => tr("app.github_detail.merge_into"),
        MergeMethod::Rebase => tr("app.github_detail.rebase_onto"),
    }
}

/// Why the last merge set was given up, in place of whether the pull request conflicts.
pub(super) fn stopped_status(stop: &AutoMergeStop) -> View {
    let again = || tr("app.github_detail.review_it_then_choose_merge_pr_again");
    let (glyph, tone, says, then) = match stop {
        AutoMergeStop::ChecksFailed { checks } => (
            Icon::Close,
            GitHubTone::Danger,
            tr_args_string("app.github_detail.auto_merge_cancelled_checks", &[("checks", &checks.join(", "))]),
            tr("app.github_detail.nothing_was_merged"),
        ),
        AutoMergeStop::NewCommit { head_sha } => (
            Icon::Conflict,
            GitHubTone::Warning,
            tr_args_string(
                "app.github_detail.auto_merge_cancelled_new_commit",
                &[("sha", &head_sha.get(..7).unwrap_or(head_sha))],
            ),
            again(),
        ),
        AutoMergeStop::ChangesRequested => (
            Icon::Conflict,
            GitHubTone::Warning,
            tr_args_string("app.github_detail.auto_merge_cancelled_changes_requested", &[]),
            again(),
        ),
        AutoMergeStop::Conflicts { base } => (
            Icon::Conflict,
            GitHubTone::Danger,
            tr_args_string("app.github_detail.auto_merge_cancelled_conflicts", &[("base", base)]),
            tr("app.github_detail.they_must_be_resolved_before_it_can_be_m"),
        ),
        AutoMergeStop::Refused { why } => (
            Icon::Close,
            GitHubTone::Danger,
            tr_args_string("app.github_detail.auto_merge_cancelled", &[]),
            why.clone().into(),
        ),
        AutoMergeStop::Unknown => (
            Icon::Close,
            GitHubTone::Danger,
            tr_args_string("app.github_detail.auto_merge_cancelled", &[]),
            tr("app.github_detail.nothing_was_merged"),
        ),
    };
    gh_status(glyph, tone, says, Some(then))
}

/// That the pull request merges by itself: how, at which commit, and what that takes.
pub(super) fn agreed_status(host: Host, agreed: &AutoMerge, base: &str) -> View {
    let how = format!("{} {base}", method_into(agreed.method));
    let sha = agreed.head_sha.get(..7).unwrap_or(&agreed.head_sha);
    let awake = tr_args("app.github_detail.computer_must_stay_awake", &[("computer", &host.computer_name())]);
    gh_status(
        Icon::Arc,
        GitHubTone::Accent,
        tr("app.github_detail.merges_when_checks_pass"),
        Some(format!("{how} \u{b7} {sha} \u{b7} {awake}").into()),
    )
}

pub(super) fn cancel_button(host: Host, session: SessionId, number: u64) -> impl IntoElement {
    let asked = asked(host);
    let session = stored(session);
    let cancel = move || {
        if untracked(asked).is_some() {
            return false;
        }
        act(host, GitHubAct::AutoMerge, Call::GitHubCancelAutoMerge { session: session.get(), number });
        true
    };
    button(Variant::Default, Size::Sm, Tr("app.github_detail.cancel_auto_merge"))
        .disabled(move || asked().is_some())
        .on_press(move || {
            let _ = cancel();
        })
        .nav_focus_in_scope_when(3, 10, true, move || asked().is_none(), cancel)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::github::pulls_tests::session;

    fn watching(id: &str, watch: PrWatchState) -> SessionSummary {
        SessionSummary { id: SessionId(id.into()), pr_watch: Some(watch), ..session() }
    }

    #[test]
    fn a_pull_request_is_merged_by_the_session_that_waits_or_a_linked_one_that_is_free() {
        let url = |n: u64| format!("https://github.com/ada/icebow/pull/{n}");
        let agreed = AutoMerge { head_sha: "abc1234".into(), method: MergeMethod::Squash };
        let watch = |n: u64, auto_merge| PrWatchState { number: n, url: url(n), auto_merge, ..Default::default() };
        let linked_sessions = vec![SessionId("busy".into()), SessionId("free".into())];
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
}
