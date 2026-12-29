//! How the pull request or issue shown stands, in a few words each: its review, its checks, whether
//! it conflicts, and what is still open in it.

use icebow_proto::{CheckItem, CheckRollup, IssueSummary, Mergeability, PullDetail, PullSummary, ReviewDecision};
use nsh_core::prelude::*;

use super::super::{
    standing::{is_open, issue_tone, moved_since_review, pr_glyph_tone},
    state::check_sort_rank,
};
use crate::{
    i18n::{tr, tr_args, tr_args_string},
    ui::{GhFact, GitHubTone, Icon},
};

/// What the facts of a pull request are read from: the whole of it, or while that is on its way what
/// the list says.
pub(super) fn of_pull(pull: &PullDetail) -> Vec<GhFact> {
    let unresolved = pull.threads.iter().filter(|thread| !thread.resolved).count();
    let to_come = || {
        let says = tr("app.github_detail.waiting_for_checks_to_start");
        GhFact::new(Icon::Arc, GitHubTone::Warning, says).leads_to("checks")
    };
    let checks = Checks::of(&pull.checks).map(Checks::fact).or_else(|| pull.checks_to_come.then(to_come));
    facts(&pull.summary, checks, unresolved)
}

pub(super) fn of_listed_pull(pull: &PullSummary) -> Vec<GhFact> {
    facts(pull, rollup(pull.checks), 0)
}

pub(super) fn of_issue(issue: &IssueSummary) -> Vec<GhFact> {
    let says = if is_open(&issue.state) { tr("app.github_detail.open") } else { tr("app.github_list.closed") };
    vec![GhFact::new(Icon::Issue, issue_tone(&issue.state), says)]
}

fn facts(pull: &PullSummary, checks: Option<GhFact>, unresolved: usize) -> Vec<GhFact> {
    let base = || [("base", &pull.base_branch as &dyn std::fmt::Display)];
    if !is_open(&pull.state) {
        let (glyph, tone) = pr_glyph_tone(&pull.state, false);
        let says = if pull.state.eq_ignore_ascii_case("merged") {
            tr_args("app.github_detail.merged_into_base", &base())
        } else {
            tr("app.github_list.closed")
        };
        return vec![GhFact::new(glyph, tone, says)];
    }
    let mut facts = vec![review(pull)];
    if moved_since_review(pull) {
        let says = tr("app.github_detail.new_commits_since_your_review");
        facts.push(GhFact::new(Icon::Refresh, GitHubTone::Accent, says));
    }
    facts.extend(checks);
    facts.push(match pull.mergeable {
        Mergeability::Mergeable => {
            let says = tr_args("app.github_detail.no_conflicts_with_base", &base());
            GhFact::new(Icon::Check, GitHubTone::Success, says)
        }
        Mergeability::Conflicting => {
            let says = tr_args("app.github_detail.conflicts_with_base", &base());
            GhFact::new(Icon::Conflict, GitHubTone::Danger, says)
        }
        Mergeability::Unknown => {
            let says = tr_args("app.github_detail.conflicts_with_base_not_known_yet", &base());
            GhFact::new(Icon::Arc, GitHubTone::Neutral, says)
        }
    });
    if unresolved > 0 {
        let says = if unresolved == 1 {
            tr("app.github_detail.one_unresolved_comment")
        } else {
            tr_args("app.github_detail.unresolved_comments_n", &[("n", &unresolved)])
        };
        facts.push(GhFact::new(Icon::Comment, GitHubTone::Warning, says));
    }
    facts
}

fn review(pull: &PullSummary) -> GhFact {
    let (glyph, tone, says) = if pull.draft {
        (Icon::Edit, GitHubTone::Neutral, "app.github_detail.draft")
    } else {
        match pull.review_decision {
            ReviewDecision::Approved => (Icon::Check, GitHubTone::Success, "app.github_detail.approved"),
            ReviewDecision::ChangesRequested => {
                (Icon::Conflict, GitHubTone::Danger, "app.github_detail.changes_requested")
            }
            ReviewDecision::ReviewRequired => (Icon::Eye, GitHubTone::Warning, "app.github_detail.waiting_for_review"),
            ReviewDecision::None | ReviewDecision::Unknown => {
                (Icon::Minus, GitHubTone::Neutral, "app.github_detail.no_review_required")
            }
        }
    };
    GhFact::new(glyph, tone, tr(says))
}

