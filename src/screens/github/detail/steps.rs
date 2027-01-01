//! What can be done next with a pull request or an issue, the likeliest first: each has a number key
//! by its place, and those less likely are in a menu beside them.

use icebow_proto::{BranchLeft, CheckItem, IssueSummary, Mergeability, PullDetail, ReviewDecision};

use super::{
    super::{standing::is_open, state::check_sort_rank},
    forge_can,
};

/// What makes merging a pull request now a question of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Doubt {
    Unapproved,
    ChecksFailed,
    ChecksRunning,
    /// The code host lists none yet, and is about to.
    ChecksToCome,
}

impl Doubt {
    pub(super) fn about(pull: &PullDetail) -> Option<Self> {
        let decision = pull.summary.review_decision;
        if matches!(decision, ReviewDecision::ReviewRequired | ReviewDecision::ChangesRequested) {
            Some(Self::Unapproved)
        } else if any_failed(&pull.checks) {
            Some(Self::ChecksFailed)
        } else if any_running(&pull.checks) {
            Some(Self::ChecksRunning)
        } else if pull.checks_to_come {
            Some(Self::ChecksToCome)
        } else {
            None
        }
    }

    /// Whether it may be gone once the checks are done.
    pub(super) fn is_of_checks_to_wait_for(self) -> bool {
        matches!(self, Self::ChecksRunning | Self::ChecksToCome)
    }
}

fn any_failed(checks: &[CheckItem]) -> bool {
    checks.iter().any(|check| check_sort_rank(check) == 0)
}

fn any_running(checks: &[CheckItem]) -> bool {
    checks.iter().any(|check| check_sort_rank(check) == 2)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Goes to the session that is at an issue now. A pull request leaves that to the row of its session.
    OpenSession,
    Work,
    Brainstorm,
    ResolveConflicts,
    FixChecks,
    CarryOn,
    Approve,
    RequestChanges,
    Merge(Option<Doubt>),
    MergeWhenPassed,
    /// No longer merges by itself.
    StopWaiting,
    Review,
    DeleteBranch,
    Revert,
}

impl Step {
    pub(super) fn merges(self) -> bool {
        matches!(self, Self::Merge(_) | Self::MergeWhenPassed)
    }

    /// Whether it tells a session to work on the pull request, without asking anything first.
    fn hands_over(self) -> bool {
        matches!(self, Self::ResolveConflicts | Self::FixChecks | Self::CarryOn)
    }
}

/// How the sessions here stand to a pull request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Around {
    /// One is at it now.
    pub(super) at_it: bool,
    /// One waits to merge it.
    pub(super) waits: bool,
    /// One could wait to merge it.
    pub(super) can_wait: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Steps {
    pub(super) row: Vec<Step>,
    pub(super) more: Vec<Step>,
}

impl Steps {
    fn new(row: Vec<Step>, mut more: Vec<Step>) -> Self {
        more.retain(|step| !row.contains(step));
        Self { row, more }
    }

    pub(super) fn any(&self, is: impl Fn(Step) -> bool) -> bool {
        self.row.iter().chain(&self.more).any(|step| is(*step))
    }

    pub(super) fn of_issue(issue: &IssueSummary, at_it: bool) -> Self {
        let first = if at_it { Step::OpenSession } else { Step::Work };
        let more = if is_open(&issue.state) { vec![Step::Work] } else { Vec::new() };
        Self::new(vec![first, Step::Brainstorm], more)
    }

    pub(super) fn of_pull(pull: &PullDetail, around: Around) -> Self {
        if is_open(&pull.summary.state) {
            return Self::of_open_pull(pull, around);
        }
        let mut row = Vec::new();
        if pull.summary.state.eq_ignore_ascii_case("merged") {
            if pull.branch == BranchLeft::Deletable {
                row.push(Step::DeleteBranch);
            }
            if forge_can(pull, |can| can.revert_pr) {
                row.push(Step::Revert);
            }
        } else {
            row.push(Step::CarryOn);
        }
        Self::new(row, Vec::new())
    }

