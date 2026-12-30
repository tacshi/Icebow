//! GitHub browser navigation state, link-to-project resolution, cache lookups, and detail fetching.

use crate::i18n::tr_string;
use icebow_client::ForgeItem;
use icebow_proto::{
    Call, CheckItem, CiState, ForgeAuthor, ForgeKind, GitHubDetail, GitHubKind, GitHubLink, Mergeability, PrOffer,
    Project, ProjectId, PullDetail, SessionId, SessionSummary,
};
use nsh_core::prelude::*;

use super::{
    queue::{Entry, Queue, beside},
    repos::{self, Picked, Source, hosts_to_ask},
};
use crate::{
    desk::Desk,
    host::{Host, canonical_remote_key, everyones},
    screens::settings,
    stage::{Presentation, SurfaceContext, SurfaceId},
    ui::{is_safe_http_url, panes},
};

/// What the GitHub view lists, from which repository (every computer's when none), and the one picked
/// from it, shown beside it where there is room, else instead of it.
#[derive(Clone, PartialEq, Eq)]
pub(in crate::screens) struct Browse {
    source: Option<Source>,
    kind: GitHubKind,
    /// Whether those merged and closed are listed too.
    closed: bool,
    query: String,
    /// Whose alone are listed, if not everyone's.
    author: Option<ForgeAuthor>,
    picked: Option<Picked>,
}

impl Browse {
    fn of(source: Option<Source>, kind: GitHubKind) -> Self {
        Self { source, kind, closed: false, query: String::new(), author: None, picked: None }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::screens) enum GitHubPage {
    Empty,
    Browse(Box<Browse>),
}

#[derive(Clone, Copy)]
pub(in crate::screens) struct Open {
    page: Signal<Option<GitHubPage>>,
    /// What is typed in the filter, which narrows the list at once, and is asked of GitHub on Return.
    typed: Signal<String>,
    /// Whether the one picked asks how to go on, which its list's keys then wait for.
    deciding: Signal<bool>,
    desk: Desk,
    settings: settings::Opener,
}

impl Open {
    pub(in crate::screens) fn new(desk: Desk, settings: settings::Opener) -> Self {
        Self { page: signal(None), typed: signal(String::new()), deciding: signal(false), desk, settings }
    }

    /// The Settings this view sends the user to, to connect GitHub.
    pub(in crate::screens) fn settings(self) -> settings::Opener {
        self.settings
    }

    /// Opens Settings → Connectors at GitHub's sign-in dialog.
    pub(super) fn connect_github(self) {
        self.settings.connect("github");
    }

    pub(super) fn desk(self) -> Desk {
        self.desk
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

    /// The one repository listed, if not all are.
    pub(super) fn source(self) -> Option<Source> {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.source.clone(),
            _ => None,
        })
    }

