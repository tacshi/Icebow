//! The pull requests a session has: those linked to it, checked or watched for it, how each
//! stands, and how to name one among several.

use crate::i18n::{tr, tr_args_string, tr_string};
use icebow_proto::{Ci, CiState, GitHubKind, GitHubLink, Mergeability, SessionSummary};
use nsh_core::prelude::SharedString;

use super::parse_github_repo_slug;
use crate::ui::PullRequestChipStatus;

pub(in crate::screens) fn link_repo_slug(link: &GitHubLink) -> Option<String> {
    if !link.repo.is_empty() { Some(link.repo.clone()) } else { parse_github_repo_slug(&link.url) }
}

pub(in crate::screens) fn pr_matches_link(link: &GitHubLink, number: u64, url: &str) -> bool {
    if link.number != number {
        return false;
    }
    match (link_repo_slug(link).as_deref(), parse_github_repo_slug(url).as_deref()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        _ => true,
    }
}

pub(in crate::screens) fn pr_dedup_key(link: &GitHubLink) -> (String, u64) {
    (link_repo_slug(link).unwrap_or_default().to_ascii_lowercase(), link.number)
}

pub(in crate::screens) fn distinct_repo_slugs(links: &[GitHubLink]) -> Vec<String> {
    let mut slugs: Vec<String> = Vec::new();
    for link in links {
        if let Some(slug) = link_repo_slug(link)
            && !slugs.iter().any(|seen| seen.eq_ignore_ascii_case(&slug))
        {
            slugs.push(slug);
        }
    }
    slugs
}

/// Returns the shortest unambiguous repository label for `link` when `distinct_repos` spans more
/// than one repository (`115Lab`, or `owner/repo` when two repos share the same short name).
pub(in crate::screens) fn disambiguated_repo_name(distinct_repos: &[String], link: &GitHubLink) -> Option<String> {
    if distinct_repos.len() <= 1 {
        return None;
    }
    let slug = link_repo_slug(link)?;
    let short = slug.rsplit_once('/').map_or(slug.as_str(), |(_, name)| name);
    let collides = distinct_repos.iter().any(|other| {
        !other.eq_ignore_ascii_case(&slug)
            && other.rsplit_once('/').map_or(other.as_str(), |(_, name)| name).eq_ignore_ascii_case(short)
    });
    Some(if collides { slug } else { short.to_owned() })
}

pub(in crate::screens) fn pr_label_prefix(prs: &[GitHubLink], pr: &GitHubLink) -> String {
    let repos = distinct_repo_slugs(prs);
    match disambiguated_repo_name(&repos, pr) {
        Some(repo) => format!("{repo} #{}", pr.number),
        None => format!("PR #{}", pr.number),
    }
}

/// Short PR identifier for rows inside a folded PR picker whose header already states pull
/// requests (`#876`, or `Icebow #876` when the session spans multiple repositories).
pub(in crate::screens) fn pr_row_prefix(prs: &[GitHubLink], pr: &GitHubLink) -> String {
    let repos = distinct_repo_slugs(prs);
    match disambiguated_repo_name(&repos, pr) {
        Some(repo) => format!("{repo} #{}", pr.number),
        None => format!("#{}", pr.number),
    }
}

/// Stable string key matching [`pr_dedup_key`] for keyed UI rows and pick callbacks.
pub(in crate::screens) fn pr_item_key(pr: &GitHubLink) -> SharedString {
    let (repo, num) = pr_dedup_key(pr);
    SharedString::from(format!("{repo}#{num}"))
}

/// Partitions linked PRs into `(open, finished)` in their original order so active PRs always
/// lead and historical merged/closed PRs stay separate.
pub(in crate::screens) fn split_under_line_prs(
    session: &SessionSummary,
    prs: &[GitHubLink],
) -> (Vec<GitHubLink>, Vec<GitHubLink>) {
    let mut open = Vec::new();
    let mut finished = Vec::new();
    for pr in prs {
        if is_finished(session, pr) {
            finished.push(pr.clone());
        } else {
            open.push(pr.clone());
        }
    }
    (open, finished)
}

