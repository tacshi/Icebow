//! GitHub browser navigation state, link-to-project resolution, cache lookups, and detail fetching.

use crate::i18n::tr_string;
use icebow_proto::{
    Call, CheckItem, CiState, ForgeKind, GitHubDetail, GitHubKind, GitHubLink, Mergeability, PrOffer, Project,
    ProjectId, PullDetail, SessionId, SessionSummary,
};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::{GitHubCache, Host},
    screens::settings,
    stage::{Presentation, SurfaceContext, SurfaceId},
    ui::{is_safe_http_url, panes},
};

/// A pull request or an issue picked from the list, and the project it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct Picked {
    project: ProjectId,
    kind: GitHubKind,
    number: u64,
}

impl Picked {
    pub(super) fn kind(&self) -> GitHubKind {
        self.kind
    }

    pub(super) fn number(&self) -> u64 {
        self.number
    }

    pub(super) fn into_parts(self) -> (ProjectId, GitHubKind, u64) {
        (self.project, self.kind, self.number)
    }
}

/// What the GitHub view lists, from which project (all of them when none), and the one picked
/// from it, shown beside it where there is room, else instead of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct Browse {
    project: Option<ProjectId>,
    kind: GitHubKind,
    state: String,
    query: String,
    picked: Option<Picked>,
}

impl Browse {
    fn of(project: Option<ProjectId>, kind: GitHubKind) -> Self {
        Self { project, kind, state: "open".to_owned(), query: String::new(), picked: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) enum GitHubPage {
    Empty,
    Browse(Browse),
}

#[derive(Clone, Copy)]
pub(in crate::screens) struct Open {
    page: Signal<Option<GitHubPage>>,
    desk: Desk,
    settings: settings::Opener,
}

impl Open {
    pub(in crate::screens) fn new(desk: Desk, settings: settings::Opener) -> Self {
        Self { page: signal(None), desk, settings }
    }

    /// The Settings this view sends the user to, to connect GitHub.
    pub(in crate::screens) fn settings(self) -> settings::Opener {
        self.settings
    }

    /// Opens Settings → Connectors at GitHub's sign-in dialog.
    pub(super) fn connect_github(self) {
        self.settings.connect("github");
    }

    pub(in crate::screens) fn is_open(&self) -> bool {
        self.page.with(Option::is_some)
    }

    pub(super) fn is_empty(self) -> bool {
        self.page.with(|page| matches!(page, Some(GitHubPage::Empty)))
    }

    pub(super) fn has_picked(self) -> bool {
        self.page.with(|page| matches!(page, Some(GitHubPage::Browse(b)) if b.picked.is_some()))
    }

    pub(super) fn picked(self) -> Option<Picked> {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.picked.clone(),
            _ => None,
        })
    }