fn rollup(checks: CheckRollup) -> Option<GhFact> {
    let (glyph, tone, says) = match checks {
        CheckRollup::None | CheckRollup::Unknown => return None,
        CheckRollup::Failed => (Icon::Conflict, GitHubTone::Danger, "app.screens_github.checks_failed"),
        CheckRollup::Pending => (Icon::Arc, GitHubTone::Warning, "app.github_list.checks_running"),
        CheckRollup::AwaitingApproval => (Icon::Eye, GitHubTone::Warning, "app.screens_github.needs_approval"),
        CheckRollup::Passed => (Icon::Check, GitHubTone::Success, "app.screens_github.checks_passed"),
    };
    Some(GhFact::new(glyph, tone, tr(says)))
}

/// How the checks of a pull request stand together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Checks {
    pub(super) glyph: Icon,
    pub(super) tone: GitHubTone,
    pub(super) says: SharedString,
    pub(super) then: Option<SharedString>,
}

impl Checks {
    pub(super) fn of(checks: &[CheckItem]) -> Option<Self> {
        let total = checks.len();
        let ranked = |rank| checks.iter().filter(|check| check_sort_rank(check) == rank).count();
        let (failed, awaiting, running, passed) = (ranked(0), ranked(1), ranked(2), ranked(3));
        let noun = |n: usize| tr(if n == 1 { "app.github_detail.check" } else { "app.github_detail.checks_noun" });
        let says = |key: &str, name: &'static str, n: usize, of: usize| -> SharedString {
            tr_args_string(key, &[(name, &n), ("total", &total), ("noun", &noun(of))]).into()
        };
        let (glyph, tone, says) = if total == 0 {
            return None;
        } else if failed > 0 {
            let says = says("app.github_detail.failed_of_total_noun_failed", "failed", failed, total);
            (Icon::Conflict, GitHubTone::Danger, says)
        } else if awaiting > 0 {
            let says = says("app.github_detail.awaiting_noun_awaiting_approval", "awaiting", awaiting, awaiting);
            (Icon::Eye, GitHubTone::Warning, says)
        } else if running > 0 {
            let says = says("app.github_detail.running_of_total_noun_running", "running", running, total);
            (Icon::Arc, GitHubTone::Warning, says)
        } else if passed > 0 {
            (Icon::Check, GitHubTone::Success, says("app.github_detail.all_total_noun_passed", "passed", passed, total))
        } else {
            let says = says("app.github_detail.total_noun_completed", "passed", passed, total);
            (Icon::Check, GitHubTone::Neutral, says)
        };
        let then = (failed > 0 && running > 0)
            .then(|| tr_args("app.github_detail.running_still_running", &[("running", &running)]));
        Some(Self { glyph, tone, says, then })
    }

    fn fact(self) -> GhFact {
        let says = match self.then {
            Some(then) => format!("{} \u{b7} {then}", self.says).into(),
            None => self.says,
        };
        GhFact::new(self.glyph, self.tone, says).leads_to("checks")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(status: &str, conclusion: &str) -> CheckItem {
        CheckItem { status: status.into(), conclusion: conclusion.into(), ..CheckItem::default() }
    }

    fn said(pull: &PullDetail) -> Vec<String> {
        of_pull(pull).into_iter().map(|fact| fact.says.to_string()).collect()
    }

    #[test]
    fn a_pull_request_says_its_review_checks_and_conflicts_until_it_is_merged() {
        let mut pull = PullDetail {
            summary: PullSummary {
                state: "open".into(),
                base_branch: "main".into(),
                head_sha: "new".into(),
                mergeable: Mergeability::Mergeable,
                review_decision: ReviewDecision::ReviewRequired,
                ..PullSummary::default()
            },
            checks: vec![check("completed", "failure"), check("in_progress", ""), check("completed", "success")],
            ..PullDetail::default()
        };
        let failing = "1 of 3 checks failed \u{b7} 1 still running";
        assert_eq!(said(&pull), ["Waiting for a review", failing, "No conflicts with main"]);

        pull.checks.clear();
        pull.summary.reviewed_head_sha = Some("old".into());
        pull.summary.mergeable = Mergeability::Conflicting;
        assert_eq!(said(&pull), ["Waiting for a review", "New commits since your review", "Conflicts with main"]);

        pull.checks_to_come = true;
        assert_eq!(said(&pull)[2], "Waiting for checks to start\u{2026}", "rather than nothing of them");

        pull.summary.state = "merged".into();
        assert_eq!(said(&pull), ["Merged into main"]);
    }
}