/// All pull requests linked to the session, in order, plus any active checked or watched pull
/// request not yet linked.
pub(in crate::screens) fn pull_requests(session: &SessionSummary) -> Vec<GitHubLink> {
    let mut all: Vec<GitHubLink> = Vec::new();
    for link in session.links.iter().filter(|link| link.kind == GitHubKind::PullRequest) {
        let key = pr_dedup_key(link);
        if !all.iter().any(|seen| pr_dedup_key(seen) == key) {
            all.push(link.clone());
        }
    }
    if let Some(pr) = session.ci.as_ref().and_then(|ci| ci.pr.as_ref())
        && !all.iter().any(|seen| pr_matches_link(seen, pr.number, &pr.url))
    {
        all.push(GitHubLink {
            kind: GitHubKind::PullRequest,
            number: pr.number,
            title: String::new(),
            url: pr.url.clone(),
            state: String::new(),
            repo: parse_github_repo_slug(&pr.url).unwrap_or_default(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        });
    }
    if let Some(watch) = session.pr_watch.as_ref()
        && !all.iter().any(|seen| pr_matches_link(seen, watch.number, &watch.url))
    {
        all.push(GitHubLink {
            forge: watch.forge,
            forge_host: watch.forge_host.clone(),
            kind: GitHubKind::PullRequest,
            number: watch.number,
            title: String::new(),
            url: watch.url.clone(),
            state: "open".to_owned(),
            repo: parse_github_repo_slug(&watch.url).unwrap_or_default(),
            head_sha: (!watch.head_sha.is_empty()).then(|| watch.head_sha.clone()),
            draft: false,
        });
    }
    all
}

/// Primary pull request for a session — the one toggled by `ActionId::SessionPr` (`Tap TV`) and
/// shown with an inline shortcut badge when remote/shortcut badges are active. Prefers the latest
/// open pull request over already-merged or closed ones, falling back to the latest linked PR.
pub(in crate::screens) fn primary_pull_request(session: &SessionSummary) -> Option<GitHubLink> {
    let prs = pull_requests(session);
    prs.iter().rev().find(|pr| !is_finished(session, pr)).or_else(|| prs.last()).cloned()
}

/// Whether `session` has at least one pull request that is still open (not merged or closed).
pub(in crate::screens) fn has_open_pull_request(session: &SessionSummary) -> bool {
    pull_requests(session).iter().any(|pr| !is_finished(session, pr))
}

/// Whether `session`'s pull request `pr` is merged or closed.
pub(super) fn is_finished(session: &SessionSummary, pr: &GitHubLink) -> bool {
    is_merged(session, pr) || pr.state.eq_ignore_ascii_case("closed")
}

/// Whether `session`'s pull request `pr` is merged.
pub(super) fn is_merged(session: &SessionSummary, pr: &GitHubLink) -> bool {
    pr.state.eq_ignore_ascii_case("merged")
        || session
            .ci
            .as_ref()
            .filter(|ci| ci.pr.as_ref().is_some_and(|p| pr_matches_link(pr, p.number, &p.url)))
            .is_some_and(|ci| ci.state == CiState::Merged)
}

/// Whether `session`'s pull request `pr` merges by itself once its checks pass.
pub(in crate::screens) fn waits_to_merge(session: &SessionSummary, pr: &GitHubLink) -> bool {
    let watch = session.pr_watch.as_ref().filter(|w| pr_matches_link(pr, w.number, &w.url));
    watch.is_some_and(|w| w.auto_merge.is_some())
}

pub(in crate::screens) fn cached_pr_ci_state(host: crate::host::Host, pr: &GitHubLink) -> Option<CiState> {
    let repo = if !pr.repo.is_empty() {
        pr.repo.clone()
    } else {
        super::state::parse_github_repo_slug(&pr.url).unwrap_or_default()
    };
    let detail = host.github().with(|g| g.known(&repo, GitHubKind::PullRequest, pr.number).cloned())?;
    let icebow_proto::GitHubDetail::Pull(pull) = detail else {
        return None;
    };
    if pull.summary.state.eq_ignore_ascii_case("merged") {
        return Some(CiState::Merged);
    }
    if pull.summary.state.eq_ignore_ascii_case("closed") || pull.checks.is_empty() {
        return None;
    }
    if pull.checks.iter().any(|c| super::state::check_sort_rank(c) == 0) {
        return Some(CiState::Failed);
    }
    if pull.checks.iter().any(|c| matches!(super::state::check_sort_rank(c), 1 | 2)) {
        return Some(CiState::Running);
    }
    if pull.checks.iter().any(|c| super::state::check_sort_rank(c) == 3) {
        return Some(CiState::Passed);
    }
    None
}

pub(in crate::screens) fn pull_request_chip_state(
    session: &SessionSummary,
    pr: &GitHubLink,
) -> (PullRequestChipStatus, String) {
    chip_state_among_with_ci(session, pr, &pull_requests(session), None)
}

pub(in crate::screens) fn pull_request_chip_state_with_ci(
    session: &SessionSummary,
    pr: &GitHubLink,
    detail_ci: Option<CiState>,
) -> (PullRequestChipStatus, String) {
    chip_state_among_with_ci(session, pr, &pull_requests(session), detail_ci)
}

/// How `session`'s pull request `pr` stands, named so as to tell it from the others in `all`.
pub(super) fn chip_state_among(
    session: &SessionSummary,
    pr: &GitHubLink,
    all: &[GitHubLink],
) -> (PullRequestChipStatus, String) {
    chip_state_among_with_ci(session, pr, all, None)
}

fn chip_state_among_with_ci(
    session: &SessionSummary,
    pr: &GitHubLink,
    all: &[GitHubLink],
    detail_ci: Option<CiState>,
) -> (PullRequestChipStatus, String) {
    let prefix = pr_label_prefix(all, pr);
    let standing = pr_standing_with_ci(session, pr, detail_ci, false);
    (standing.status(), standing.chip_label(&prefix))
}

/// Canonical PR state shared by single PR chips, folded PR picker rows, and open-PR rollups so
/// every surface agrees on precedence and copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::screens) enum PrState {
    Merged,
    Closed,
    AutoMerge,
    Conflicts,
    Failed,
    AwaitingApproval,
    Ready,
    Passed,
    Draft,
    Open,
}

