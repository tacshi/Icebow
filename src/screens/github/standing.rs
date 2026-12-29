//! How pull requests and issues stand: the group each is listed in, by what it waits for, and the
//! one thing said of it there.

use icebow_proto::{CheckRollup, IssueSummary, Mergeability, PullSummary, ReviewDecision};
use nsh_core::prelude::*;

use crate::{
    host::ForgeAct,
    i18n::{tr, tr_string},
    ui::{GitHubTone, Icon, Ink, ink},
};

/// What a pull request or an issue waits for, in the order they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Group {
    Ready,
    Review,
    Fix,
    Waiting,
    InProgress,
    NotStarted,
    Closed,
}

impl Group {
    pub(super) fn of_pull(pull: &PullSummary) -> Self {
        let blocked = pull.mergeable == Mergeability::Conflicting
            || pull.checks == CheckRollup::Failed
            || pull.review_decision == ReviewDecision::ChangesRequested;
        if !is_open(&pull.state) {
            Self::Closed
        } else if pull.draft {
            Self::Waiting
        } else if blocked {
            Self::Fix
        } else if pull.review_decision == ReviewDecision::ReviewRequired {
            Self::Review
        } else if matches!(pull.checks, CheckRollup::Pending | CheckRollup::AwaitingApproval) {
            Self::Waiting
        } else {
            Self::Ready
        }
    }

    pub(super) fn of_issue(issue: &IssueSummary) -> Self {
        if !is_open(&issue.state) {
            Self::Closed
        } else if issue.linked_sessions.is_empty() {
            Self::NotStarted
        } else {
            Self::InProgress
        }
    }

    pub(super) fn name(self) -> SharedString {
        tr(match self {
            Self::Ready => "app.github_list.ready",
            Self::Review => "app.github_list.needs_review",
            Self::Fix => "app.github_list.needs_fixing",
            Self::Waiting => "app.github_list.waiting",
            Self::InProgress => "app.github_list.in_progress",
            Self::NotStarted => "app.github_list.not_started",
            Self::Closed => "app.github_list.merged_and_closed",
        })
    }

    pub(super) fn paint(self) -> AdaptiveColor {
        match self {
            Self::Ready => GitHubTone::Success.fg(),
            Self::Review => ink(Ink::AttentionText),
            Self::Fix => GitHubTone::Danger.fg(),
            Self::InProgress => ink(Ink::Live),
            Self::Waiting | Self::NotStarted | Self::Closed => GitHubTone::Neutral.fg(),
        }
    }
}

pub(super) fn is_open(state: &str) -> bool {
    state.eq_ignore_ascii_case("open")
}

/// A pull request's glyph in the colour GitHub gives its state: open green, a draft grey, merged
/// purple, closed red. What fails or conflicts is said beside it.
pub(super) fn pr_glyph_tone(state: &str, draft: bool) -> (Icon, GitHubTone) {
    if state.eq_ignore_ascii_case("merged") {
        (Icon::Merged, GitHubTone::Done)
    } else if state.eq_ignore_ascii_case("closed") {
        (Icon::PullRequest, GitHubTone::Danger)
    } else if draft {
        (Icon::PullRequest, GitHubTone::Neutral)
    } else {
        (Icon::PullRequest, GitHubTone::Success)
    }
}

/// An issue's colour as GitHub gives it: open green, closed purple.
pub(super) fn issue_tone(state: &str) -> GitHubTone {
    if state.eq_ignore_ascii_case("open") { GitHubTone::Success } else { GitHubTone::Done }
}

pub(super) fn format_state(state: &str, draft: bool) -> String {
    if draft {
        return tr_string("app.github_detail.draft");
    }
    let lower = state.to_ascii_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Whether what `pull` was reviewed at is no longer its last commit.
pub(super) fn moved_since_review(pull: &PullSummary) -> bool {
    pull.reviewed_head_sha.as_ref().is_some_and(|reviewed| *reviewed != pull.head_sha)
}

/// What a session does on a listed pull request or issue now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AtIt {
    Works,
    Asks,
}

impl AtIt {
    pub(super) fn says(self) -> SharedString {
        tr(match self {
            Self::Works => "app.github_list.session_working",
            Self::Asks => "app.github_list.session_needs_you",
        })
    }

    pub(super) fn paint(self) -> AdaptiveColor {
        ink(match self {
            Self::Works => Ink::Live,
            Self::Asks => Ink::AttentionText,
        })
    }
}

/// The one thing its row says of a pull request or an issue, beside the group it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Flag {
    Doing(ForgeAct),
    Session(AtIt),
    Merged,
    Closed,
    Conflicts,
    ChecksFailed,
    ChangesRequested,
    Draft,
    NewCommits,
    MergesItself,
    ChecksRunning,
    ChecksNeedApproval,
    Label(SharedString),
}

impl Flag {
    /// The most pressing thing about `pull`. `merges_itself` is whether a session waits to merge it.
    pub(super) fn of_pull(pull: &PullSummary, at_it: Option<AtIt>, merges_itself: bool) -> Option<Self> {
        if !is_open(&pull.state) {
            return Some(if pull.state.eq_ignore_ascii_case("merged") { Self::Merged } else { Self::Closed });
        }
        if let Some(at_it) = at_it {
            return Some(Self::Session(at_it));
        }
        let all = [
            (pull.mergeable == Mergeability::Conflicting, Self::Conflicts),
            (pull.checks == CheckRollup::Failed, Self::ChecksFailed),
            (pull.review_decision == ReviewDecision::ChangesRequested, Self::ChangesRequested),
            (pull.draft, Self::Draft),
            (moved_since_review(pull), Self::NewCommits),
            (merges_itself, Self::MergesItself),
            (pull.checks == CheckRollup::Pending, Self::ChecksRunning),
            (pull.checks == CheckRollup::AwaitingApproval, Self::ChecksNeedApproval),
        ];
        all.into_iter().find_map(|(so, flag)| so.then_some(flag))
    }

