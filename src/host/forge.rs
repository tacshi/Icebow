//! What is known of the pull requests and issues on a host's code hosts: those listed, the one
//! opened, and what is under way on them.

use std::collections::HashMap;

use icebow_client::ForgeItem;
use icebow_proto::{
    Call, CheckRollup, GitHubDetail, GitHubKind, GitHubList, IssueSummary, Mergeability, ProjectId, PullFile,
    PullSummary, ReviewDecision,
};
use nsh_core::prelude::*;

use crate::i18n::{tr, tr_args};

/// What a pull request or an issue waits for, in the order they are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ForgeGroup {
    Ready,
    Review,
    Fix,
    Waiting,
    InProgress,
    NotStarted,
    Closed,
}

impl ForgeGroup {
    pub(crate) fn of_pull(pull: &PullSummary) -> Self {
        let blocked = pull.mergeable == Mergeability::Conflicting
            || pull.checks == CheckRollup::Failed
            || pull.review_decision == ReviewDecision::ChangesRequested;
        if !pull.state.eq_ignore_ascii_case("open") {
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

    pub(crate) fn of_issue(issue: &IssueSummary) -> Self {
        if !issue.state.eq_ignore_ascii_case("open") {
            Self::Closed
        } else if issue.linked_sessions.is_empty() {
            Self::NotStarted
        } else {
            Self::InProgress
        }
    }
}

/// What is asked to be done to a pull request or an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ForgeAct {
    Merge,
    /// To merge by itself once checks pass, or no longer to.
    AutoMerge,
    Approve,
    RequestChanges,
    DeleteBranch,
    Revert,
    Comment,
}

impl ForgeAct {
    /// What to say while it is under way.
    pub(crate) fn under_way(self) -> SharedString {
        tr(match self {
            Self::Merge => "app.github_detail.merging",
            Self::AutoMerge => "common.saving",
            Self::Approve => "app.forge_acts.approving",
            Self::RequestChanges => "app.forge_acts.requesting_changes",
            Self::DeleteBranch => "app.github_detail.deleting_branch",
            Self::Revert => "app.github_detail.reverting",
            Self::Comment => "app.github_view.posting",
        })
    }