/// Standing of one PR (`state` plus whether live checks are currently running on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::screens) struct PrStanding {
    pub state: PrState,
    pub running: bool,
}

impl PrStanding {
    pub(in crate::screens) fn status(self) -> PullRequestChipStatus {
        match self.state {
            PrState::Merged => PullRequestChipStatus::Merged,
            PrState::Closed => PullRequestChipStatus::Closed,
            PrState::Conflicts => PullRequestChipStatus::Conflicts,
            PrState::Failed => PullRequestChipStatus::Failed,
            PrState::AwaitingApproval => PullRequestChipStatus::AwaitingApproval,
            PrState::Ready | PrState::Passed => PullRequestChipStatus::Clear,
            PrState::Draft => PullRequestChipStatus::Draft,
            PrState::AutoMerge | PrState::Open => PullRequestChipStatus::Open,
        }
    }

    pub(in crate::screens) fn detail(self) -> String {
        if self.running && self.state != PrState::AutoMerge {
            return tr_string("common.running");
        }
        match self.state {
            PrState::Merged => tr_string("app.screens_tray.merged"),
            PrState::Closed => tr_string("app.github_pulls.status_closed"),
            PrState::AutoMerge => tr_string("app.github_pulls.status_auto_merge"),
            PrState::Conflicts => tr_string("app.github_pulls.status_conflicts"),
            PrState::Failed => tr_string("app.screens_tray.failed"),
            PrState::AwaitingApproval => tr_string("app.github_pulls.status_awaiting_approval"),
            PrState::Ready => tr_string("app.github_pulls.status_ready"),
            PrState::Passed => tr_string("app.screens_tray.passed"),
            PrState::Draft => tr_string("app.github_pulls.status_draft"),
            PrState::Open => tr_string("app.github_pulls.status_open"),
        }
    }

    fn chip_label(self, prefix: &str) -> String {
        match self.state {
            PrState::Merged => tr_args_string("app.github_pulls.prefix_merged", &[("prefix", &prefix)]),
            PrState::Closed => tr_args_string("app.github_pulls.prefix_closed", &[("prefix", &prefix)]),
            PrState::AutoMerge => tr_args_string("app.github_pulls.prefix_auto_merge", &[("prefix", &prefix)]),
            PrState::Conflicts => tr_args_string("app.github_pulls.prefix_conflicts", &[("prefix", &prefix)]),
            PrState::Failed => tr_args_string("app.github_pulls.prefix_failed", &[("prefix", &prefix)]),
            PrState::AwaitingApproval => {
                tr_args_string("app.github_pulls.prefix_awaiting_approval", &[("prefix", &prefix)])
            }
            PrState::Ready => tr_args_string("app.github_pulls.prefix_ready", &[("prefix", &prefix)]),
            PrState::Passed => tr_args_string("app.github_pulls.prefix_passed", &[("prefix", &prefix)]),
            PrState::Draft => format!("{prefix} \u{b7} {}", tr_string("app.github_pulls.status_draft")),
            PrState::Open => prefix.to_owned(),
        }
    }
}

/// Computes the canonical [`PrStanding`] for `pr` from session link, CI, and watch state.
pub(in crate::screens) fn pr_standing_with_ci(
    session: &SessionSummary,
    pr: &GitHubLink,
    detail_ci: Option<CiState>,
    running: bool,
) -> PrStanding {
    let watch = session.pr_watch.as_ref().filter(|w| pr_matches_link(pr, w.number, &w.url));
    let watch_offer = watch.and_then(|w| w.pending_offer.as_ref());
    let ci_state = session
        .ci
        .as_ref()
        .filter(|ci| ci.pr.as_ref().is_some_and(|p| pr_matches_link(pr, p.number, &p.url)))
        .map(|ci| ci.state)
        .or(detail_ci);
    if pr.state.eq_ignore_ascii_case("merged") || ci_state == Some(CiState::Merged) {
        PrStanding { state: PrState::Merged, running: false }
    } else if pr.state.eq_ignore_ascii_case("closed") {
        PrStanding { state: PrState::Closed, running: false }
    } else if waits_to_merge(session, pr) {
        PrStanding { state: PrState::AutoMerge, running }
    } else if watch.is_some_and(|w| w.conflicts || w.mergeable == Mergeability::Conflicting) {
        PrStanding { state: PrState::Conflicts, running: false }
    } else if ci_state == Some(CiState::Failed) || matches!(watch_offer, Some(icebow_proto::PrOffer::FixCi { .. })) {
        PrStanding { state: PrState::Failed, running: false }
    } else if watch.is_some_and(|w| !w.awaiting_approval.is_empty())
        || matches!(watch_offer, Some(icebow_proto::PrOffer::ChecksAwaitingApproval { .. }))
    {
        PrStanding { state: PrState::AwaitingApproval, running: false }
    } else if running {
        PrStanding { state: PrState::Open, running: true }
    } else if watch.is_some_and(|w| w.ready_to_merge)
        || matches!(watch_offer, Some(icebow_proto::PrOffer::ReadyToMerge { .. }))
    {
        PrStanding { state: PrState::Ready, running: false }
    } else if ci_state == Some(CiState::Passed) {
        PrStanding { state: PrState::Passed, running: false }
    } else if pr.draft {
        PrStanding { state: PrState::Draft, running: false }
    } else {
        PrStanding { state: PrState::Open, running: false }
    }
}