    fn of_open_pull(pull: &PullDetail, around: Around) -> Self {
        let of = &pull.summary;
        let doubt = Doubt::about(pull);
        let conflicts = of.mergeable == Mergeability::Conflicting;
        let failed = any_failed(&pull.checks);
        let can_merge = !of.draft && !conflicts && !of.head_sha.is_empty() && !around.waits;
        let can_wait = can_merge && around.can_wait && doubt.is_some_and(Doubt::is_of_checks_to_wait_for);

        let next = if around.waits {
            Step::StopWaiting
        } else if conflicts {
            Step::ResolveConflicts
        } else if failed {
            Step::FixChecks
        } else if !can_merge || of.review_decision == ReviewDecision::ChangesRequested {
            Step::CarryOn
        } else if of.review_decision == ReviewDecision::ReviewRequired {
            if pull.own { Step::CarryOn } else { Step::Approve }
        } else if can_wait {
            Step::MergeWhenPassed
        } else {
            Step::Merge(doubt)
        };
        let row = if around.at_it && next.hands_over() {
            // The session may be doing that already, so what asks something first takes its place.
            if pull.own { vec![Step::Review, Step::CarryOn] } else { vec![Step::RequestChanges, Step::Review] }
        } else {
            let answer = if pull.own { Step::CarryOn } else { Step::RequestChanges };
            let answer = Some(answer).filter(|answer| *answer != next);
            [Some(next), answer, Some(Step::Review)].into_iter().flatten().collect()
        };

        let more = [
            (around.waits, Step::StopWaiting),
            (conflicts, Step::ResolveConflicts),
            (failed && !conflicts, Step::FixChecks),
            (true, Step::CarryOn),
            (!pull.own && of.review_decision != ReviewDecision::Approved, Step::Approve),
            (can_wait, Step::MergeWhenPassed),
            (can_merge, Step::Merge(doubt)),
        ];
        Self::new(row, more.into_iter().filter_map(|(so, step)| so.then_some(step)).collect())
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{ForgeCapabilities, PullSummary};

    use super::*;

    fn check(status: &str, conclusion: &str) -> CheckItem {
        CheckItem { status: status.into(), conclusion: conclusion.into(), ..CheckItem::default() }
    }

    /// Someone else's, approved, its checks passed.
    fn pull() -> PullDetail {
        PullDetail {
            summary: PullSummary {
                state: "open".into(),
                head_sha: "abc".into(),
                mergeable: Mergeability::Mergeable,
                review_decision: ReviewDecision::Approved,
                ..PullSummary::default()
            },
            checks: vec![check("completed", "success")],
            capabilities: ForgeCapabilities::github(),
            ..PullDetail::default()
        }
    }

    fn steps(around: Around, change: impl Fn(&mut PullDetail)) -> Steps {
        let mut pull = pull();
        change(&mut pull);
        Steps::of_pull(&pull, around)
    }

    #[test]
    fn the_first_step_is_what_the_pull_request_waits_for() {
        let first = |change: fn(&mut PullDetail)| steps(Around::default(), change).row[0];
        assert_eq!(first(|_| {}), Step::Merge(None));
        assert_eq!(first(|p| p.summary.review_decision = ReviewDecision::None), Step::Merge(None));
        assert_eq!(first(|p| p.summary.review_decision = ReviewDecision::ReviewRequired), Step::Approve);
        assert_eq!(first(|p| p.summary.review_decision = ReviewDecision::ChangesRequested), Step::CarryOn);
        assert_eq!(first(|p| p.summary.mergeable = Mergeability::Conflicting), Step::ResolveConflicts);
        assert_eq!(first(|p| p.checks = vec![check("completed", "failure")]), Step::FixChecks);
        assert_eq!(first(|p| p.summary.draft = true), Step::CarryOn);
        assert_eq!(first(|p| p.checks = vec![check("in_progress", "")]), Step::Merge(Some(Doubt::ChecksRunning)));
        assert_eq!(first(|p| p.summary.state = "closed".into()), Step::CarryOn);
    }

    #[test]
    fn a_session_that_waits_to_merge_it_comes_first() {
        let running = |p: &mut PullDetail| p.checks = vec![check("in_progress", "")];
        let can_wait = Around { can_wait: true, ..Around::default() };
        assert_eq!(steps(can_wait, running).row[0], Step::MergeWhenPassed);
        assert!(steps(can_wait, running).more.contains(&Step::Merge(Some(Doubt::ChecksRunning))), "or merged now");
        assert_eq!(steps(can_wait, |_| {}).row[0], Step::Merge(None), "there is nothing to wait for");
        let to_come = |p: &mut PullDetail| (p.checks, p.checks_to_come) = (Vec::new(), true);
        assert_eq!(steps(can_wait, to_come).row[0], Step::MergeWhenPassed, "checks about to start are waited for");
        assert_eq!(steps(Around::default(), to_come).row[0], Step::Merge(Some(Doubt::ChecksToCome)));

        let waits = Around { waits: true, ..Around::default() };
        assert_eq!(steps(waits, running).row[0], Step::StopWaiting);
        assert!(!steps(waits, running).any(Step::merges), "it merges already");
        let own_waits = steps(waits, |p| {
            running(p);
            p.own = true;
        });
        assert_eq!(own_waits.row, [Step::StopWaiting, Step::CarryOn, Step::Review]);
        assert!(own_waits.more.is_empty(), "no overflow menu when every action is on the row");
    }

    #[test]
    fn a_session_at_it_is_not_told_first_of_all_to_do_what_it_may_be_doing() {
        let at_it = Around { at_it: true, ..Around::default() };
        type Change = fn(&mut PullDetail);
        let changes: [(Change, Step); 3] = [
            (|p| p.summary.mergeable = Mergeability::Conflicting, Step::ResolveConflicts),
            (|p| p.checks = vec![check("completed", "failure")], Step::FixChecks),
            (|p| p.summary.draft = true, Step::CarryOn),
        ];
        for (change, step) in changes {
            let own = |around| {
                steps(around, |p| {
                    change(p);
                    p.own = true;
                })
            };
            assert_eq!(own(Around::default()).row[0], step);
            assert_eq!(own(at_it).row, [Step::Review, Step::CarryOn]);
            assert_eq!(steps(at_it, change).row, [Step::RequestChanges, Step::Review]);
            assert!(own(at_it).any(|s| s == step) && steps(at_it, change).any(|s| s == step), "it can still be told");
        }
        assert_eq!(steps(at_it, |_| {}).row[0], Step::Merge(None), "merging asks first");
    }

    #[test]
    fn whoever_opened_it_is_asked_neither_to_approve_it_nor_to_request_changes() {
        let unreviewed = |p: &mut PullDetail| p.summary.review_decision = ReviewDecision::ReviewRequired;
        let theirs = steps(Around::default(), unreviewed);
        assert_eq!(theirs.row, [Step::Approve, Step::RequestChanges, Step::Review]);
        assert!(theirs.more.contains(&Step::Merge(Some(Doubt::Unapproved))));

        let own = steps(Around::default(), |p| {
            unreviewed(p);
            p.own = true;
        });
        assert_eq!(own.row, [Step::CarryOn, Step::Review], "carrying on is offered once");
        assert!(!own.any(|step| matches!(step, Step::Approve | Step::RequestChanges)));
        assert!(own.any(Step::merges), "it can still be merged without approval");
    }

    #[test]
    fn a_draft_or_one_that_conflicts_cannot_be_merged() {
        assert!(!steps(Around::default(), |p| p.summary.draft = true).any(Step::merges));
        assert!(!steps(Around::default(), |p| p.summary.mergeable = Mergeability::Conflicting).any(Step::merges));
    }

    #[test]
    fn a_merged_one_offers_what_is_left_to_do() {
        let merged = |branch, revert_pr| {
            steps(Around::default(), |p| {
                p.summary.state = "merged".into();
                p.branch = branch;
                p.capabilities.revert_pr = revert_pr;
            })
        };
        assert_eq!(merged(BranchLeft::Deletable, true).row, [Step::DeleteBranch, Step::Revert]);
        assert_eq!(merged(BranchLeft::Deleted, true).row, [Step::Revert]);
        assert_eq!(merged(BranchLeft::Deleted, false).row, []);
    }

    #[test]
    fn an_issue_is_worked_on_or_its_session_opened() {
        let issue = IssueSummary { state: "open".into(), ..IssueSummary::default() };
        let open = Steps::of_issue(&issue, false);
        assert_eq!(open.row, [Step::Work, Step::Brainstorm]);
        assert!(open.more.is_empty());
        let taken = Steps::of_issue(&issue, true);
        assert_eq!(taken.row, [Step::OpenSession, Step::Brainstorm]);
        assert_eq!(taken.more, [Step::Work]);
    }
}