    pub(super) fn picked_with_kind(self) -> Option<(Option<Picked>, GitHubKind)> {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => Some((b.picked.clone(), b.kind)),
            _ => None,
        })
    }

    pub(super) fn kind(self) -> GitHubKind {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.kind,
            _ => GitHubKind::PullRequest,
        })
    }

    pub(super) fn project(self) -> Option<ProjectId> {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.project.clone(),
            _ => None,
        })
    }

    pub(super) fn query(self) -> String {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.query.clone(),
            _ => String::new(),
        })
    }

    pub(super) fn is_all_projects(self) -> bool {
        self.page.with(|page| matches!(page, Some(GitHubPage::Browse(b)) if b.project.is_none()))
    }

    pub(super) fn is_all_states(self) -> bool {
        self.page.with(|page| matches!(page, Some(GitHubPage::Browse(b)) if b.state == "all"))
    }

    pub(super) fn is_picked(self, project: Option<&ProjectId>, kind: GitHubKind, number: u64) -> bool {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => {
                b.picked.as_ref().is_some_and(|p| p.kind == kind && p.number == number && Some(&p.project) == project)
            }
            _ => false,
        })
    }

    pub(super) fn set_state_and_query(self, host: Host, state: &str, query: String) {
        browse_with(host, self, |b| {
            b.state = state.to_owned();
            b.query = query;
        });
    }

    pub(super) fn set_query(self, host: Host, query: String) {
        browse_with(host, self, |b| b.query = query);
    }

    pub(super) fn clear_query(self, host: Host) {
        browse_with(host, self, |b| b.query.clear());
    }

    pub(super) fn set_kind(self, host: Host, kind: GitHubKind) {
        browse_with(host, self, |b| b.kind = kind);
    }

    pub(super) fn set_project(self, host: Host, project: Option<ProjectId>) {
        browse_with(host, self, |b| {
            if project.as_ref().is_some_and(|p| b.picked.as_ref().is_some_and(|picked| picked.project != *p)) {
                b.picked = None;
            }
            b.project = project;
        });
    }

    /// A row pressed: the pull request or issue it is, in its project, picked; one listed by a
    /// host that does not say which project it is in cannot be.
    pub(super) fn pick_row(self, host: Host, project: Option<ProjectId>, kind: GitHubKind, number: u64) {
        if let Some(project) = project {
            pick(host, self, Some(Picked { project, kind, number }));
        }
    }

    pub(super) fn clear_picked(self, host: Host) {
        pick(host, self, None);
    }

    /// Opens the GitHub view on one pull request or issue, beside the list of its project.
    pub(super) fn open_item(self, host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
        browse(host, self, Browse::of(Some(project.clone()), kind));
        pick(host, self, Some(Picked { project, kind, number }));
    }

    /// Asks GitHub again for the list shown, and the one picked from it.
    pub(super) fn refresh(self, host: Host) {
        let Some(now) = untracked(browsed(self)) else { return };
        browse(host, self, now.clone());
        if let Some(Picked { project, kind, number }) = now.picked {
            fetch_detail(host, project, kind, number);
        }
    }

    /// From a pull request or an issue shown instead of the list back to the list; else the
    /// overlay closes.
    pub(super) fn back(self, host: Host) {
        match untracked(browsed(self)) {
            Some(Browse { picked: Some(_), .. }) if !panes() => pick(host, self, None),
            _ => close(host, self),
        }
    }

    fn get(&self) -> Option<GitHubPage> {
        self.page.get()
    }

    fn set(&self, page: Option<GitHubPage>) {
        self.page.set(page);
    }

    fn open_in_stage(self, host: Host, project: ProjectId, kind: GitHubKind, number: u64, session: Option<SessionId>) {
        self.desk.stage().open_github_item_in_stage(host, project, kind, number, session);
    }
}

/// Where a PR or issue detail view is hosted, governing header chrome, width padding, and what
/// happens after launching or jumping to a session.
#[derive(Clone, Copy)]
#[allow(clippy::large_enum_variant)]
pub(in crate::screens) enum DetailMode {
    Browser(Open),
    Stage(Desk, SurfaceContext),
}

impl DetailMode {
    pub(in crate::screens) fn is_stage(self) -> bool {
        matches!(self, Self::Stage(..))
    }

    pub(super) fn desk(self) -> Desk {
        match self {
            Self::Browser(open) => open.desk,
            Self::Stage(desk, _) => desk,
        }
    }

    pub(super) fn after_session_open(self, host: Host) {
        match self {
            Self::Browser(open) => close(host, open),
            Self::Stage(desk, ctx) => match ctx.presentation.get_untracked() {
                Presentation::Sheet => desk.stage().close_surface(&SurfaceId::github()),
                Presentation::Full => {
                    desk.stage().exit_full();
                    if is_desktop() {
                        ctx.field.focus();
                    }
                }
                Presentation::Docked | Presentation::SplitTop | Presentation::SplitBottom => {
                    if is_desktop() {
                        ctx.field.focus();
                    }
                }
            },
        }
    }
}

pub(super) fn project_repo_slug(host: Host, project: &ProjectId) -> String {
    untracked(|| host.projects())
        .into_iter()
        .find(|(p, _)| &p.id == project)
        .and_then(|(p, _)| p.forge_repo.or(p.github_repo))
        .unwrap_or_default()
        .to_lowercase()
}