/// Rolls up a folded group of open PRs into its chip status, running state, and short label,
/// surfacing blocking and actionable states (`Conflicts > Failed > Awaiting approval > Running >
/// Ready > Passed > Open > Draft`).
pub(in crate::screens) fn open_prs_group_summary(standings: &[PrStanding]) -> (PullRequestChipStatus, bool, String) {
    let count = standings.len();
    let conflicts = standings.iter().filter(|s| s.state == PrState::Conflicts).count();
    let failed = standings.iter().filter(|s| s.state == PrState::Failed).count();
    let awaiting = standings.iter().filter(|s| s.state == PrState::AwaitingApproval).count();
    let running = standings.iter().filter(|s| s.running).count();
    let ready = standings.iter().filter(|s| s.state == PrState::Ready).count();
    let clear = standings.iter().filter(|s| matches!(s.state, PrState::Ready | PrState::Passed)).count();
    let draft = standings.iter().filter(|s| s.state == PrState::Draft).count();

    if conflicts == 1 {
        (
            PullRequestChipStatus::Conflicts,
            false,
            tr_args_string("app.github_pulls.count_open_prs_one_conflict", &[("count", &count)]),
        )
    } else if conflicts > 1 {
        (
            PullRequestChipStatus::Conflicts,
            false,
            tr_args_string(
                "app.github_pulls.count_open_prs_conflicts",
                &[("count", &count), ("conflicts", &conflicts)],
            ),
        )
    } else if failed == 1 {
        (
            PullRequestChipStatus::Failed,
            false,
            tr_args_string("app.github_pulls.count_open_prs_one_failed", &[("count", &count)]),
        )
    } else if failed > 1 {
        (
            PullRequestChipStatus::Failed,
            false,
            tr_args_string("app.github_pulls.count_open_prs_failed", &[("count", &count), ("failed", &failed)]),
        )
    } else if awaiting > 0 {
        (
            PullRequestChipStatus::AwaitingApproval,
            false,
            tr_args_string("app.github_pulls.count_open_prs_awaiting_approval", &[("count", &count)]),
        )
    } else if running > 0 {
        (
            PullRequestChipStatus::Open,
            true,
            tr_args_string("app.github_pulls.count_open_prs_running", &[("count", &count)]),
        )
    } else if count > 0 && ready == count {
        (
            PullRequestChipStatus::Clear,
            false,
            tr_args_string("app.github_pulls.count_open_prs_ready", &[("count", &count)]),
        )
    } else if ready == 1 {
        (
            PullRequestChipStatus::Clear,
            false,
            tr_args_string("app.github_pulls.count_open_prs_one_ready", &[("count", &count)]),
        )
    } else if ready > 1 {
        (
            PullRequestChipStatus::Clear,
            false,
            tr_args_string("app.github_pulls.count_open_prs_n_ready", &[("count", &count), ("ready", &ready)]),
        )
    } else if count > 0 && clear == count {
        (
            PullRequestChipStatus::Clear,
            false,
            tr_args_string("app.github_pulls.count_open_prs_passed", &[("count", &count)]),
        )
    } else if count > 0 && draft == count {
        (PullRequestChipStatus::Draft, false, tr_args_string("app.github_pulls.count_draft_prs", &[("count", &count)]))
    } else {
        (PullRequestChipStatus::Open, false, tr_args_string("app.github_pulls.count_open_prs", &[("count", &count)]))
    }
}

/// Summarizes a folded group of merged/closed PRs into its chip status, short chip label
/// (`"4 merged"`, `"2 closed"`, or `"4 finished"`), and picker heading.
pub(in crate::screens) fn finished_prs_group_summary(
    session: &SessionSummary,
    finished: &[GitHubLink],
) -> (PullRequestChipStatus, String, SharedString) {
    let count = finished.len();
    let merged = finished.iter().filter(|pr| is_merged(session, pr)).count();
    if merged == count {
        (
            PullRequestChipStatus::Merged,
            tr_args_string("app.github_pulls.count_merged", &[("count", &count)]),
            tr("app.github_pulls.merged_pull_requests"),
        )
    } else if merged == 0 {
        (
            PullRequestChipStatus::Closed,
            tr_args_string("app.github_pulls.count_closed", &[("count", &count)]),
            tr("app.github_pulls.closed_pull_requests"),
        )
    } else {
        (
            PullRequestChipStatus::Merged,
            tr_args_string("app.github_pulls.count_finished", &[("count", &count)]),
            tr("app.github_pulls.finished_pull_requests"),
        )
    }
}

