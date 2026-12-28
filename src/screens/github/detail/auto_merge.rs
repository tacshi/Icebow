//! A pull request that merges by itself once its checks pass: how it will be merged, and why that was
//! given up.

use icebow_proto::{AutoMerge, AutoMergeStop, MergeMethod};
use nsh_core::prelude::*;

use crate::{
    host::Host,
    i18n::{tr, tr_args, tr_args_string},
    ui::{GitHubTone, Icon, gh_status},
};

/// `Squash into main`.
pub(super) fn method_into(method: MergeMethod, base: &str) -> SharedString {
    let key = match method {
        MergeMethod::Squash => "app.github_detail.squash_into",
        MergeMethod::Merge => "app.github_detail.merge_into",
        MergeMethod::Rebase => "app.github_detail.rebase_onto",
    };
    tr_args(key, &[("base", &base)])
}

/// Why the last merge set was given up.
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
    let how = method_into(agreed.method, base);
    let sha = agreed.head_sha.get(..7).unwrap_or(&agreed.head_sha);
    let awake = tr_args("app.github_detail.computer_must_stay_awake", &[("computer", &host.computer_name())]);
    gh_status(
        Icon::Arc,
        GitHubTone::Accent,
        tr("app.github_detail.merges_when_checks_pass"),
        Some(format!("{how} \u{b7} {sha} \u{b7} {awake}").into()),
    )
}