    fn query(self) -> String {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.query.clone(),
            _ => String::new(),
        })
    }

    /// Whose pull requests or issues alone are listed, if not everyone's.
    pub(super) fn author(self) -> Option<ForgeAuthor> {
        self.page.with(|page| match page {
            Some(GitHubPage::Browse(b)) => b.author.clone(),
            _ => None,
        })
    }

    /// Everyone else whose alone can be listed, by name: who has some among everyone's, and the one chosen.
    pub(super) fn others(self) -> Vec<String> {
        let mut all = repos::others(self.desk, self.kind());
        if let Some(ForgeAuthor::Login(login)) = self.author() {
            all.push(login);
        }
        all.sort_by_cached_key(|login| login.to_lowercase());
        all.dedup_by_key(|login| login.to_lowercase());
        all
    }

    /// Lists only what `author` opened, or everyone's.
    pub(super) fn set_author(self, author: Option<ForgeAuthor>) {
        self.browse_with(|b| b.author = author);
    }

    pub(super) fn shows_closed(self) -> bool {
        self.page.with(|page| matches!(page, Some(GitHubPage::Browse(b)) if b.closed))
    }

    pub(super) fn show_closed(self, closed: bool) {
        self.browse_with(|b| b.closed = closed);
    }

    pub(super) fn is_picked(self, at: &Picked) -> bool {
        self.page.with(
            |page| matches!(page, Some(GitHubPage::Browse(b)) if b.picked.as_ref().is_some_and(|picked| picked.is(at))),
        )
    }

    pub(super) fn typed(self) -> String {
        self.typed.get()
    }

    /// Types `text` in the filter. Emptied, everything is listed again.
    pub(super) fn type_in(self, text: String) {
        let emptied = text.trim().is_empty() && !untracked(|| self.query()).is_empty();
        self.typed.set(text);
        if emptied {
            self.search();
        }
    }

    /// Asks GitHub for what is typed in the filter.
    pub(super) fn search(self) {
        let query = self.typed.get_untracked();
        self.browse_with(|b| b.query = query);
    }

    /// The list as it is now: what GitHub lists, narrowed by what is typed since it was asked.
    pub(super) fn queue(self) -> Queue {
        let typed = self.typed.get();
        let narrow = if typed == self.query() { "" } else { typed.as_str() };
        Queue::of(self.desk, self.kind(), self.source().as_ref(), self.author().as_ref(), narrow)
    }

    fn seen(self) -> Vec<Entry> {
        self.queue().seen(self.shows_closed())
    }

    /// The one listed `by` steps from the one picked, or the first when none is.
    pub(super) fn beside(self, by: isize) -> Option<Picked> {
        beside(&self.seen(), self.picked().as_ref(), by)
    }

    /// Picks the one `by` steps on in the list, if there is one.
    pub(super) fn step(self, by: isize) -> bool {
        let next = untracked(|| self.beside(by));
        let found = next.is_some();
        if found {
            self.pick(next);
        }
        found
    }

    pub(super) fn is_deciding(self) -> bool {
        self.deciding.get()
    }

    pub(super) fn set_deciding(self, deciding: bool) {
        if self.deciding.get_untracked() != deciding {
            self.deciding.set(deciding);
        }
    }

    pub(super) fn set_kind(self, kind: GitHubKind) {
        if untracked(|| self.kind()) != kind {
            self.pick(None);
        }
        self.browse_with(|b| b.kind = kind);
    }

    /// Lists only `source`, or every repository, as it will the next time too.
    pub(super) fn set_source(self, source: Option<Source>) {
        let elsewhere = |picked: &Picked| source.as_ref().is_some_and(|s| !picked.source.same_repo(s));
        if untracked(|| self.picked()).as_ref().is_some_and(elsewhere) {
            self.pick(None);
        }
        self.desk.prefs().set_github_repo(source.as_ref().map(|source| source.repo.to_string()));
        self.browse_with(|b| b.source = source);
    }

    /// A row pressed: the pull request or issue it is, picked.
    pub(super) fn pick_row(self, at: Picked) {
        self.pick(Some(at));
    }

    pub(super) fn clear_picked(self) {
        self.pick(None);
    }

    /// Opens the GitHub view on one pull request or issue of `host`, beside the list of its project.
    pub(super) fn open_item(self, host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
        let source = untracked(|| Source::of(host, project));
        self.typed.set(String::new());
        self.browse(Browse::of(Some(source.clone()), kind));
        self.pick(Some(Picked { source, kind, number }));
    }

    /// Asks GitHub again for the list shown, and the one picked from it.
    pub(super) fn refresh(self) {
        let Some(now) = untracked(browsed(self)) else { return };
        self.browse(now.clone());
        if let Some(Picked { source, kind, number }) = now.picked {
            fetch_detail(source.host, source.project, kind, number);
        }
    }

    /// Whether some computer has yet to answer with its list.
    pub(super) fn is_listing(self) -> bool {
        self.desk.hosts().into_iter().any(|host| host.github().with(|g| g.list_loading))
    }

    /// Whether any host currently has a GitHub list or detail fetch in flight.
    pub(super) fn is_refreshing(self) -> bool {
        self.desk.hosts().into_iter().any(|host| host.github().with(|g| g.list_loading || g.detail_loading))
    }

    /// From a pull request or an issue shown instead of the list back to the list; else the
    /// overlay closes.
    pub(super) fn back(self) {
        match untracked(browsed(self)) {
            Some(Browse { picked: Some(_), .. }) if !panes() => self.pick(None),
            _ => self.close(),
        }
    }

    /// Opens the repository last chosen, the sole one there is, or all of them together.
    pub(in crate::screens) fn open_default(self) {
        let repos = untracked(|| self.desk.browsable_repos());
        if repos.is_empty() {
            self.set(Some(GitHubPage::Empty));
            return;
        }
        let last = untracked(|| self.desk.prefs().github_repo());
        let only = match repos.as_slice() {
            [only] => Some(Source::merged(only)),
            all => all.iter().map(Source::merged).find(|source| Some(source.repo.as_str()) == last.as_deref()),
        };
        self.typed.set(String::new());
        self.browse(Browse::of(only, GitHubKind::PullRequest));
    }

    /// What the GitHub view browses now, asked of GitHub: a repository's own computer lists it, and
    /// all of them are listed by as few computers as have them. Another list does not show the last one
    /// while it comes, as if they were what was asked; the same list asked again, with those closed or
    /// without, stays until the new one is here. So does everyone's, of which one author's show at once.
    fn browse(self, next: Browse) {
        let fresh = untracked(browsed(self)).is_none_or(|b| {
            let narrows = b.author == next.author || b.author.is_none();
            b.source != next.source || b.kind != next.kind || b.query != next.query || !narrows
        });
        let asked = match &next.source {
            Some(source) => vec![source.host],
            None => untracked(|| hosts_to_ask(self.desk)),
        };
        batch(|| {
            for host in untracked(|| self.desk.hosts()) {
                if asked.contains(&host) {
                    ask_list(host, &next, fresh);
                } else {
                    forget_list(host);
                }
            }
            self.set(Some(GitHubPage::Browse(Box::new(next))));
        });
    }

    /// Changes what is browsed with `change`, and asks GitHub for the list it makes.
    fn browse_with(self, change: impl FnOnce(&mut Browse)) {
        if let Some(mut next) = untracked(browsed(self)) {
            change(&mut next);
            self.browse(next);
        }
    }

    /// Picks a pull request or an issue, asked of GitHub, and shows it (beside the list if there is
    /// room), or none, back to the list alone.
    fn pick(self, picked: Option<Picked>) {
        let Some(mut now) = untracked(browsed(self)) else { return };
        let before = std::mem::replace(&mut now.picked, picked.clone());
        batch(|| {
            self.set(Some(GitHubPage::Browse(Box::new(now))));
            if let Some(before) = before
                && picked.as_ref().is_none_or(|next| next.source.host != before.source.host)
            {
                self.leave_detail(before.source.host);
            }
            if let Some(Picked { source, kind, number }) = picked {
                fetch_detail(source.host, source.project, kind, number);
            }
        });
    }

    pub(in crate::screens) fn close(self) {
        let picked = untracked(|| self.picked());
        self.set(None);
        for host in untracked(|| self.desk.hosts()) {
            forget_list(host);
        }
        if let Some(picked) = picked {
            self.leave_detail(picked.source.host);
        }
    }

    /// The one picked on `host` is no longer shown: the one docked in the Stage is again, if it is of
    /// that computer.
    fn leave_detail(self, host: Host) {
        forget_detail(host);
        if let Some(docked) = untracked(|| self.desk.stage().opened_github_item()).filter(|item| item.host == host) {
            fetch_detail(host, docked.project, docked.kind, docked.number);
        }
    }

    fn get(&self) -> Option<GitHubPage> {
        self.page.get()
    }

    fn set(&self, page: Option<GitHubPage>) {
        self.page.set(page);
    }

    fn open_in_stage(
        self,
        host: Host,
        project: ProjectId,
        kind: GitHubKind,
        number: u64,
        session: Option<(Host, SessionId)>,
    ) {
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

    /// Shows pull request `number` of `project` in place of the one shown.
    pub(super) fn go_to(self, host: Host, project: ProjectId, number: u64) {
        match self {
            Self::Browser(open) => {
                if let Some(picked) = untracked(|| open.picked()) {
                    open.pick_row(Picked { number, ..picked });
                }
            }
            Self::Stage(desk, _) => {
                fetch_detail(host, project.clone(), GitHubKind::PullRequest, number);
                // The session of the one shown until now is not at this one.
                desk.stage().open_github_item_in_stage(host, project, GitHubKind::PullRequest, number, None);
            }
        }
    }

    pub(super) fn after_session_open(self) {
        match self {
            Self::Browser(open) => open.close(),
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

pub(super) fn fetch_detail(host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
    let repo = project_repo_slug(host, &project);
    let call = Call::GitHubDetail { project, kind, number };
    host.github().update(|g| {
        let cached = g.known(&repo, kind, number).cloned();
        g.detail_target = Some((repo, kind, number));
        g.detail = cached;
        g.detail_loading = true;
        g.detail_request = Some(call.clone());
        g.detail_interrupted = false;
        g.detail_error = None;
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
/// or flashing errors over already-rendered details. Skips while it loads or something is done to it,
/// which tells how it is once done.
pub(super) fn refresh_detail_quietly(host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
    let item = ForgeItem { project: project.clone(), kind, number };
    let busy = host.github().with_untracked(|g| g.detail_loading || g.act_on(&item).is_some());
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

/// How long after a pull request changed its first check is looked for.
const FIRST_CHECK_MS: u64 = 3 * 60 * 1000;

/// Whether an open pull request detail view should periodically poll its code host at `now_ms`, by the
/// host's clock, for updated check or mergeability status. Not every one tells that checks are to
/// come, so without any they are looked for while it changed a moment ago.
pub(super) fn pull_needs_auto_poll(detail: &PullDetail, live: &PrLiveSignal, now_ms: u64) -> bool {
    if !detail.summary.state.eq_ignore_ascii_case("open") {
        return false;
    }
    detail.checks_to_come
        || (detail.checks.is_empty() && now_ms.abs_diff(detail.summary.updated_ms) < FIRST_CHECK_MS)
        || detail.checks.iter().any(|c| check_sort_rank(c) == 2)
        || detail.summary.mergeable == Mergeability::Unknown
        || live.has_running_ci()
        || live.head_sha_differs_from(&detail.summary.head_sha)
}

/// Asks `host` for the list browsed, and for everyone's too where only one author's is and whom else
/// to choose from is not known.
fn ask_list(host: Host, of: &Browse, fresh: bool) {
    let call = Call::GitHubList {
        exclude_github: of.source.is_none() && !untracked(|| host.github_available()),
        project: of.source.as_ref().map(|source| source.project.clone()),
        kind: of.kind,
        state: if of.closed { "all" } else { "open" }.to_owned(),
        query: of.query.clone(),
        author: of.author.clone(),
    };
    host.github().update(|g| {
        if fresh || g.list_request.is_none() {
            g.clear_list();
        }
        g.list_loading = true;
        g.list_request = Some(call.clone());
        g.list_interrupted = false;
        g.list_error = None;
    });
    let of_everyone = everyones(&call);
    if of_everyone != call && host.github().with_untracked(|g| g.everyones_list().is_none()) {
        host.ask(of_everyone);
    }
    if !host.ask(call) {
        host.github().update(|g| {
            g.list_loading = false;
            g.list_interrupted = true;
            g.list_error = Some(tr_string("app.github_state.waiting_for_connection_to_the_host"));
        });
    }
}

/// What `host` was asked to list is no longer shown: only the computers with a request are.
fn forget_list(host: Host) {
    if host.github().with_untracked(|g| g.list_request.is_some()) {
        host.github().update(|g| {
            g.list_loading = false;
            g.list_request = None;
            g.list_interrupted = false;
            g.list_error = None;
        });
    }
}

/// The pull request or issue `host` was asked for is no longer shown, nor takes an answer.
fn forget_detail(host: Host) {
    host.github().update(|g| {
        g.detail = None;
        g.detail_target = None;
        g.detail_loading = false;
        g.detail_request = None;
        g.detail_interrupted = false;
        g.detail_error = None;
    });
}

/// What the GitHub view browses, if it is open on a list.
fn browsed(open: Open) -> impl Fn() -> Option<Browse> + Copy {
    move || match open.get() {
        Some(GitHubPage::Browse(b)) => Some(*b),
        _ => None,
    }
}

pub(in crate::screens) fn cached_detail(
    host: Host,
    project: &ProjectId,
    kind: GitHubKind,
    number: u64,
) -> (String, Option<GitHubDetail>) {
    let repo = project_repo_slug(host, project);
    let detail = host.github().with_untracked(|g| g.known(&repo, kind, number).cloned());
    (repo, detail)
}

/// The connected computer, and its project, that can show `link` when the one its session is on has no
/// checkout of its repository.
fn link_elsewhere(desk: Desk, link: &GitHubLink) -> Option<(Host, ProjectId)> {
    let remotes = link_remotes(link);
    let has = |repo: &Project| repo.canonical_repo_key().is_some_and(|key| remotes.contains(&key));
    let found = desk.browsable_repos().into_iter().find(|repo| repo.host.connected() && has(&repo.project))?;
    Some((found.host, found.project.id))
}

/// The canonical keys of the repository `link` is to: the one its address names, and the one it was
/// linked under, which differ once the repository is renamed.
pub(super) fn link_remotes(link: &GitHubLink) -> Vec<String> {
    let named = parse_github_repo_slug(&link.url).map(|slug| canonical_remote_key("github.com", &slug));
    let address = link.url.split_once("://").and_then(|(_, rest)| rest.split('/').next()).unwrap_or_default();
    let forge = match link.forge_host.trim() {
        "" if link.forge.is_github() => "github.com",
        "" => address,
        host => host,
    };
    let linked = (!forge.is_empty() && !link.repo.is_empty()).then(|| canonical_remote_key(forge, &link.repo));
    named.into_iter().chain(linked).collect()
}

/// Opens `link` of `session` on `host` in the Stage, or in the browser when no computer has its
/// repository.
pub(in crate::screens) fn open_link(host: Host, open: Open, link: &GitHubLink, session: &SessionSummary) {
    let projects: Vec<_> = untracked(|| host.projects()).into_iter().map(|(p, _)| p).collect();
    let here = resolve_link_project(&projects, link, &session.projects).map(|project| (host, project));
    if let Some((at, project)) = here.or_else(|| untracked(|| link_elsewhere(open.desk, link))) {
        fetch_detail(at, project.clone(), link.kind, link.number);
        open.open_in_stage(at, project, link.kind, link.number, Some((host, session.id.clone())));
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

pub(in crate::screens) fn toggle_auto_wake(host: Host, session: &SessionId, auto_wake: bool) {
    let _ = host.ask(Call::GitHubWatchPr {
        session: session.clone(),
        number: None,
        auto_wake: Some(auto_wake),
        watch: true,
    });
}