/// Compact newest-first tooltip detail listing PR numbers inside a folded group (`#875, #873, #872`).
pub(in crate::screens) fn pr_group_tooltip_detail(all: &[GitHubLink], group: &[GitHubLink]) -> SharedString {
    group.iter().rev().map(|pr| pr_row_prefix(all, pr)).collect::<Vec<_>>().join(", ").into()
}

/// Whether `pr` is in a state where live running checks should be surfaced instead of suppressed
/// by a higher-priority terminal or blocking state (merged, closed, conflicts, awaiting approval,
/// failed, or already ready to merge).
pub(in crate::screens) fn pr_can_show_running_checks(session: &SessionSummary, pr: &GitHubLink) -> bool {
    let watch = session.pr_watch.as_ref().filter(|w| pr_matches_link(pr, w.number, &w.url));
    let settled_offer = watch.and_then(|w| w.pending_offer.as_ref()).is_some_and(|offer| {
        matches!(
            offer,
            icebow_proto::PrOffer::FixCi { .. }
                | icebow_proto::PrOffer::ChecksAwaitingApproval { .. }
                | icebow_proto::PrOffer::ReadyToMerge { .. }
        )
    });
    !(pr.state.eq_ignore_ascii_case("merged")
        || pr.state.eq_ignore_ascii_case("closed")
        || settled_offer
        || watch.is_some_and(|w| {
            w.conflicts
                || w.mergeable == Mergeability::Conflicting
                || w.ready_to_merge
                || !w.awaiting_approval.is_empty()
        }))
}

pub(in crate::screens) fn running_checks(session: &SessionSummary) -> Option<Ci> {
    let ci = session.ci.as_ref().filter(|ci| ci.state == CiState::Running)?;
    if let Some(ci_pr) = &ci.pr
        && let Some(pr) = pull_requests(session).into_iter().find(|pr| pr_matches_link(pr, ci_pr.number, &ci_pr.url))
    {
        let watch = session.pr_watch.as_ref().filter(|w| pr_matches_link(&pr, w.number, &w.url));
        let settled_offer = watch.and_then(|w| w.pending_offer.as_ref()).is_some_and(|offer| {
            matches!(
                offer,
                icebow_proto::PrOffer::FixCi { .. }
                    | icebow_proto::PrOffer::ChecksAwaitingApproval { .. }
                    | icebow_proto::PrOffer::ReadyToMerge { .. }
            )
        });
        if pr.state.eq_ignore_ascii_case("merged")
            || pr.state.eq_ignore_ascii_case("closed")
            || settled_offer
            || watch.is_some_and(|w| {
                w.conflicts
                    || w.mergeable == Mergeability::Conflicting
                    || w.ready_to_merge
                    || !w.awaiting_approval.is_empty()
            })
        {
            return None;
        }
    }
    Some(ci.clone())
}

#[cfg(test)]
pub(in crate::screens) mod tests {
    use icebow_proto::{PrWatchState, PullRequest, SessionId, SessionState};

    use super::*;