/// Whether the repository of `project` is on GitHub, as all are that a host too old to tell has.
pub(super) fn is_on_github(host: Host, project: &ProjectId) -> bool {
    let found = untracked(|| host.projects()).into_iter().find(|(p, _)| &p.id == project);
    found.is_some_and(|(p, _)| p.forge.is_none_or(|forge| forge == ForgeKind::GitHub))
}

fn detail_matches(d: &GitHubDetail, repo: &str, kind: GitHubKind, number: u64) -> bool {
    let (d_kind, d_num, d_repo) = match d {
        GitHubDetail::Pull(p) => (GitHubKind::PullRequest, p.summary.number, p.summary.repo.as_str()),
        GitHubDetail::Issue(i) => (GitHubKind::Issue, i.summary.number, i.summary.repo.as_str()),
    };
    d_kind == kind && d_num == number && (repo.is_empty() || d_repo.eq_ignore_ascii_case(repo))
}

pub(super) fn lookup_detail(g: &GitHubCache, repo: &str, kind: GitHubKind, number: u64) -> Option<GitHubDetail> {
    let key = (repo.to_owned(), kind, number);
    if let Some(d) = g.details.get(&key) {
        return Some(d.clone());
    }
    if repo.is_empty()
        && let Some((_, d)) = g.details.iter().find(|((_, k, n), _)| *k == kind && *n == number)
    {
        return Some(d.clone());
    }
    if let Some(d) = &g.detail
        && detail_matches(d, repo, kind, number)
    {
        return Some(d.clone());
    }
    None
}

pub(super) fn fetch_detail(host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
    let repo = project_repo_slug(host, &project);
    let call = Call::GitHubDetail { project, kind, number };
    host.github().update(|g| {
        let cached = lookup_detail(g, &repo, kind, number);
        g.detail_target = Some((repo, kind, number));
        g.detail = cached;
        g.detail_loading = true;
        g.detail_request = Some(call.clone());
        g.detail_interrupted = false;
        g.detail_error = None;
        g.asked = None;
    });
    if !host.ask(call) {
        host.github().update(|g| {
            g.detail_loading = false;
            g.detail_interrupted = true;
            g.detail_error = Some(tr_string("app.github_state.waiting_for_connection_to_the_host"));
        });
    }
}