    /// What to say once it is done and what it was done to is no longer shown.
    pub(super) fn done(self, number: u64) -> Option<SharedString> {
        let key = match self {
            Self::Merge => "app.forge_acts.merged",
            Self::Approve => "app.forge_acts.approved",
            Self::RequestChanges => "app.forge_acts.requested_changes",
            Self::DeleteBranch => "app.forge_acts.deleted_branch",
            Self::Revert => "app.forge_acts.reverted",
            Self::Comment => "app.forge_acts.commented",
            Self::AutoMerge => return None,
        };
        Some(tr_args(key, &[("number", &number)]))
    }
}

/// What an act leads to, left undone when it is refused. It may be done once nothing shows what was
/// acted on any more.
pub(crate) type AfterAct = Box<dyn FnOnce()>;

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct GitHubCache {
    pub list: Option<GitHubList>,
    /// Per-item sort timestamps (`updated_ms` when listed, or when an item last changed group)
    /// keyed by `(repo_lowercase, kind, number)` so detail refreshes hold a row's place within its
    /// group until a new list arrives.
    order_ms: HashMap<(String, GitHubKind, u64), u64>,
    pub detail: Option<GitHubDetail>,
    /// Cached PR/issue details keyed by `(repo_slug_lowercase, kind, number)` for instant switching.
    details: HashMap<(String, GitHubKind, u64), GitHubDetail>,
    /// The item currently targeted by the detail pane, used to ignore stale responses.
    pub detail_target: Option<(String, GitHubKind, u64)>,
    /// The list is on its way; what was listed before stays until it comes.
    pub list_loading: bool,
    /// Last `Call::GitHubList` requested while the GitHub browser is open, so a dropped link can re-ask on reconnect.
    pub list_request: Option<Call>,
    /// Set when `list_loading` was interrupted by a link disconnect.
    pub list_interrupted: bool,
    /// Everyone's list last told, and the call it answers.
    everyones: Option<(Call, GitHubList)>,
    /// Last error returned for `Call::GitHubList`, shown when `list` is `None`.
    pub list_error: Option<String>,
    /// The pull request or issue opened is on its way.
    pub detail_loading: bool,
    /// Last `Call::GitHubDetail` requested for the open detail view, re-issued automatically if the link drops mid-load.
    pub detail_request: Option<Call>,
    /// Set when `detail_loading` was interrupted by a link disconnect.
    pub detail_interrupted: bool,
    /// Last error returned for `Call::GitHubDetail`, shown when `detail` is `None`.
    pub detail_error: Option<String>,
    /// What is under way on its pull requests and issues, shown or not.
    under_way: HashMap<ForgeItem, ForgeAct>,
    /// The pull request opened to revert the one shown, where whoever looks at that one goes next.
    led_to: Option<(ForgeItem, u64)>,
    /// Cached failing CI logs keyed by `(commit_sha, check_name, url)`.
    pub check_logs: HashMap<(String, String, String), String>,
    /// Inline error messages for checks whose logs could not be fetched, keyed by `(commit_sha, check_name, url)`.
    pub check_log_errors: HashMap<(String, String, String), String>,
    /// The check whose failure log is currently being fetched.
    pub check_log_loading: Option<(String, String, String)>,
    /// Cached changed files and diffs for a PR, keyed by `(repo_slug, pr_number, head_sha)`.
    pub pull_files: HashMap<(String, u64, String), Vec<PullFile>>,
    /// Inline error messages when changed files could not be fetched, keyed by `(repo_slug, pr_number, head_sha)`.
    pub pull_files_errors: HashMap<(String, u64, String), String>,
    /// The PR whose changed files are currently being fetched.
    pub pull_files_loading: Option<(String, u64, String)>,
}

/// The `call` for a list, asking for everyone's.
pub(crate) fn everyones(call: &Call) -> Call {
    let mut call = call.clone();
    if let Call::GitHubList { author, .. } = &mut call {
        *author = None;
    }
    call
}

impl GitHubCache {
    /// What was last told of pull request or issue `number` of `repo`, or of any repository when that
    /// is not known.
    pub(crate) fn known(&self, repo: &str, kind: GitHubKind, number: u64) -> Option<&GitHubDetail> {
        let of = |(at, of_kind, of_number): &(String, GitHubKind, u64)| {
            *of_kind == kind && *of_number == number && (repo.is_empty() || at.eq_ignore_ascii_case(repo))
        };
        let kept = self.details.iter().find(|(key, _)| of(key)).map(|(_, detail)| detail);
        kept.or_else(|| self.detail.as_ref().filter(|detail| of(&key_of(detail))))
    }

    /// Sort timestamp for a listed item: held steady from when the list arrived (or when the item
    /// last changed group) so detail refreshes do not jump rows within their group.
    pub(crate) fn order_ms(&self, repo: &str, kind: GitHubKind, number: u64, fallback: u64) -> u64 {
        self.order_ms.get(&(repo.to_ascii_lowercase(), kind, number)).copied().unwrap_or(fallback)
    }

    /// Clears the current list and its held row positions before a different list loads.
    pub(crate) fn clear_list(&mut self) {
        self.list = None;
        self.order_ms.clear();
    }

    /// Takes in how a pull request or an issue stands now, where it is listed and where it is kept.
    fn remember_detail(&mut self, detail: &GitHubDetail) -> (String, GitHubKind, u64) {
        if let Some(list) = &mut self.list
            && let Some(f) = apply_detail(list, detail, |_, _| true)
        {
            let kept = self.order_ms.remove(&f.old_key).unwrap_or(f.old_ms);
            self.order_ms.insert(f.new_key, if f.moved_group { f.new_ms } else { kept });
        }
        let key = key_of(detail);
        if self.details.len() >= 32 && !self.details.contains_key(&key) {
            self.details.clear();
        }
        self.details.insert(key.clone(), detail.clone());
        key
    }

    /// Everyone's list of what is asked for now, whoever's alone that is, if it was told.
    pub(crate) fn everyones_list(&self) -> Option<&GitHubList> {
        let asked = everyones(self.list_request.as_ref()?);
        self.everyones.as_ref().filter(|(of, _)| *of == asked).map(|(_, list)| list)
    }