    pub(in crate::screens) fn session() -> SessionSummary {
        SessionSummary {
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
            id: SessionId("w1".into()),
            title: "Tide parser".into(),
            asked: None,
            projects: vec!["tide-tables".into()],
            state: SessionState::Done,
            says: String::new(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 0,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: None,
            role: None,
            team: None,
        }
    }

    pub(in crate::screens) fn ci(state: CiState, pr: Option<u64>) -> Ci {
        let pr = pr.map(|number| PullRequest { number, url: format!("https://example.com/pull/{number}") });
        let (branch, commit, failed, url) = ("main".into(), "abc1234".into(), Vec::new(), String::new());
        Ci { state, branch, commit, failed, url, since_ms: 0, pr }
    }

    #[test]
    fn pull_requests_under_the_line_include_all_linked_prs_plus_unlinked_ci_or_watch_prs() {
        let mut session = session();
        assert!(pull_requests(&session).is_empty());
        session.ci = Some(ci(CiState::Passed, Some(7)));
        assert_eq!(
            pull_requests(&session).into_iter().map(|pr| (pr.number, pr.url)).collect::<Vec<_>>(),
            vec![(7, "https://example.com/pull/7".into())]
        );
        let link = |kind, number| GitHubLink {
            kind,
            number,
            title: String::new(),
            url: format!("https://example.com/pull/{number}"),
            state: "open".into(),
            repo: "o/r".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links =
            vec![link(GitHubKind::PullRequest, 388), link(GitHubKind::PullRequest, 391), link(GitHubKind::Issue, 9)];
        session.ci = Some(ci(CiState::Passed, Some(391)));
        session.pr_watch = Some(PrWatchState { number: 391, ..Default::default() });
        assert_eq!(
            pull_requests(&session).into_iter().map(|pr| pr.number).collect::<Vec<_>>(),
            vec![388, 391],
            "all linked PRs display in order without duplicating ci.pr or pr_watch or including issues"
        );

        // An unlinked watched PR is also included alongside linked PRs.
        session.pr_watch =
            Some(PrWatchState { number: 400, url: "https://example.com/pull/400".into(), ..Default::default() });
        assert_eq!(pull_requests(&session).into_iter().map(|pr| pr.number).collect::<Vec<_>>(), vec![388, 391, 400]);
    }

    #[test]
    fn pull_request_chip_reflects_github_status_icons_and_labels() {
        let mut session = session();
        let mut pr = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 153,
            title: "Fix PR status".into(),
            url: "https://example.com/pull/153".into(),
            state: "open".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        assert_eq!(pull_request_chip_state(&session, &pr), (PullRequestChipStatus::Open, "PR #153".into()));

        pr.draft = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Draft, "PR #153 \u{b7} Draft".into())
        );
        pr.draft = false;

        // Mergeable alone (no git conflicts) must not show a green checkmark before checks pass.
        session.pr_watch = Some(PrWatchState { number: 153, mergeable: Mergeability::Mergeable, ..Default::default() });
        assert_eq!(pull_request_chip_state(&session, &pr), (PullRequestChipStatus::Open, "PR #153".into()));

        pr.draft = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Draft, "PR #153 \u{b7} Draft".into())
        );
        pr.draft = false;

        session.ci = Some(ci(CiState::Passed, Some(153)));
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Clear, "PR #153 \u{b7} Passed".into())
        );

        session.pr_watch.as_mut().unwrap().ready_to_merge = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Clear, "PR #153 \u{b7} Ready".into())
        );

        session.pr_watch.as_mut().unwrap().awaiting_approval = vec!["ci".into()];
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::AwaitingApproval, "PR #153 \u{b7} Awaiting approval".into())
        );

        session.ci = Some(ci(CiState::Failed, Some(153)));
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Failed, "PR #153 \u{b7} Failed".into())
        );

        session.pr_watch.as_mut().unwrap().conflicts = true;
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Conflicts, "PR #153 \u{b7} Conflicts".into())
        );

        pr.state = "closed".into();
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Closed, "PR #153 \u{b7} Closed".into())
        );

        pr.state = "merged".into();
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Merged, "PR #153 \u{b7} Merged".into())
        );
    }

    #[test]
    fn running_checks_chip_yields_to_merged_closed_and_conflicting_pr_states() {
        let mut session = session();
        let pr = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 183,
            title: "Add MCP role config".into(),
            url: "https://example.com/pull/183".into(),
            state: "open".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![pr];
        session.ci = Some(ci(CiState::Running, Some(183)));
        assert!(running_checks(&session).is_some(), "open PR with active CI shows Running");

        session.pr_watch = Some(PrWatchState {
            number: 183,
            conflicts: true,
            mergeable: Mergeability::Conflicting,
            ..Default::default()
        });
        assert!(running_checks(&session).is_none(), "merge conflicts take priority over Running");

        session.pr_watch.as_mut().unwrap().conflicts = false;
        session.pr_watch.as_mut().unwrap().mergeable = Mergeability::Mergeable;
        assert!(running_checks(&session).is_some());

        session.links[0].state = "closed".into();
        assert!(running_checks(&session).is_none(), "closed PR never shows Running");

        session.links[0].state = "merged".into();
        assert!(running_checks(&session).is_none(), "merged PR never shows Running");
    }

    #[test]
    fn a_pull_request_that_merges_by_itself_says_so_while_its_checks_run() {
        let mut session = session();
        session.ci = Some(ci(CiState::Running, Some(7)));
        let auto_merge = Some(icebow_proto::AutoMerge { head_sha: "abc1234".into(), ..Default::default() });
        session.pr_watch = Some(PrWatchState { number: 7, auto_merge, ..Default::default() });
        let pr = primary_pull_request(&session).unwrap();
        assert!(waits_to_merge(&session, &pr));
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Open, "PR #7 \u{b7} Auto-merge".to_owned())
        );
        session.pr_watch.as_mut().unwrap().auto_merge = None;
        assert!(!waits_to_merge(&session, &pr));
    }

    #[test]
    fn pr_watch_fix_ci_offer_stops_running_spinner_and_shows_failed_chip() {
        let mut session = session();
        let pr = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 144,
            title: "Fix W1174 Issues On RockyMac".into(),
            url: "https://github.com/tacshi/Leaflet/pull/144".into(),
            state: "open".into(),
            repo: "tacshi/Leaflet".into(),
            head_sha: Some("abc1234".into()),
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![pr.clone()];
        session.ci = Some(ci(CiState::Running, Some(144)));
        session.pr_watch = Some(PrWatchState {
            number: 144,
            pending_offer: Some(icebow_proto::PrOffer::FixCi {
                failed: vec!["Windows".into()],
                url: "https://github.com/tacshi/Leaflet/actions/runs/1".into(),
            }),
            ..Default::default()
        });

        assert!(running_checks(&session).is_none(), "FixCi offer must stop stale Running chip spinner");
        assert_eq!(
            pull_request_chip_state(&session, &pr),
            (PullRequestChipStatus::Failed, "PR #144 \u{b7} Failed".into())
        );
    }

    #[test]
    fn running_checks_tracks_the_matching_pr_among_multiple_linked_prs() {
        let mut session = session();
        let pr1 = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 388,
            title: "First PR".into(),
            url: "https://example.com/pull/388".into(),
            state: "merged".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        let pr2 = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 391,
            title: "Second PR".into(),
            url: "https://example.com/pull/391".into(),
            state: "open".into(),
            repo: "tacshi/Icebow".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![pr1.clone(), pr2.clone()];

        // Running CI for already-merged older PR #388 must still yield to its merged state even
        // when PR #391 is linked after it.
        session.ci = Some(ci(CiState::Running, Some(388)));
        assert!(running_checks(&session).is_none(), "merged PR #388 must not stay Running behind PR #391");

        // Running CI for open PR #391 stays Running while PR #388 keeps its Merged chip state.
        session.ci = Some(ci(CiState::Running, Some(391)));
        assert_eq!(running_checks(&session).and_then(|c| c.pr).map(|p| p.number), Some(391));
        assert_eq!(
            pull_request_chip_state(&session, &pr1),
            (PullRequestChipStatus::Merged, "PR #388 \u{b7} Merged".into())
        );
    }

    #[test]
    fn multi_repo_pull_requests_disambiguate_labels_and_match_ci_per_repo() {
        let mut session = session();
        let lab = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 150,
            title: "Lab feature".into(),
            url: "https://github.com/tacshi/115Lab/pull/150".into(),
            state: "open".into(),
            repo: "tacshi/115Lab".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        let portkey = GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 3,
            title: "Portkey fix".into(),
            url: "https://github.com/tacshi/Portkey/pull/3".into(),
            state: "open".into(),
            repo: "tacshi/Portkey".into(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };
        session.links = vec![lab.clone(), portkey.clone()];
        session.pr_watch = Some(PrWatchState {
            number: 3,
            url: portkey.url.clone(),
            mergeable: Mergeability::Mergeable,
            ..Default::default()
        });

        assert_eq!(pull_requests(&session).len(), 2);
        assert_eq!(pull_request_chip_state(&session, &lab), (PullRequestChipStatus::Open, "115Lab #150".into()));
        assert_eq!(pull_request_chip_state(&session, &portkey), (PullRequestChipStatus::Open, "Portkey #3".into()));

        // Same PR number across two different repos must stay distinct and never leak CI/watch state.
        let lab_same_num =
            GitHubLink { number: 3, url: "https://github.com/tacshi/115Lab/pull/3".into(), ..lab.clone() };
        session.links = vec![lab_same_num.clone(), portkey.clone()];
        session.ci = Some(Ci {
            state: CiState::Passed,
            branch: "w1412".into(),
            commit: "abc1234".into(),
            failed: Vec::new(),
            url: "https://github.com/tacshi/Portkey/actions/runs/1".into(),
            since_ms: 1,
            pr: Some(PullRequest { number: 3, url: portkey.url.clone() }),
        });
        assert_eq!(pull_requests(&session).len(), 2);
        assert_eq!(pull_request_chip_state(&session, &lab_same_num), (PullRequestChipStatus::Open, "115Lab #3".into()));
        assert_eq!(
            pull_request_chip_state(&session, &portkey),
            (PullRequestChipStatus::Clear, "Portkey #3 \u{b7} Passed".into())
        );

        // Colliding short repo names across owners fall back to full owner/repo slugs.
        let alice = GitHubLink {
            repo: "alice/app".into(),
            url: "https://github.com/alice/app/pull/1".into(),
            number: 1,
            ..lab.clone()
        };
        let bob = GitHubLink {
            repo: "bob/app".into(),
            url: "https://github.com/bob/app/pull/2".into(),
            number: 2,
            ..portkey.clone()
        };
        session.links = vec![alice.clone(), bob.clone()];
        session.ci = None;
        session.pr_watch = None;
        assert_eq!(pull_request_chip_state(&session, &alice), (PullRequestChipStatus::Open, "alice/app #1".into()));
        assert_eq!(pull_request_chip_state(&session, &bob), (PullRequestChipStatus::Open, "bob/app #2".into()));
    }

    #[test]
    fn primary_pull_request_prefers_latest_open_pr_and_falls_back_to_latest() {
        let mut s = session();
        assert!(primary_pull_request(&s).is_none());

        let mk = |number: u64, state: &str| GitHubLink {
            kind: GitHubKind::PullRequest,
            number,
            title: format!("PR {number}"),
            url: format!("https://github.com/org/repo/pull/{number}"),
            state: state.to_owned(),
            repo: "org/repo".to_owned(),
            head_sha: None,
            draft: false,
            ..GitHubLink::default()
        };

        // Older open PR is preferred over a newer merged or closed PR.
        s.links = vec![mk(101, "open"), mk(102, "merged"), mk(103, "closed")];
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(101));

        // Among multiple open PRs, pick the latest open one.
        s.links.push(mk(104, "open"));
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(104));

        // When all linked PRs are merged/closed, fall back to the latest one.
        s.links = vec![mk(201, "merged"), mk(202, "closed")];
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(202));

        // Also recognizes PRs tracked only via pr_watch.
        s.links.clear();
        s.pr_watch = Some(PrWatchState {
            number: 305,
            url: "https://github.com/org/repo/pull/305".to_owned(),
            auto_wake: true,
            head_sha: "abc123".to_owned(),
            mergeable: Mergeability::Mergeable,
            ready_to_merge: true,
            ..PrWatchState::default()
        });
        assert_eq!(primary_pull_request(&s).map(|pr| pr.number), Some(305));
    }

    #[test]
    fn under_line_pr_folding_partitions_open_and_finished_and_rolls_up_worst_status() {
        let mut s = session();
        let mk = |number: u64, state: &str, draft: bool| GitHubLink {
            kind: GitHubKind::PullRequest,
            number,
            title: format!("PR {number}"),
            url: format!("https://github.com/tacshi/Icebow/pull/{number}"),
            state: state.to_owned(),
            repo: "tacshi/Icebow".to_owned(),
            head_sha: None,
            draft,
            ..GitHubLink::default()
        };
        let all = vec![
            mk(871, "merged", false),
            mk(872, "merged", false),
            mk(873, "merged", false),
            mk(875, "merged", false),
            mk(876, "open", false),
        ];
        let (open, finished) = split_under_line_prs(&s, &all);
        assert_eq!(open.iter().map(|p| p.number).collect::<Vec<_>>(), vec![876]);
        assert_eq!(finished.iter().map(|p| p.number).collect::<Vec<_>>(), vec![871, 872, 873, 875]);
        assert_eq!(pr_group_tooltip_detail(&all, &finished), "#875, #873, #872, #871");

        let (status, label, heading) = finished_prs_group_summary(&s, &finished);
        assert_eq!(
            (status, label.as_str(), heading.as_ref()),
            (PullRequestChipStatus::Merged, "4 merged", "Merged pull requests")
        );

        let closed = vec![mk(10, "closed", false), mk(11, "closed", false)];
        let (status, label, heading) = finished_prs_group_summary(&s, &closed);
        assert_eq!(
            (status, label.as_str(), heading.as_ref()),
            (PullRequestChipStatus::Closed, "2 closed", "Closed pull requests")
        );

        let mixed = vec![mk(10, "merged", false), mk(11, "closed", false)];
        let (status, label, heading) = finished_prs_group_summary(&s, &mixed);
        assert_eq!(
            (status, label.as_str(), heading.as_ref()),
            (PullRequestChipStatus::Merged, "2 finished", "Finished pull requests")
        );

        let st = |state, running| PrStanding { state, running };
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Open, false), st(PrState::Open, true)]),
            (PullRequestChipStatus::Open, true, "2 open PRs \u{b7} Running".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Open, true), st(PrState::Failed, false), st(PrState::Ready, false)]),
            (PullRequestChipStatus::Failed, false, "3 open PRs \u{b7} 1 failed".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Failed, false), st(PrState::Failed, false), st(PrState::Open, false)]),
            (PullRequestChipStatus::Failed, false, "3 open PRs \u{b7} 2 failed".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Failed, false), st(PrState::Conflicts, false)]),
            (PullRequestChipStatus::Conflicts, false, "2 open PRs \u{b7} 1 conflict".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Ready, false), st(PrState::Open, false)]),
            (PullRequestChipStatus::Clear, false, "2 open PRs \u{b7} 1 ready".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Ready, false), st(PrState::Ready, false), st(PrState::Open, false)]),
            (PullRequestChipStatus::Clear, false, "3 open PRs \u{b7} 2 ready".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Ready, false), st(PrState::Ready, false)]),
            (PullRequestChipStatus::Clear, false, "2 open PRs \u{b7} Ready".to_owned())
        );
        assert_eq!(
            open_prs_group_summary(&[st(PrState::Draft, false), st(PrState::Draft, false)]),
            (PullRequestChipStatus::Draft, false, "2 draft PRs".to_owned())
        );
        // PR whose session CI marked it Merged falls into finished even before link.state catches up.
        s.ci = Some(ci(CiState::Merged, Some(876)));
        let (open, finished) = split_under_line_prs(&s, &all);
        assert!(open.is_empty());
        assert_eq!(finished.len(), 5);
    }
}