/// Quietly re-fetches an open PR or issue in the background without disturbing in-flight actions
/// or flashing errors over already-rendered details. Skips if a load or GitHub action is active.
pub(super) fn refresh_detail_quietly(host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
    let busy = host.github().with_untracked(|g| g.detail_loading || g.asked.is_some());
    if busy {
        return;
    }
    let repo = project_repo_slug(host, &project);
    let call = Call::GitHubDetail { project, kind, number };
    host.github().update(|g| {
        g.detail_target = Some((repo, kind, number));
        g.detail_loading = true;
        g.detail_request = Some(call.clone());
        g.detail_interrupted = false;
    });
    if !host.ask(call) {
        host.github().update(|g| {
            g.detail_loading = false;
            g.detail_interrupted = true;
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PrWatchSignal {
    head_sha: String,
    conflicts: bool,
    mergeable: Mergeability,
    unaddressed_comments: u32,
    awaiting_approval: Vec<String>,
    ready_to_merge: bool,
    pending_offer: Option<PrOffer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PrSessionSignal {
    session: SessionId,
    ci: Option<(CiState, String, Vec<String>)>,
    watch: Option<PrWatchSignal>,
    link: Option<(String, Option<String>, bool)>,
}

/// Live session-level CI, PR Watch, and link metadata matching a specific pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct PrLiveSignal {
    entries: Vec<PrSessionSignal>,
}

impl PrLiveSignal {
    pub(super) fn has_running_ci(&self) -> bool {
        self.entries.iter().any(|e| matches!(e.ci, Some((CiState::Running, ..))))
    }

    pub(super) fn head_sha_differs_from(&self, detail_head: &str) -> bool {
        if detail_head.is_empty() {
            return false;
        }
        self.entries.iter().any(|e| {
            e.watch.as_ref().is_some_and(|w| !w.head_sha.is_empty() && w.head_sha != detail_head)
                || e.ci.as_ref().is_some_and(|(_, commit, _)| !commit.is_empty() && commit != detail_head)
                || e.link
                    .as_ref()
                    .and_then(|(_, sha, _)| sha.as_deref())
                    .is_some_and(|sha| !sha.is_empty() && sha != detail_head)
        })
    }
}

fn pr_url_matches_repo(url: &str, repo: &str) -> bool {
    if repo.is_empty() {
        return true;
    }
    match parse_github_repo_slug(url) {
        Some(slug) => slug.eq_ignore_ascii_case(repo),
        None => true,
    }
}

pub(super) fn pr_live_signal(sessions: &[SessionSummary], repo: &str, number: u64) -> PrLiveSignal {
    let mut entries = Vec::new();
    for session in sessions {
        let ci = session
            .ci
            .as_ref()
            .filter(|ci| ci.pr.as_ref().is_some_and(|pr| pr.number == number && pr_url_matches_repo(&pr.url, repo)))
            .map(|ci| (ci.state, ci.commit.clone(), ci.failed.clone()));
        let watch =
            session.pr_watch.as_ref().filter(|w| w.number == number && pr_url_matches_repo(&w.url, repo)).map(|w| {
                PrWatchSignal {
                    head_sha: w.head_sha.clone(),
                    conflicts: w.conflicts,
                    mergeable: w.mergeable,
                    unaddressed_comments: w.unaddressed_comments,
                    awaiting_approval: w.awaiting_approval.clone(),
                    ready_to_merge: w.ready_to_merge,
                    pending_offer: w.pending_offer.clone(),
                }
            });
        let link = session
            .links
            .iter()
            .find(|l| {
                l.kind == GitHubKind::PullRequest
                    && l.number == number
                    && (repo.is_empty()
                        || (!l.repo.is_empty() && l.repo.eq_ignore_ascii_case(repo))
                        || (l.repo.is_empty() && pr_url_matches_repo(&l.url, repo)))
            })
            .map(|l| (l.state.clone(), l.head_sha.clone(), l.draft));
        if ci.is_some() || watch.is_some() || link.is_some() {
            entries.push(PrSessionSignal { session: session.id.clone(), ci, watch, link });
        }
    }
    PrLiveSignal { entries }
}

pub(super) fn check_sort_rank(item: &CheckItem) -> u8 {
    if item.awaiting_approval {
        return 1;
    }
    match item.conclusion.as_str() {
        "failure" | "timed_out" | "startup_failure" | "error" => 0,
        "success" => 3,
        "skipped" | "neutral" | "cancelled" => 4,
        _ => 2,
    }
}

/// Whether an open pull request detail view should periodically poll GitHub for updated check or
/// mergeability status.
pub(super) fn pull_needs_auto_poll(detail: &PullDetail, live: &PrLiveSignal) -> bool {
    if !detail.summary.state.eq_ignore_ascii_case("open") {
        return false;
    }
    detail.checks.iter().any(|c| check_sort_rank(c) == 2)
        || detail.summary.mergeable == Mergeability::Unknown
        || live.has_running_ci()
        || live.head_sha_differs_from(&detail.summary.head_sha)
}

/// Browsable repositories, most recently worked in first.
pub(super) fn browsable_projects(host: Host) -> Vec<Project> {
    let github = host.github_available();
    host.projects_by_recent().into_iter().filter_map(|(p, _)| p.can_browse_forge(github).then_some(p)).collect()
}

pub(super) fn project_name(host: Host, project: &ProjectId) -> SharedString {
    host.projects()
        .into_iter()
        .find(|(p, _)| p.id == *project)
        .map(|(p, _)| SharedString::from(p.name))
        .unwrap_or_default()
}

/// Opens all repositories together, or the sole available repository.
pub(in crate::screens) fn open_default(host: Host, open: Open) {
    let projects = untracked(|| browsable_projects(host));
    if projects.is_empty() {
        host.github().set(GitHubCache::default());
        open.set(Some(GitHubPage::Empty));
        return;
    }
    let project = (projects.len() == 1).then(|| projects[0].id.clone());
    host.github().update(|g| {
        g.detail = None;
        g.detail_target = None;
        g.detail_loading = false;
        g.asked = None;
    });
    browse(host, open, Browse::of(project, GitHubKind::PullRequest));
}

/// What the GitHub view browses now, asked of GitHub. Another list does not show the last one
/// while it comes, as if they were what was asked; the same list asked again stays until the new
/// one is here.
fn browse(host: Host, open: Open, next: Browse) {
    let before = untracked(browsed(open));
    let fresh = before.is_none_or(|b| {
        b.project != next.project || b.kind != next.kind || b.state != next.state || b.query != next.query
    });
    let call = Call::GitHubList {
        exclude_github: next.project.is_none() && !untracked(|| host.github_available()),
        project: next.project.clone(),
        kind: next.kind,
        state: next.state.clone(),
        query: next.query.clone(),
    };
    host.github().update(|g| {
        if fresh {
            g.list = None;
        }
        g.list_loading = true;
        g.list_request = Some(call.clone());
        g.list_interrupted = false;
        g.list_error = None;
    });
    open.set(Some(GitHubPage::Browse(next)));
    if !host.ask(call) {
        host.github().update(|g| {
            g.list_loading = false;
            g.list_interrupted = true;
            g.list_error = Some(tr_string("app.github_state.waiting_for_connection_to_the_host"));
        });
    }
}

/// What the GitHub view browses, if it is open on a list.
fn browsed(open: Open) -> impl Fn() -> Option<Browse> + Copy {
    move || match open.get() {
        Some(GitHubPage::Browse(b)) => Some(b),
        _ => None,
    }
}

/// Changes what is browsed with `change`, and asks GitHub for the list it makes.
fn browse_with(host: Host, open: Open, change: impl FnOnce(&mut Browse)) {
    if let Some(mut next) = untracked(browsed(open)) {
        change(&mut next);
        browse(host, open, next);
    }
}

/// Picks a pull request or an issue, asked of GitHub, and shows it (beside the list if there is
/// room), or none, back to the list alone.
fn pick(host: Host, open: Open, picked: Option<Picked>) {
    let Some(mut now) = untracked(browsed(open)) else { return };
    now.picked = picked.clone();
    open.set(Some(GitHubPage::Browse(now)));
    let Some(Picked { project, kind, number }) = picked else {
        host.github().update(|g| {
            g.detail = None;
            g.detail_target = None;
            g.detail_loading = false;
            g.asked = None;
        });
        return;
    };
    fetch_detail(host, project, kind, number);
}

pub(in crate::screens) fn cached_detail(
    host: Host,
    project: &ProjectId,
    kind: GitHubKind,
    number: u64,
) -> (String, Option<GitHubDetail>) {
    let repo = project_repo_slug(host, project);
    let detail = host.github().with_untracked(|g| lookup_detail(g, &repo, kind, number));
    (repo, detail)
}

pub(in crate::screens) fn open_link(host: Host, open: Open, link: &GitHubLink, session: &SessionSummary) {
    let projects: Vec<_> = untracked(|| host.projects()).into_iter().map(|(p, _)| p).collect();
    if let Some(project) = resolve_link_project(&projects, link, &session.projects) {
        fetch_detail(host, project.clone(), link.kind, link.number);
        open.open_in_stage(host, project, link.kind, link.number, Some(session.id.clone()));
    } else if is_safe_http_url(&link.url) {
        drop(open_url(link.url.clone()));
    }
}

pub(in crate::screens) fn parse_github_repo_slug(url: &str) -> Option<String> {
    let trimmed = url.trim();
    let rest = if let Some(prefix) = trimmed.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")) {
        &trimmed[prefix.len()..]
    } else {
        let prefix = trimmed.get(..7).filter(|s| s.eq_ignore_ascii_case("http://"))?;
        &trimmed[prefix.len()..]
    };
    let (host, path_and_more) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let path = path_and_more.split(['#', '?']).next().unwrap_or("").trim_end_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    match parts.next()? {
        "pull" | "issues" => {}
        _ => return None,
    }
    let _number = parts.next()?.parse::<u64>().ok().filter(|&n| n > 0)?;
    if parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

pub(super) fn resolve_project(projects: &[Project], slug: &str) -> Option<ProjectId> {
    if slug.is_empty() {
        return None;
    }
    projects.iter().find(|p| p.github_repo.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(slug))).map(|p| p.id.clone())
}

fn project_matching_slug(projects: &[Project], slug: &str, session_projects: &[String]) -> Option<ProjectId> {
    if slug.is_empty() {
        return None;
    }
    if !session_projects.is_empty()
        && let Some(project) = projects
            .iter()
            .filter(|p| session_projects.iter().any(|name| name == &p.name))
            .find(|p| p.github_repo.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(slug)))
    {
        return Some(project.id.clone());
    }
    resolve_project(projects, slug)
}

pub(super) fn resolve_link_project(
    projects: &[Project],
    link: &GitHubLink,
    session_projects: &[String],
) -> Option<ProjectId> {
    let url_slug = parse_github_repo_slug(&link.url);
    if let Some(slug) = url_slug.as_deref()
        && let Some(project) = project_matching_slug(projects, slug, session_projects)
    {
        return Some(project);
    }
    if let Some(project) = project_matching_slug(projects, &link.repo, session_projects) {
        return Some(project);
    }
    if session_projects.is_empty() {
        return None;
    }
    let session_gh: Vec<&Project> =
        projects.iter().filter(|p| p.github && session_projects.iter().any(|name| name == &p.name)).collect();
    if session_gh.len() == 1 {
        let only = session_gh[0];
        let link_slug = url_slug.as_deref().or_else(|| (!link.repo.is_empty()).then_some(link.repo.as_str()));
        let mismatched_in_multi_folder_session = session_projects.len() > 1
            && link_slug
                .is_some_and(|slug| only.github_repo.as_deref().is_some_and(|repo| !repo.eq_ignore_ascii_case(slug)));
        if !mismatched_in_multi_folder_session {
            return Some(only.id.clone());
        }
    }
    if session_gh.len() > 1 {
        let slugs = [url_slug.as_deref(), (!link.repo.is_empty()).then_some(link.repo.as_str())];
        for slug in slugs.into_iter().flatten() {
            if let Some((_, repo_name)) = slug.split_once('/')
                && let Some(project) = session_gh.iter().find(|p| p.name.eq_ignore_ascii_case(repo_name))
            {
                return Some(project.id.clone());
            }
        }
        for slug in slugs.into_iter().flatten() {
            if let Some((owner, _)) = slug.split_once('/') {
                let mut same_owner = session_gh.iter().filter(|p| {
                    p.github_repo
                        .as_deref()
                        .and_then(|s| s.split_once('/'))
                        .is_some_and(|(o, _)| o.eq_ignore_ascii_case(owner))
                });
                if let (Some(only), None) = (same_owner.next(), same_owner.next()) {
                    return Some(only.id.clone());
                }
            }
        }
        let mut without_slug = session_gh.iter().filter(|p| p.github_repo.is_none());
        if let (Some(only), None) = (without_slug.next(), without_slug.next()) {
            return Some(only.id.clone());
        }
    }
    None
}

pub(in crate::screens) fn close(host: Host, open: Open) {
    open.set(None);
    host.github().update(|g| {
        g.list_loading = false;
        g.list_request = None;
        g.list_interrupted = false;
        g.list_error = None;
        g.detail_loading = false;
        g.detail_request = None;
        g.detail_interrupted = false;
        g.detail_error = None;
        g.asked = None;
    });
}

pub(in crate::screens) fn toggle_auto_wake(host: Host, session: &SessionId, auto_wake: bool) {
    let _ = host.ask(Call::GitHubWatchPr {
        session: session.clone(),
        number: None,
        auto_wake: Some(auto_wake),
        watch: true,
    });
}