    /// Takes in the list `asked` for, if it is still the one wanted, keeping any strictly newer detail
    /// already known for a listed item so a lagging list response cannot regress its state or order.
    pub(super) fn listed(&mut self, asked: &Call, mut list: GitHubList) {
        let Some(wanted) = &self.list_request else { return };
        let (shown, of_everyone) = (wanted == asked, everyones(wanted));
        if (shown || *asked == of_everyone) && list.author.is_none() {
            self.everyones = Some((of_everyone, list.clone()));
        }
        if !shown {
            return;
        }
        for detail in self.details.values() {
            apply_detail(&mut list, detail, |listed_ms, fresh_ms| fresh_ms > listed_ms);
        }
        self.order_ms.clear();
        for pull in &list.pulls {
            self.order_ms
                .insert((pull.repo.to_ascii_lowercase(), GitHubKind::PullRequest, pull.number), pull.updated_ms);
        }
        for issue in &list.issues {
            self.order_ms.insert((issue.repo.to_ascii_lowercase(), GitHubKind::Issue, issue.number), issue.updated_ms);
        }
        self.list = Some(list);
        self.list_loading = false;
        self.list_interrupted = false;
        self.list_error = None;
    }

    /// Takes in a pull request or an issue asked for, and shows it if it is still the one opened.
    pub(super) fn told(&mut self, detail: GitHubDetail) {
        let key = self.remember_detail(&detail);
        let opened = self.detail_target.as_ref().is_none_or(|(repo, kind, number)| {
            *kind == key.1 && *number == key.2 && (repo.is_empty() || key.0.is_empty() || *repo == key.0)
        });
        if opened {
            self.detail = Some(detail);
            self.detail_loading = false;
            self.detail_interrupted = false;
            self.detail_error = None;
        }
    }

    /// What is under way on `item`, if anything.
    pub(crate) fn act_on(&self, item: &ForgeItem) -> Option<ForgeAct> {
        self.under_way.get(item).copied()
    }

    /// `act` was asked to be done to `item`.
    pub(super) fn acting(&mut self, item: ForgeItem, act: ForgeAct) {
        self.under_way.insert(item, act);
    }

    /// Whether the detail pane shows `item`.
    pub(crate) fn shows(&self, item: &ForgeItem) -> bool {
        matches!(&self.detail_request, Some(Call::GitHubDetail { project, kind, number })
            if *project == item.project && *kind == item.kind && *number == item.number)
    }

    /// Takes in that what was asked of `on` is over, and `now` as the code host has it since, which
    /// for a revert is the pull request that does it.
    pub(super) fn acted(&mut self, on: &ForgeItem, now: Option<GitHubDetail>) -> Option<ForgeAct> {
        let act = self.under_way.remove(on);
        let Some(now) = now else { return act };
        let key = self.remember_detail(&now);
        let shown = self.shows(on);
        if key.2 != on.number {
            if shown {
                self.led_to = Some((on.clone(), key.2));
            }
            if let GitHubDetail::Pull(opened) = now {
                self.list_opened(&on.project, opened.summary);
            }
        } else if shown {
            self.detail_target = Some(key);
            self.detail = Some(now);
            self.detail_loading = false;
        }
        act
    }

    /// Lists a pull request just opened in `project` first, as its code host would.
    fn list_opened(&mut self, project: &ProjectId, opened: PullSummary) {
        let Some(list) = &mut self.list else { return };
        let of = |p: &PullSummary| p.number == opened.number && p.repo.eq_ignore_ascii_case(&opened.repo);
        if !list.pulls.iter().any(of) {
            self.order_ms
                .insert((opened.repo.to_ascii_lowercase(), GitHubKind::PullRequest, opened.number), opened.updated_ms);
            list.pulls.insert(0, PullSummary { project: Some(project.clone()), ..opened });
        }
    }

    /// The pull request that reverts `item`, just opened while `item` was shown.
    pub(super) fn reverted_by(&self, item: &ForgeItem) -> Option<u64> {
        self.led_to.as_ref().filter(|(on, _)| on == item).map(|(_, number)| *number)
    }