    pub(super) fn of_issue(issue: &IssueSummary, at_it: Option<AtIt>) -> Option<Self> {
        let label = || issue.labels.first().map(|label| Self::Label(label.clone().into()));
        at_it.map(Self::Session).or_else(label)
    }

    pub(super) fn says(&self) -> SharedString {
        tr(match self {
            Self::Doing(act) => return act.under_way(),
            Self::Label(label) => return label.clone(),
            Self::Session(at_it) => return at_it.says(),
            Self::Merged => "app.github_list.merged",
            Self::Closed => "app.github_list.closed",
            Self::Conflicts => "app.screens_github.conflicts",
            Self::ChecksFailed => "app.screens_github.checks_failed",
            Self::ChangesRequested => "app.github_detail.changes_requested",
            Self::Draft => "app.github_detail.draft",
            Self::NewCommits => "app.screens_github.new_commits",
            Self::MergesItself => "app.github_detail.auto_merge",
            Self::ChecksRunning => "app.github_list.checks_running",
            Self::ChecksNeedApproval => "app.screens_github.needs_approval",
        })
    }

    pub(super) fn paint(&self) -> AdaptiveColor {
        match self {
            Self::Session(at_it) => at_it.paint(),
            Self::Doing(_) | Self::MergesItself => ink(Ink::Live),
            Self::Merged => GitHubTone::Done.fg(),
            Self::Closed | Self::Conflicts | Self::ChecksFailed | Self::ChangesRequested => GitHubTone::Danger.fg(),
            Self::NewCommits => GitHubTone::Accent.fg(),
            Self::ChecksRunning | Self::ChecksNeedApproval => GitHubTone::Warning.fg(),
            Self::Draft | Self::Label(_) => GitHubTone::Neutral.fg(),
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::SessionId;

    use super::*;

    fn open() -> PullSummary {
        PullSummary {
            state: "open".into(),
            head_sha: "new".into(),
            mergeable: Mergeability::Mergeable,
            review_decision: ReviewDecision::Approved,
            checks: CheckRollup::Passed,
            ..PullSummary::default()
        }
    }

    #[test]
    fn a_pull_request_is_ready_once_nothing_keeps_it_from_its_merge() {
        let group = |change: fn(&mut PullSummary)| {
            let mut pull = open();
            change(&mut pull);
            Group::of_pull(&pull)
        };
        assert_eq!(group(|_| {}), Group::Ready);
        assert_eq!(group(|p| p.review_decision = ReviewDecision::None), Group::Ready, "no review is asked for");
        assert_eq!(group(|p| p.checks = CheckRollup::None), Group::Ready, "it has no checks");
        assert_eq!(group(|p| p.mergeable = Mergeability::Unknown), Group::Ready, "no conflict is known");

        assert_eq!(group(|p| p.review_decision = ReviewDecision::ReviewRequired), Group::Review);
        assert_eq!(group(|p| p.checks = CheckRollup::Pending), Group::Waiting);
        assert_eq!(group(|p| p.checks = CheckRollup::AwaitingApproval), Group::Waiting);
        assert_eq!(group(|p| p.mergeable = Mergeability::Conflicting), Group::Fix);
        assert_eq!(group(|p| p.checks = CheckRollup::Failed), Group::Fix);
        assert_eq!(group(|p| p.review_decision = ReviewDecision::ChangesRequested), Group::Fix);
        assert_eq!(group(|p| p.state = "merged".into()), Group::Closed);

        let both = |p: &mut PullSummary| {
            p.review_decision = ReviewDecision::ReviewRequired;
            p.checks = CheckRollup::Pending;
        };
        assert_eq!(group(both), Group::Review, "it can be read while its checks run");
        let draft = |p: &mut PullSummary| {
            p.draft = true;
            p.checks = CheckRollup::Failed;
        };
        assert_eq!(group(draft), Group::Waiting, "whoever drafts it is still at it");
    }

    #[test]
    fn an_issue_is_in_progress_once_a_session_is_linked_to_it() {
        let mut issue = IssueSummary { state: "OPEN".into(), ..IssueSummary::default() };
        assert_eq!(Group::of_issue(&issue), Group::NotStarted);
        issue.linked_sessions.push(SessionId("w1".into()));
        assert_eq!(Group::of_issue(&issue), Group::InProgress);
        issue.state = "closed".into();
        assert_eq!(Group::of_issue(&issue), Group::Closed);
    }

    #[test]
    fn a_row_says_the_most_pressing_thing_and_nothing_of_one_that_is_ready() {
        let mut pull = open();
        assert_eq!(Flag::of_pull(&pull, None, false), None);
        pull.checks = CheckRollup::Pending;
        assert_eq!(Flag::of_pull(&pull, None, false), Some(Flag::ChecksRunning));
        assert_eq!(Flag::of_pull(&pull, None, true), Some(Flag::MergesItself));
        assert_eq!(Flag::MergesItself.says(), "Auto-merge");
        pull.reviewed_head_sha = Some("old".into());
        assert_eq!(Flag::of_pull(&pull, None, true), Some(Flag::NewCommits));
        pull.mergeable = Mergeability::Conflicting;
        assert_eq!(Flag::of_pull(&pull, None, false), Some(Flag::Conflicts));
        assert_eq!(Flag::of_pull(&pull, Some(AtIt::Works), false), Some(Flag::Session(AtIt::Works)));
        pull.state = "merged".into();
        assert_eq!(Flag::of_pull(&pull, Some(AtIt::Works), false), Some(Flag::Merged));
    }
}