    /// Whoever looked at the pull request reverted has gone on to the one that reverts it.
    pub(super) fn went_on(&mut self) {
        self.led_to = None;
    }

    pub(super) fn waits_for_an_answer(&self) -> bool {
        self.list_loading
            || self.detail_loading
            || !self.under_way.is_empty()
            || self.check_log_loading.is_some()
            || self.pull_files_loading.is_some()
    }

    pub(super) fn reset_on_disconnect(&mut self) {
        // What was under way may have been done: what is shown is asked for again to tell.
        let acting = !std::mem::take(&mut self.under_way).is_empty();
        if self.list_loading || acting {
            self.list_interrupted = true;
        }
        if self.detail_loading || acting {
            self.detail_interrupted = true;
        }
        self.list_loading = false;
        self.detail_loading = false;
        self.check_log_loading = None;
        self.pull_files_loading = None;
    }

    pub(super) fn take_reconnect_calls(&mut self) -> (Option<Call>, Option<Call>) {
        let list = if std::mem::take(&mut self.list_interrupted) {
            if let Some(call) = self.list_request.clone() {
                self.list_loading = true;
                self.list_error = None;
                Some(call)
            } else {
                None
            }
        } else {
            None
        };
        let detail = if std::mem::take(&mut self.detail_interrupted) {
            if let Some(call) = self.detail_request.clone() {
                self.detail_loading = true;
                self.detail_error = None;
                Some(call)
            } else {
                None
            }
        } else {
            None
        };
        (list, detail)
    }
}

fn key_of(detail: &GitHubDetail) -> (String, GitHubKind, u64) {
    match detail {
        GitHubDetail::Pull(p) => (p.summary.repo.to_lowercase(), GitHubKind::PullRequest, p.summary.number),
        GitHubDetail::Issue(i) => (i.summary.repo.to_lowercase(), GitHubKind::Issue, i.summary.number),
    }
}

struct Freshened {
    old_key: (String, GitHubKind, u64),
    new_key: (String, GitHubKind, u64),
    old_ms: u64,
    new_ms: u64,
    moved_group: bool,
}

/// Replaces the listed summary matching `detail` when `accept(listed_ms, fresh_ms)` is true.
fn apply_detail(
    list: &mut GitHubList,
    detail: &GitHubDetail,
    accept: impl FnOnce(u64, u64) -> bool,
) -> Option<Freshened> {
    // A summary without its repository is matched by its number alone.
    let same = |repo: &str, number: u64, of: &str, at: u64| {
        number == at && (repo.is_empty() || of.is_empty() || repo.eq_ignore_ascii_case(of))
    };
    match detail {
        GitHubDetail::Pull(pull) => {
            let fresh = &pull.summary;
            let listed = list.pulls.iter_mut().find(|p| same(&p.repo, p.number, &fresh.repo, fresh.number))?;
            if !accept(listed.updated_ms, fresh.updated_ms) {
                return None;
            }
            let old_key = (listed.repo.to_ascii_lowercase(), GitHubKind::PullRequest, listed.number);
            let old_ms = listed.updated_ms;
            let moved_group = ForgeGroup::of_pull(listed) != ForgeGroup::of_pull(fresh);
            let project = listed.project.take();
            *listed = fresh.clone();
            listed.project = project;
            Some(Freshened {
                old_key,
                new_key: (fresh.repo.to_ascii_lowercase(), GitHubKind::PullRequest, fresh.number),
                old_ms,
                new_ms: fresh.updated_ms,
                moved_group,
            })
        }
        GitHubDetail::Issue(issue) => {
            let fresh = &issue.summary;
            let listed = list.issues.iter_mut().find(|i| same(&i.repo, i.number, &fresh.repo, fresh.number))?;
            if !accept(listed.updated_ms, fresh.updated_ms) {
                return None;
            }
            let old_key = (listed.repo.to_ascii_lowercase(), GitHubKind::Issue, listed.number);
            let old_ms = listed.updated_ms;
            let moved_group = ForgeGroup::of_issue(listed) != ForgeGroup::of_issue(fresh);
            let project = listed.project.take();
            *listed = fresh.clone();
            listed.project = project;
            Some(Freshened {
                old_key,
                new_key: (fresh.repo.to_ascii_lowercase(), GitHubKind::Issue, fresh.number),
                old_ms,
                new_ms: fresh.updated_ms,
                moved_group,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{CheckRollup, Mergeability, PullDetail};

    use icebow_proto::ForgeAuthor;

    use super::*;

    fn item(number: u64) -> ForgeItem {
        ForgeItem { project: ProjectId("p1".into()), kind: GitHubKind::PullRequest, number }
    }

    fn pull(number: u64, state: &str) -> PullSummary {
        PullSummary { number, state: state.into(), repo: "ada/icebow".into(), ..PullSummary::default() }
    }

    fn detail(number: u64, state: &str) -> GitHubDetail {
        GitHubDetail::Pull(Box::new(PullDetail { summary: pull(number, state), ..PullDetail::default() }))
    }

    /// #1 and #2 are being merged, and #2 is shown.
    fn merging() -> GitHubCache {
        let mut cache = GitHubCache {
            list: Some(GitHubList { pulls: vec![pull(1, "open"), pull(2, "open")], ..GitHubList::default() }),
            detail: Some(detail(2, "open")),
            detail_request: Some(Call::GitHubDetail {
                project: ProjectId("p1".into()),
                kind: GitHubKind::PullRequest,
                number: 2,
            }),
            ..GitHubCache::default()
        };
        cache.under_way = HashMap::from([(item(1), ForgeAct::Merge), (item(2), ForgeAct::Merge)]);
        cache
    }

    #[test]
    fn a_list_takes_in_what_the_code_host_told_of_one_of_its_pull_requests_since() {
        let listed = |number, repo: &str| PullSummary {
            number,
            repo: repo.into(),
            state: "open".into(),
            mergeable: Mergeability::Conflicting,
            checks: CheckRollup::Failed,
            ..PullSummary::default()
        };
        let mut list =
            GitHubList { pulls: vec![listed(7, "ada/tides"), listed(12, "ada/tides")], ..GitHubList::default() };
        let merged = PullSummary {
            state: "merged".into(),
            mergeable: Mergeability::Mergeable,
            checks: CheckRollup::Passed,
            ..listed(12, "ada/tides")
        };
        apply_detail(
            &mut list,
            &GitHubDetail::Pull(Box::new(PullDetail { summary: merged.clone(), ..PullDetail::default() })),
            |_, _| true,
        );
        assert_eq!(list.pulls[1], merged);
        assert_eq!(list.pulls[0], listed(7, "ada/tides"), "the others are as they were");

        let elsewhere = PullSummary { state: "closed".into(), ..listed(7, "bob/tides") };
        apply_detail(
            &mut list,
            &GitHubDetail::Pull(Box::new(PullDetail { summary: elsewhere, ..PullDetail::default() })),
            |_, _| true,
        );
        assert_eq!(list.pulls[0].state, "open", "#7 of another repository is not this one");
    }

    #[test]
    fn what_is_done_to_one_pull_request_leaves_the_one_shown_and_what_is_under_way_on_it() {
        let mut cache = merging();
        assert_eq!(cache.acted(&item(1), Some(detail(1, "merged"))), Some(ForgeAct::Merge));
        let states = |cache: &GitHubCache| -> Vec<String> {
            cache.list.as_ref().unwrap().pulls.iter().map(|p| p.state.clone()).collect()
        };
        assert_eq!(states(&cache), ["merged", "open"]);
        assert_eq!(cache.detail, Some(detail(2, "open")));
        assert_eq!((cache.act_on(&item(1)), cache.act_on(&item(2))), (None, Some(ForgeAct::Merge)));

        cache.acted(&item(2), Some(detail(2, "merged")));
        assert_eq!(states(&cache), ["merged", "merged"]);
        assert_eq!(cache.detail, Some(detail(2, "merged")));
    }

    #[test]
    fn a_refusal_frees_only_the_pull_request_refused() {
        let mut cache = merging();
        assert_eq!(cache.acted(&item(1), None), Some(ForgeAct::Merge));
        assert_eq!((cache.act_on(&item(1)), cache.act_on(&item(2))), (None, Some(ForgeAct::Merge)));
    }

    #[test]
    fn github_cache_clears_loading_on_disconnect_and_reissues_interrupted_requests_on_reconnect() {
        let list_call = Call::GitHubList {
            exclude_github: false,
            project: Some(ProjectId("p1".into())),
            kind: GitHubKind::PullRequest,
            state: "open".into(),
            query: String::new(),
            author: None,
        };
        let detail_call =
            Call::GitHubDetail { project: ProjectId("p1".into()), kind: GitHubKind::PullRequest, number: 144 };
        let mut cache = GitHubCache {
            list_loading: true,
            list_request: Some(list_call.clone()),
            detail_loading: true,
            detail_request: Some(detail_call.clone()),
            ..GitHubCache::default()
        };

        cache.reset_on_disconnect();
        assert!(!cache.list_loading, "list_loading must not stay frozen across disconnect");
        assert!(!cache.detail_loading, "detail_loading must not stay frozen across disconnect");
        assert!(cache.list_interrupted && cache.detail_interrupted);

        let (re_list, re_detail) = cache.take_reconnect_calls();
        assert_eq!(re_list, Some(list_call));
        assert_eq!(re_detail, Some(detail_call));
        assert!(cache.list_loading && cache.detail_loading);
        assert!(!cache.list_interrupted && !cache.detail_interrupted);
    }

    #[test]
    fn what_was_under_way_as_the_host_went_away_is_asked_about_once_it_is_back() {
        let mut cache = merging();
        cache.reset_on_disconnect();
        assert_eq!((cache.act_on(&item(1)), cache.act_on(&item(2))), (None, None));
        assert_eq!(cache.take_reconnect_calls(), (None, cache.detail_request.clone()));
    }

    #[test]
    fn a_revert_leads_from_the_pull_request_shown_to_the_one_that_reverts_it() {
        let mut cache = merging();
        cache.acted(&item(1), Some(detail(8, "open")));
        assert_eq!(cache.led_to, None, "#1 is not shown");
        cache.acted(&item(2), Some(detail(9, "open")));
        assert_eq!(cache.led_to, Some((item(2), 9)));
        assert_eq!(cache.detail, Some(detail(2, "open")));
        cache.acted(&item(2), Some(detail(9, "open")));
        let listed: Vec<u64> = cache.list.as_ref().unwrap().pulls.iter().map(|p| p.number).collect();
        assert_eq!(listed, [9, 8, 1, 2], "each new one is listed first, and once");
    }

    #[test]
    fn listed_keeps_strictly_newer_cached_detail_and_matches_repo_case_insensitively() {
        let mut cache = GitHubCache::default();
        let merged = PullSummary {
            number: 155,
            repo: "tacshi/Leaflet".into(),
            state: "merged".into(),
            updated_ms: 2_000,
            ..PullSummary::default()
        };
        cache.told(GitHubDetail::Pull(Box::new(PullDetail { summary: merged.clone(), ..PullDetail::default() })));

        // A lagging list response with older updated_ms (and different repo casing) cannot regress #155.
        let lagging = PullSummary {
            number: 155,
            repo: "tacshi/leaflet".into(),
            state: "open".into(),
            updated_ms: 1_000,
            project: Some(ProjectId("p-leaflet".into())),
            ..PullSummary::default()
        };
        cache.list_request = Some(list_of(GitHubKind::PullRequest, None));
        cache.listed(&list_of(GitHubKind::PullRequest, None), of(vec![lagging]));
        let kept = &cache.list.as_ref().unwrap().pulls[0];
        assert_eq!(kept.state, "merged");
        assert_eq!(kept.updated_ms, 2_000);
        assert_eq!(kept.project, Some(ProjectId("p-leaflet".into())));

        // A newer list response wins over the older cached detail.
        let newer = PullSummary {
            number: 155,
            repo: "tacshi/leaflet".into(),
            state: "merged".into(),
            title: "Updated".into(),
            updated_ms: 3_000,
            project: Some(ProjectId("p-leaflet".into())),
            ..PullSummary::default()
        };
        cache.listed(&list_of(GitHubKind::PullRequest, None), of(vec![newer]));
        let updated = &cache.list.as_ref().unwrap().pulls[0];
        assert_eq!(updated.updated_ms, 3_000);
        assert_eq!(updated.title, "Updated");
    }

    fn list_of(kind: GitHubKind, author: Option<&str>) -> Call {
        Call::GitHubList {
            exclude_github: false,
            project: None,
            kind,
            state: "open".into(),
            query: String::new(),
            author: author.map(|login| ForgeAuthor::Login(login.into())),
        }
    }

    fn of(pulls: Vec<PullSummary>) -> GitHubList {
        GitHubList { pulls, ..GitHubList::default() }
    }

    #[test]
    fn a_list_that_comes_late_does_not_take_the_place_of_the_one_asked_for_since() {
        let everyones = list_of(GitHubKind::PullRequest, None);
        let adas = list_of(GitHubKind::PullRequest, Some("ada"));
        let numbers = |list: Option<&GitHubList>| list.map(|list| list.pulls[0].number);
        let told = |number, author: Option<&str>| GitHubList {
            author: author.map(|login| ForgeAuthor::Login(login.into())),
            ..of(vec![PullSummary { number, ..PullSummary::default() }])
        };

        // Ada's were asked for and then everyone's again: hers come last, and are not everyone's.
        let mut cache =
            GitHubCache { list_request: Some(everyones.clone()), list_loading: true, ..GitHubCache::default() };
        cache.listed(&adas, told(7, Some("ada")));
        assert_eq!((numbers(cache.list.as_ref()), cache.list_loading), (None, true), "the one wanted is still to come");
        cache.listed(&everyones, told(1, None));
        cache.listed(&adas, told(7, Some("ada")));
        assert_eq!((numbers(cache.list.as_ref()), cache.list_loading), (Some(1), false));

        // Everyone's tell whom else to choose from while only hers are shown, also when they come after.
        cache.list_request = Some(adas.clone());
        assert_eq!(numbers(cache.everyones_list()), Some(1));
        cache.listed(&adas, told(7, Some("ada")));
        cache.listed(&everyones, told(2, None));
        assert_eq!((numbers(cache.list.as_ref()), numbers(cache.everyones_list())), (Some(7), Some(2)));

        // Those who opened pull requests are not who opened issues, but by a host too old to know of
        // authors, which tells everyone's whoever's are asked for.
        let issues = list_of(GitHubKind::Issue, Some("ada"));
        cache.list_request = Some(issues.clone());
        assert_eq!(numbers(cache.everyones_list()), None);
        cache.listed(&issues, told(3, None));
        assert_eq!(numbers(cache.everyones_list()), Some(3));
    }

    #[test]
    fn detail_refresh_holds_order_within_same_group_and_updates_order_on_group_change() {
        let mut cache = GitHubCache::default();
        let pr = |number, state: &str, updated_ms| PullSummary {
            number,
            repo: "tacshi/Leaflet".into(),
            state: state.into(),
            updated_ms,
            ..PullSummary::default()
        };
        cache.list_request = Some(list_of(GitHubKind::PullRequest, None));
        cache.listed(&list_of(GitHubKind::PullRequest, None), of(vec![pr(156, "merged", 2_000), pr(155, "open", 100)]));
        assert_eq!(cache.order_ms("tacshi/leaflet", GitHubKind::PullRequest, 156, 0), 2_000);
        assert_eq!(cache.order_ms("tacshi/leaflet", GitHubKind::PullRequest, 155, 0), 100);

        // Deleting a branch on already-merged #156 bumps updated_ms without changing group -> order_ms holds.
        cache.told(GitHubDetail::Pull(Box::new(PullDetail {
            summary: pr(156, "merged", 9_000),
            ..PullDetail::default()
        })));
        assert_eq!(cache.list.as_ref().unwrap().pulls[0].updated_ms, 9_000);
        assert_eq!(cache.order_ms("tacshi/leaflet", GitHubKind::PullRequest, 156, 0), 2_000);

        // Merging open #155 changes group (Ready -> Closed) -> order_ms moves to its merge timestamp.
        cache.told(GitHubDetail::Pull(Box::new(PullDetail {
            summary: pr(155, "merged", 5_000),
            ..PullDetail::default()
        })));
        assert_eq!(cache.order_ms("tacshi/leaflet", GitHubKind::PullRequest, 155, 0), 5_000);
    }
}
