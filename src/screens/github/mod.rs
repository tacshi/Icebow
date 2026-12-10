//! Project GitHub browser and in-app Pull Request / Issue detail view with built-in Action Intents
//! (*Work on issue*, *Brainstorm / Plan*, *Review PR*, *Carry on / Fix*, *Resolve conflicts*,
//! `expectedHeadSha`-verified *Merge PR*, and, once merged, *Delete branch* and *Revert*).

use alton_proto::{
    Base, BranchLeft, Branching, Call, CheckItem, CheckRollup, GitHubDetail, GitHubKind, GitHubLink, IssueDetail,
    IssueSummary, MergeMethod, Mergeability, PrOffer, Project, ProjectId, PullDetail, PullSummary, ReviewDecision,
    Saying, SessionId, SessionSummary,
};
use nsh_base::theme;
use nsh_core::{keymap::When, prelude::*};

use crate::{
    desk::Desk,
    host::{GitHubAct, GitHubCache, Host},
    stage::{Presentation, Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    timeline,
    ui::{
        BarButton, GH_READING, GhCheckLogState, GhDetailTab, GitHubTone, Icon, PageBar, Pick, STRONG, Size, SwipeRule,
        Type, Variant, button, for_form, gh_badge, gh_check_log_row, gh_check_row, gh_comment_card,
        gh_comment_composer, gh_detail_foot, gh_detail_head, gh_detail_tabs, gh_file_diff_card, gh_item_row,
        gh_merge_summary, gh_meta_pill, gh_review_thread_card, gh_search_input, gh_section_toggle, gh_session_link,
        gh_state, gh_status, glides, icon_of, label, note, offer_card, panes, pick as pick_one, pick_sm,
        reading_document, result_frame_with, result_sheet_stack, segmented, segmented_fill, segmented_words,
        sheet_page_body, small_icon_button, stacked, swipe_committed, swipe_spring, words_rise,
    },
};

mod offer;
pub(super) use offer::offer_banner;
use offer::{awaited_item, issue_detail_view, no_repositories};
const READING: f32 = GH_READING;
/// How wide the list is beside the one picked from it.
const LIST: f32 = 340.0;

/// A pull request or an issue picked from the list, and the project it is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Picked {
    project: ProjectId,
    kind: GitHubKind,
    number: u64,
}

/// What the GitHub view lists, from which project (all of them when none), and the one picked
/// from it, shown beside it where there is room, else instead of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Browse {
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
pub(super) enum GitHubPage {
    Empty,
    Browse(Browse),
}

#[derive(Clone, Copy)]
pub(super) struct Open {
    page: Signal<Option<GitHubPage>>,
    desk: Desk,
}

impl Open {
    pub(super) fn new(desk: Desk) -> Self {
        Self { page: signal(None), desk }
    }

    pub(super) fn is_open(&self) -> bool {
        self.page.with(Option::is_some)
    }

    fn get(&self) -> Option<GitHubPage> {
        self.page.get()
    }

    fn set(&self, page: Option<GitHubPage>) {
        self.page.set(page);
    }

    fn with<R>(&self, f: impl FnOnce(&Option<GitHubPage>) -> R) -> R {
        self.page.with(f)
    }

    fn open_in_stage(self, host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
        self.desk.open_github_item_in_stage(host, project, kind, number);
    }
}

/// Where a PR or issue detail view is hosted, governing header chrome, width padding, and what
/// happens after launching or jumping to a session.
#[derive(Clone, Copy)]
#[allow(clippy::large_enum_variant)]
pub(super) enum DetailMode {
    Browser(Open),
    Stage(SurfaceContext),
}

impl DetailMode {
    pub(super) fn is_stage(self) -> bool {
        matches!(self, Self::Stage(_))
    }

    fn after_session_open(self, host: Host) {
        match self {
            Self::Browser(open) => close(host, open),
            Self::Stage(ctx) => match ctx.presentation.get_untracked() {
                Presentation::Sheet => ctx.stage.close_surface(&SurfaceId::github()),
                Presentation::Full => {
                    ctx.stage.exit_full();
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

pub(super) fn detail_column(mode: DetailMode, inner: View) -> View {
    match mode {
        DetailMode::Browser(_) => inner.w_full().max_w(px(READING)).self_center().px_5().py_5(),
        DetailMode::Stage(ctx) => {
            let full = move || ctx.presentation.get() == Presentation::Full;
            inner
                .w_full()
                .style_when(full, |s| s.max_w(px(READING)).self_center().px_5().py_5())
                .style_when(move || !full(), |s| s.px_4().py_3())
        }
    }
}

pub(super) fn stage_detail_title(title: SharedString, of: SharedString) -> View {
    view()
        .gap_0p5()
        .child(label(move || title.clone(), Type::Step).font_weight(STRONG).number_of_lines(2).text_pretty())
        .child(
            (!of.is_empty()).then(|| {
                label(move || of.clone(), Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground)
            }),
        )
}

fn project_repo_slug(host: Host, project: &ProjectId) -> String {
    untracked(|| host.projects())
        .into_iter()
        .find(|(p, _)| &p.id == project)
        .and_then(|(p, _)| p.github_repo)
        .unwrap_or_default()
        .to_lowercase()
}

fn detail_matches(d: &GitHubDetail, repo: &str, kind: GitHubKind, number: u64) -> bool {
    let (d_kind, d_num, d_repo) = match d {
        GitHubDetail::Pull(p) => (GitHubKind::PullRequest, p.summary.number, p.summary.repo.as_str()),
        GitHubDetail::Issue(i) => (GitHubKind::Issue, i.summary.number, i.summary.repo.as_str()),
    };
    d_kind == kind && d_num == number && (repo.is_empty() || d_repo.eq_ignore_ascii_case(repo))
}

fn lookup_detail(g: &GitHubCache, repo: &str, kind: GitHubKind, number: u64) -> Option<GitHubDetail> {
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

fn fetch_detail(host: Host, project: ProjectId, kind: GitHubKind, number: u64) {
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
            g.detail_error = Some("Waiting for connection to the host\u{2026}".to_owned());
        });
    }
}

fn stage_surface_title(kind: GitHubKind, number: u64) -> SharedString {
    match kind {
        GitHubKind::Issue => format!("Issue #{number}").into(),
        _ => format!("PR #{number}").into(),
    }
}

fn stage_header_subtitle(project: &str, state: Option<&str>, loading: bool) -> SharedString {
    let status = state.or(loading.then_some("Loading\u{2026}"));
    match (project.is_empty(), status) {
        (true, Some(status)) => SharedString::from(status.to_owned()),
        (true, None) => SharedString::default(),
        (false, Some(status)) => format!("{project} \u{b7} {status}").into(),
        (false, None) => SharedString::from(project.to_owned()),
    }
}

/// Pull request / issue detail view registered as a built-in [`Surface`] inside the Right Stage.
pub(in crate::screens) struct GitHubSurface {
    desk: Desk,
    open: Open,
}

impl GitHubSurface {
    pub(in crate::screens) fn new(desk: Desk, open: Open) -> Self {
        Self { desk, open }
    }
}

impl Surface for GitHubSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        SurfaceSpec {
            id: SurfaceId::github(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                desk.opened_github_item()
                    .map(|item| stage_surface_title(item.kind, item.number))
                    .unwrap_or_else(|| SharedString::from("Pull request"))
            }),
            close_label: computed(move || {
                if desk.opened_github_item().is_some_and(|item| item.kind == GitHubKind::Issue) {
                    SharedString::from("Close issue")
                } else {
                    SharedString::from("Close pull request")
                }
            }),
            icon: Icon::PullRequest,
            symbol: "arrow.triangle.pull",
            min_width: 400.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || desk.opened_github_item().is_some()),
            badge: computed(|| None),
        }
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let current = computed(move || {
            let item = desk.opened_github_item()?;
            let repo = project_repo_slug(item.host, &item.project);
            let proj = project_name(item.host, &item.project);
            let (detail, loading) =
                item.host.github().with(|g| (lookup_detail(g, &repo, item.kind, item.number), g.detail_loading));
            Some((item, proj, detail, loading))
        });
        let glyph = move || -> Icon {
            let Some((item, _, detail, _)) = current.get() else { return Icon::PullRequest };
            match detail {
                Some(GitHubDetail::Pull(p)) => pr_glyph_tone(&p.summary.state, p.summary.draft).0,
                Some(GitHubDetail::Issue(_)) => Icon::Issue,
                None if item.kind == GitHubKind::Issue => Icon::Issue,
                None => Icon::PullRequest,
            }
        };
        let icon_color = move || -> AdaptiveColor {
            let Some((_, _, detail, _)) = current.get() else { return theme().muted_foreground };
            match detail {
                Some(GitHubDetail::Pull(p)) => pr_glyph_tone(&p.summary.state, p.summary.draft).1.fg(),
                Some(GitHubDetail::Issue(i)) => issue_tone(&i.summary.state).fg(),
                None => theme().muted_foreground,
            }
        };
        let number = move || -> SharedString {
            current.get().map(|(item, ..)| format!("#{}", item.number).into()).unwrap_or_default()
        };
        let subtitle = move || -> SharedString {
            let Some((_, proj, detail, loading)) = current.get() else { return SharedString::default() };
            let state = detail.as_ref().map(|d| match d {
                GitHubDetail::Pull(p) => format_state(&p.summary.state, p.summary.draft),
                GitHubDetail::Issue(i) => format_state(&i.summary.state, false),
            });
            stage_header_subtitle(&proj, state.as_deref(), loading)
        };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(view().flex_shrink_0().text_color(icon_color).child(icon_of(glyph, 13.0)))
                .child(label(number, Type::Meta).font_weight(STRONG).tabular_nums().flex_shrink_0())
                .child(when(
                    move || !subtitle().is_empty(),
                    move || {
                        label(subtitle, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(|| theme().muted_foreground)
                    },
                ))
                .into_element(),
        )
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let open = self.open;
        let url = computed(move || {
            let item = desk.opened_github_item()?;
            let repo = project_repo_slug(item.host, &item.project);
            if let Some(detail) = item.host.github().with(|g| lookup_detail(g, &repo, item.kind, item.number)) {
                let url = match detail {
                    GitHubDetail::Pull(p) => p.summary.url,
                    GitHubDetail::Issue(i) => i.summary.url,
                };
                if !url.is_empty() {
                    return Some(url);
                }
            }
            if !repo.is_empty() {
                let seg = if item.kind == GitHubKind::Issue { "issues" } else { "pull" };
                return Some(format!("https://github.com/{repo}/{seg}/{}", item.number));
            }
            None
        });
        let refresh_btn = small_icon_button(Icon::Refresh, || "Refresh GitHub".into()).on_press(move || {
            if let Some(item) = untracked(|| desk.opened_github_item()) {
                fetch_detail(item.host, item.project, item.kind, item.number);
            }
        });
        let external_btn = when(
            move || url.with(Option::is_some),
            move || {
                small_icon_button(Icon::External, || "Open on GitHub".into()).on_press(move || {
                    if let Some(u) = url.get_untracked()
                        && crate::ui::is_safe_http_url(&u)
                    {
                        drop(open_url(u));
                    }
                })
            },
        );
        let browse_btn = small_icon_button(Icon::Sidebar, || "Browse all PRs and issues".into()).on_press(move || {
            if let Some(item) = untracked(|| desk.opened_github_item()) {
                desk.close_opened_github_item();
                open_item(item.host, open, item.project, item.kind, item.number);
            }
        });
        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(refresh_btn)
                .child(external_btn)
                .child(browse_btn)
                .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let item = computed(move || desk.opened_github_item());
        let detail = computed(move || {
            let item = item.get()?;
            let repo = project_repo_slug(item.host, &item.project);
            item.host.github().with(|g| lookup_detail(g, &repo, item.kind, item.number))
        });
        let loading = computed(move || item.get().is_some_and(|item| item.host.github().with(|g| g.detail_loading)));
        let mode = DetailMode::Stage(ctx);
        let content = dynamic(move || {
            let Some(item) = item.get() else { return quiet("") };
            match detail.get() {
                Some(GitHubDetail::Pull(p)) => {
                    untracked(|| pull_detail_view(item.host, mode, item.project, *p)).into_element()
                }
                Some(GitHubDetail::Issue(i)) => {
                    untracked(|| issue_detail_view(item.host, mode, item.project, *i)).into_element()
                }
                None => untracked(|| awaited_item(item.host, &item.project, item.kind, item.number, loading, false))
                    .into_element(),
            }
        });
        view().flex_1().min_h(px(0.0)).test_id("gh-detail").child(content).into_element()
    }
}

/// The host's projects on GitHub.
fn on_github(host: Host) -> Vec<Project> {
    host.projects().into_iter().filter_map(|(p, _)| p.github.then_some(p)).collect()
}

/// Opens the GitHub view on the pull requests of every project on GitHub, or of the only one.
pub(super) fn open_default(host: Host, open: Open) {
    let projects = untracked(|| on_github(host));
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
            g.list_error = Some("Waiting for connection to the host\u{2026}".to_owned());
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

/// Opens the GitHub view on one pull request or issue, beside the list of its project.
fn open_item(host: Host, open: Open, project: ProjectId, kind: GitHubKind, number: u64) {
    browse(host, open, Browse::of(Some(project.clone()), kind));
    pick(host, open, Some(Picked { project, kind, number }));
}

pub(super) fn open_link(host: Host, open: Open, link: &GitHubLink, session_projects: &[String]) {
    let projects: Vec<_> = untracked(|| host.projects()).into_iter().map(|(p, _)| p).collect();
    if let Some(project) = resolve_link_project(&projects, link, session_projects) {
        fetch_detail(host, project.clone(), link.kind, link.number);
        open.open_in_stage(host, project, link.kind, link.number);
    } else if crate::ui::is_safe_http_url(&link.url) {
        drop(open_url(link.url.clone()));
    }
}

fn parse_github_repo_slug(url: &str) -> Option<String> {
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

fn resolve_project(projects: &[Project], slug: &str) -> Option<ProjectId> {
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

fn resolve_link_project(projects: &[Project], link: &GitHubLink, session_projects: &[String]) -> Option<ProjectId> {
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
        return Some(session_gh[0].id.clone());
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

pub(super) fn close(host: Host, open: Open) {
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

fn start_session(
    host: Host,
    mode: DetailMode,
    project: ProjectId,
    link: GitHubLink,
    branching: Branching,
    prompt: String,
) {
    let (agent, preferred) = untracked(|| (host.next_agent(), host.preferred()));
    mode.after_session_open(host);
    let saying = Saying {
        text: prompt,
        projects: vec![project],
        chosen: preferred,
        agent,
        branching: Some(branching),
        links: vec![link],
        ..Saying::default()
    };
    let _ = host.ask(Call::Send(saying));
}

/// Asks GitHub to do `what` with the pull request shown, which stays shown: its buttons wait until
/// GitHub has done it, and then show it as it is, or the one that reverts it.
fn act(host: Host, what: GitHubAct, call: Call) {
    host.github().update(|g| g.asked = Some(what));
    if !host.ask(call) {
        host.github().update(|g| g.asked = None);
        host.say("The host did not hear that.");
    }
}

/// What the pull request shown waits for GitHub to do, if anything.
fn asked(host: Host) -> impl Fn() -> Option<GitHubAct> + Copy {
    move || host.github().with(|g| g.asked)
}

pub(super) fn toggle_auto_wake(host: Host, session: &SessionId, auto_wake: bool) {
    let _ = host.ask(Call::GitHubWatchPr {
        session: session.clone(),
        number: None,
        auto_wake: Some(auto_wake),
        watch: true,
    });
}

pub(super) fn dismiss_offer(host: Host, session: &SessionId) {
    let _ = host.dismiss_pr_offer(session);
}

/// Acts on what PR Watch offers: work it hands to the session's agent leaves the offer behind,
/// while the pull request or its checks opened to look at keep it until it is done.
pub(super) fn act_on_offer(host: Host, open: Open, session: &SessionSummary, offer: &PrOffer) {
    let send_text = |text: String| {
        if host.send_to(&session.id, text) {
            dismiss_offer(host, &session.id);
        }
    };
    match offer {
        PrOffer::FixCi { failed, .. } => {
            let what = if failed.is_empty() {
                "Fix CI failures on this pull request.".to_owned()
            } else {
                format!("Fix the failing CI checks ({}) on this pull request.", failed.join(", "))
            };
            send_text(what);
        }
        PrOffer::ResolveConflicts { base } => send_text(format!(
            "Merge `origin/{base}` into this branch (do not force-push), resolve all merge conflicts \
             preserving intent, run the relevant tests, and push."
        )),
        PrOffer::AddressComments { count, preview } => {
            let extra = if preview.is_empty() { String::new() } else { format!(" Latest: {preview}") };
            send_text(format!(
                "Review and address the {count} new review comment(s) on this pull request, verify tests, and \
                 push.{extra}"
            ));
        }
        PrOffer::ChecksAwaitingApproval { url, .. } => {
            let fallback_url =
                session.pr_watch.as_ref().map(|w| w.url.as_str()).filter(|u| !u.is_empty()).or_else(|| {
                    session
                        .links
                        .iter()
                        .find(|l| l.kind == GitHubKind::PullRequest && !l.url.is_empty())
                        .map(|l| l.url.as_str())
                });
            let target = if !url.is_empty() { Some(url.as_str()) } else { fallback_url };
            if let Some(target) = target.filter(|u| crate::ui::is_safe_http_url(u)) {
                drop(open_url(target.to_owned()));
            } else {
                host.say("Could not find a GitHub URL for those checks.");
            }
        }
        PrOffer::ReadyToMerge { pr, .. } => {
            if let Some(link) = session.links.iter().find(|l| l.kind == GitHubKind::PullRequest && l.number == *pr) {
                open_link(host, open, link, &session.projects);
            } else {
                let url = session.pr_watch.as_ref().map(|w| w.url.clone()).unwrap_or_default();
                let link = GitHubLink {
                    kind: GitHubKind::PullRequest,
                    number: *pr,
                    title: String::new(),
                    url,
                    state: String::new(),
                    repo: String::new(),
                    head_sha: None,
                    draft: false,
                };
                open_link(host, open, &link, &session.projects);
            }
        }
        PrOffer::Unknown => {}
    }
}

fn pr_link(summary: &PullSummary) -> GitHubLink {
    GitHubLink {
        kind: GitHubKind::PullRequest,
        number: summary.number,
        title: summary.title.clone(),
        url: summary.url.clone(),
        state: summary.state.clone(),
        repo: summary.repo.clone(),
        head_sha: (!summary.head_sha.is_empty()).then(|| summary.head_sha.clone()),
        draft: summary.draft,
    }
}

fn issue_link(summary: &IssueSummary) -> GitHubLink {
    GitHubLink {
        kind: GitHubKind::Issue,
        number: summary.number,
        title: summary.title.clone(),
        url: summary.url.clone(),
        state: summary.state.clone(),
        repo: summary.repo.clone(),
        head_sha: None,
        draft: false,
    }
}

pub(crate) fn issue_work_prompt(detail: &IssueDetail) -> String {
    let s = &detail.summary;
    format!(
        "Work on GitHub issue #{}: {}\nURL: {}\n\n{}\n\n\
         Explore the codebase, implement a clean fix or feature addressing this issue, run the relevant tests, \
         and summarize what changed.",
        s.number,
        s.title,
        s.url,
        trimmed_body(&detail.body),
    )
}

pub(crate) fn issue_brainstorm_prompt(detail: &IssueDetail) -> String {
    let s = &detail.summary;
    format!(
        "Brainstorm and plan GitHub issue #{}: {}\nURL: {}\n\n{}\n\n\
         Do not edit files yet. Inspect the relevant code, analyze tradeoffs and edge cases, ask any clarifying \
         questions, and propose a concrete implementation plan.",
        s.number,
        s.title,
        s.url,
        trimmed_body(&detail.body),
    )
}

pub(crate) fn pr_review_prompt(detail: &PullDetail) -> String {
    let s = &detail.summary;
    let short = s.head_sha.get(..7).unwrap_or(&s.head_sha);
    format!(
        "Review GitHub PR #{}: {} (head {short}, {} -> {})\nURL: {}\n\n{}\n\n\
         1. Inspect the diff (`gh pr diff {}`) and verify intent, correctness, edge cases, and codebase style.\n\
         2. Run affected checks/tests in this worktree.\n\
         3. Report concrete findings with `file:line` references and a clear verdict.\n\
         4. Do not approve, request changes, or merge silently: if ready to post a review or merge, use \
            `request_github_approval` with expected_head_sha `{}`.",
        s.number,
        s.title,
        s.head_branch,
        s.base_branch,
        s.url,
        trimmed_body(&detail.body),
        s.number,
        s.head_sha,
    )
}

pub(crate) fn pr_carry_on_prompt(detail: &PullDetail) -> String {
    let s = &detail.summary;
    let unresolved = detail.threads.iter().filter(|t| !t.resolved).count();
    let failing: Vec<&str> = detail
        .checks
        .iter()
        .filter(|c| matches!(c.conclusion.as_str(), "failure" | "timed_out" | "startup_failure" | "error"))
        .map(|c| c.name.as_str())
        .collect();
    let mut focus = Vec::new();
    if !failing.is_empty() {
        focus.push(format!("Fix failing CI checks: {}.", failing.join(", ")));
    }
    if unresolved > 0 {
        focus.push(format!("Address the {unresolved} unresolved review thread(s)."));
    }
    if focus.is_empty() {
        focus.push("Continue work on this pull request, verify tests, and prepare it to merge.".to_owned());
    }
    format!(
        "Carry on GitHub PR #{}: {} ({} -> {})\nURL: {}\n\n{}",
        s.number,
        s.title,
        s.head_branch,
        s.base_branch,
        s.url,
        focus.join(" "),
    )
}

pub(crate) fn pr_conflict_prompt(detail: &PullDetail) -> String {
    let s = &detail.summary;
    format!(
        "Resolve merge conflicts on GitHub PR #{}: {} ({} -> {})\nURL: {}\n\n\
         Merge `origin/{}` into this branch (do not rebase or force-push), resolve every conflict preserving \
         the PR's intent and newer trunk changes without asking questions, run the relevant build/tests, and push.",
        s.number, s.title, s.head_branch, s.base_branch, s.url, s.base_branch,
    )
}

fn trimmed_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "(No description provided.)".to_owned()
    } else if trimmed.chars().count() > 2500 {
        let cut: String = trimmed.chars().take(2500).collect();
        format!("{cut}\n\u{2026}")
    } else {
        trimmed.to_owned()
    }
}

fn display_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() { "(No description provided.)".to_owned() } else { trimmed.to_owned() }
}

pub(super) fn is_safe_markdown_link_url(url: &str) -> bool {
    if crate::ui::is_safe_http_url(url) {
        return true;
    }
    let trimmed = url.trim();
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")) && trimmed.len() > 7
}

fn extract_img_tag_src(tag: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let mut i = 4; // skip `<img`
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let attr_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_') {
            i += 1;
        }
        let attr_name = &tag[attr_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let s = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let v = &tag[s..i];
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let s = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            &tag[s..i]
        };
        if attr_name.eq_ignore_ascii_case("src") {
            return Some(val.trim().to_owned());
        }
    }
    None
}

fn sanitize_markdown_line_outside_code(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;

    // Neutralize reference definitions `[label]: /local/or/unsafe` at start of line (<= 3 spaces).
    let leading_spaces = bytes.iter().take(4).take_while(|&&b| b == b' ').count();
    if leading_spaces <= 3
        && bytes.get(leading_spaces) == Some(&b'[')
        && let Some(rel_close) = line[leading_spaces + 1..].find("]:")
    {
        let after_colon = line[leading_spaces + 1 + rel_close + 2..].trim_start();
        let target = if let Some(inner) = after_colon.strip_prefix('<') {
            inner.split('>').next().unwrap_or("")
        } else {
            after_colon.split_whitespace().next().unwrap_or("")
        };
        if !target.is_empty() && !target.starts_with('#') && !is_safe_markdown_link_url(target) {
            out.push_str(&line[..leading_spaces]);
            out.push('\\');
            out.push_str(&line[leading_spaces..]);
            return out;
        }
    }

    while i < bytes.len() {
        // Skip inline code spans (matching backtick run length).
        if bytes[i] == b'`' {
            let tick_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - tick_start;
            let mut closed = None;
            let mut j = i;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let s = j;
                    while j < bytes.len() && bytes[j] == b'`' {
                        j += 1;
                    }
                    if j - s == tick_len {
                        closed = Some(j);
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            let end = closed.unwrap_or(i);
            out.push_str(&line[tick_start..end]);
            i = end;
            continue;
        }

        // Inline Markdown image `![alt](target)`
        if bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            let mut depth = 1usize;
            while j < bytes.len() && depth > 0 {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'[' {
                    depth += 1;
                } else if bytes[j] == b']' {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 && bytes.get(j) == Some(&b'(') {
                let alt = &line[i + 2..j - 1];
                let mut k = j + 1;
                let mut paren_depth = 1usize;
                while k < bytes.len() && paren_depth > 0 {
                    if bytes[k] == b'\\' && k + 1 < bytes.len() {
                        k += 2;
                        continue;
                    }
                    if bytes[k] == b'(' {
                        paren_depth += 1;
                    } else if bytes[k] == b')' {
                        paren_depth -= 1;
                    }
                    k += 1;
                }
                if paren_depth == 0 {
                    let raw_target = line[j + 1..k - 1].trim();
                    let dest = if let Some(inner) = raw_target.strip_prefix('<') {
                        inner.split('>').next().unwrap_or("")
                    } else {
                        raw_target.split_whitespace().next().unwrap_or("")
                    };
                    if !crate::ui::is_safe_http_url(dest) {
                        let trimmed_alt = alt.trim();
                        if trimmed_alt.is_empty() {
                            out.push_str("[Image]");
                        } else {
                            out.push_str("[Image: ");
                            out.push_str(trimmed_alt);
                            out.push(']');
                        }
                        i = k;
                        continue;
                    }
                }
            }
        }

        // Raw HTML `<img ...>` tag
        if bytes[i] == b'<'
            && bytes.get(i + 1..i + 4).is_some_and(|t| t.eq_ignore_ascii_case(b"img"))
            && bytes.get(i + 4).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
        {
            let mut k = i + 4;
            let mut quote: Option<u8> = None;
            while k < bytes.len() {
                let b = bytes[k];
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'>' => {
                        k += 1;
                        break;
                    }
                    None => {}
                }
                k += 1;
            }
            let tag = &line[i..k];
            let safe_src = extract_img_tag_src(tag).is_some_and(|src| crate::ui::is_safe_http_url(&src));
            if !safe_src {
                out.push_str("[Image]");
                i = k;
                continue;
            }
        }

        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strips or neutralizes local/non-HTTP(S) image embeds (`file://`, `/abs/path`, relative paths)
/// from untrusted GitHub PR/Issue Markdown outside fenced code blocks and inline code spans.
pub(super) fn sanitize_github_markdown(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fence: Option<(u8, usize)> = None;
    for (idx, line) in text.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        if leading <= 3 {
            let f_byte = trimmed.as_bytes().first().copied();
            if matches!(f_byte, Some(b'`' | b'~')) {
                let ch = f_byte.unwrap();
                let count = trimmed.bytes().take_while(|&b| b == ch).count();
                if count >= 3 {
                    match fence {
                        None => {
                            if ch != b'`' || !trimmed[count..].contains('`') {
                                fence = Some((ch, count));
                                out.push_str(line);
                                continue;
                            }
                        }
                        Some((open_ch, open_count))
                            if open_ch == ch && count >= open_count && trimmed[count..].trim().is_empty() =>
                        {
                            fence = None;
                            out.push_str(line);
                            continue;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        if fence.is_some() {
            out.push_str(line);
        } else {
            out.push_str(&sanitize_markdown_line_outside_code(line));
        }
    }
    out
}

fn gh_markdown(host: Host, text: String) -> View {
    let sanitized = SharedString::from(sanitize_github_markdown(&text));
    view().child(dynamic(move || {
        provide_context(crate::ui::OpenLink(std::rc::Rc::new(|url, _, _| {
            if is_safe_markdown_link_url(url) {
                drop(open_url(url.to_owned()));
            }
            true
        })));
        let words = sanitized.clone();
        reading_document(
            move || words.clone(),
            |_| {},
            |_| {},
            move |all, first| {
                let mut adjusted_first = 0usize;
                let mut filtered = Vec::new();
                for (idx, (name, src)) in all.into_iter().enumerate() {
                    if crate::ui::is_safe_http_url(&src) {
                        if idx == first {
                            adjusted_first = filtered.len();
                        }
                        filtered.push((name, src));
                    }
                }
                if !filtered.is_empty() {
                    host.show_pictures(filtered, adjusted_first, None);
                }
            },
        )
    }))
}

fn comment_box(host: Host, project: ProjectId, kind: GitHubKind, number: u64) -> View {
    let draft = signal(String::new());
    let proj = stored(project);
    let asked_now = asked(host);
    gh_comment_composer(
        move || draft.get(),
        move || asked_now() == Some(GitHubAct::Comment),
        move || asked_now().is_some(),
        move |text| draft.set(text),
        move || {
            let body = draft.get_untracked();
            if body.trim().is_empty() {
                return;
            }
            act(host, GitHubAct::Comment, Call::GitHubComment { project: proj.get(), kind, number, body });
        },
    )
}

fn request_check_log(host: Host, project: ProjectId, commit: String, check: String, url: String) {
    let key = (commit.clone(), check.clone(), url.clone());
    host.github().update(|g| {
        g.check_log_errors.remove(&key);
        g.check_log_loading = Some(key.clone());
    });
    if !host.ask(Call::GitHubCheckLog { project, commit, check, url, tail_lines: None }) {
        host.github().update(|g| {
            if g.check_log_loading.as_ref() == Some(&key) {
                g.check_log_loading = None;
            }
            g.check_log_errors.insert(key, "Could not reach the host to load failure logs.".to_owned());
        });
    }
}

fn request_pull_files(host: Host, project: ProjectId, repo: String, number: u64, head: String) {
    let key = (repo, number, head.clone());
    host.github().update(|g| {
        g.pull_files_errors.remove(&key);
        g.pull_files_loading = Some(key.clone());
    });
    if !host.ask(Call::GitHubPullFiles { project, number, head }) {
        host.github().update(|g| {
            if g.pull_files_loading.as_ref() == Some(&key) {
                g.pull_files_loading = None;
            }
            g.pull_files_errors.insert(key, "Could not reach the host to load changed files.".to_owned());
        });
    }
}

fn check_sort_rank(item: &CheckItem) -> u8 {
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

fn checks_tab_badge(checks: &[CheckItem]) -> Option<(SharedString, GitHubTone)> {
    if checks.is_empty() {
        return None;
    }
    let failed = checks.iter().filter(|c| check_sort_rank(c) == 0).count();
    if failed > 0 {
        return Some((SharedString::from(format!("{failed} failed")), GitHubTone::Danger));
    }
    let waiting = checks.iter().filter(|c| matches!(check_sort_rank(c), 1 | 2)).count();
    if waiting > 0 {
        return Some((SharedString::from(format!("{waiting} running")), GitHubTone::Warning));
    }
    let passed = checks.iter().filter(|c| check_sort_rank(c) == 3).count();
    let tone = if passed > 0 { GitHubTone::Success } else { GitHubTone::Neutral };
    Some((SharedString::from(checks.len().to_string()), tone))
}

fn checks_summary_status(checks: &[CheckItem]) -> View {
    let total = checks.len();
    let failed = checks.iter().filter(|c| check_sort_rank(c) == 0).count();
    let awaiting = checks.iter().filter(|c| check_sort_rank(c) == 1).count();
    let running = checks.iter().filter(|c| check_sort_rank(c) == 2).count();
    let passed = checks.iter().filter(|c| check_sort_rank(c) == 3).count();
    if failed > 0 {
        let noun = if failed == 1 { "check" } else { "checks" };
        gh_status(
            Icon::Conflict,
            GitHubTone::Danger,
            format!("{failed} of {total} {noun} failed"),
            (running > 0).then(|| SharedString::from(format!("{running} still running"))),
        )
    } else if awaiting > 0 {
        let noun = if awaiting == 1 { "check" } else { "checks" };
        gh_status(Icon::Eye, GitHubTone::Warning, format!("{awaiting} {noun} awaiting approval"), None)
    } else if running > 0 {
        let noun = if running == 1 { "check" } else { "checks" };
        gh_status(Icon::Arc, GitHubTone::Warning, format!("{running} of {total} {noun} running"), None)
    } else if passed > 0 {
        let noun = if total == 1 { "check" } else { "checks" };
        gh_status(Icon::Check, GitHubTone::Success, format!("All {total} {noun} passed"), None)
    } else {
        let noun = if total == 1 { "check" } else { "checks" };
        gh_status(Icon::Check, GitHubTone::Neutral, format!("{total} {noun} completed"), None)
    }
}

/// A pull request's glyph in the colour GitHub gives its state: open green, a draft grey, merged
/// purple, closed red. What fails or conflicts is said beside it.
fn pr_glyph_tone(state: &str, draft: bool) -> (Icon, GitHubTone) {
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
fn issue_tone(state: &str) -> GitHubTone {
    if state.eq_ignore_ascii_case("open") { GitHubTone::Success } else { GitHubTone::Done }
}

fn check_tone(item: &CheckItem) -> (GitHubTone, String) {
    if item.awaiting_approval {
        return (GitHubTone::Warning, "Awaiting approval".to_owned());
    }
    match item.conclusion.as_str() {
        "failure" | "timed_out" | "startup_failure" | "error" => (GitHubTone::Danger, "Failed".to_owned()),
        "success" => (GitHubTone::Success, "Passed".to_owned()),
        "skipped" | "neutral" | "cancelled" => (GitHubTone::Neutral, item.conclusion.clone()),
        _ if item.status != "completed" && !item.status.is_empty() => (GitHubTone::Warning, "Running".to_owned()),
        _ => (GitHubTone::Neutral, item.status.clone()),
    }
}

fn project_name(host: Host, project: &ProjectId) -> SharedString {
    host.projects()
        .into_iter()
        .find(|(p, _)| p.id == *project)
        .map(|(p, _)| SharedString::from(p.name))
        .unwrap_or_default()
}

/// The list of pull requests or issues browsed, its filter and state above it. Its rows show which one is
/// picked; a `chevron` on each says it opens instead of the list (no room beside it).
fn list_pane(host: Host, open: Open, chevron: bool) -> View {
    let browsed = browsed(open);
    let query = signal(untracked(browsed).map(|b| b.query).unwrap_or_default());
    let kind = computed(move || browsed().map_or(GitHubKind::PullRequest, |b| b.kind));
    let all = computed(move || browsed().is_some_and(|b| b.project.is_none()));

    let state_toggle = segmented_words(
        "Item state",
        vec![("open", "Open"), ("all", "All")],
        move || if browsed().is_some_and(|b| b.state == "all") { "all" } else { "open" },
        move |picked| {
            browse_with(host, open, |b| {
                b.state = picked.to_owned();
                b.query = query.get_untracked();
            });
        },
    );
    let search = gh_search_input(
        move || query.get(),
        "Filter\u{2026}",
        move |text| query.set(text),
        move || browse_with(host, open, |b| b.query = query.get_untracked()),
        move || {
            query.set(String::new());
            browse_with(host, open, |b| b.query.clear());
        },
    );
    let controls = view()
        .flex_shrink_0()
        .px_3()
        .py_2p5()
        .gap_2()
        .border_b_1()
        .border_color(|| theme().border)
        .child((!heads_in_bar()).then(|| heads(host, open, true)))
        .child(
            view().flex_row().items_center().gap_2().child(search).child(view().flex_shrink_0().child(state_toggle)),
        );

    let listed = computed(move || host.github().with(|g| (g.list.clone(), g.list_loading, g.list_error.clone())));
    let items = dynamic(move || {
        let (list, loading, list_error) = listed.get();
        let kind = kind.get();
        let all = all.get();
        if loading && list.is_none() {
            return quiet("Loading from GitHub\u{2026}");
        }
        let Some(list) = list else {
            if let Some(why) = list_error.filter(|w| !w.trim().is_empty()) {
                return view()
                    .flex_1()
                    .py_6()
                    .px_6()
                    .items_center()
                    .justify_center()
                    .child(label(why, Type::Meta).text_center().text_pretty().text_color(|| theme().muted_foreground))
                    .into_element();
            }
            return quiet("Could not load GitHub items. Make sure `gh auth login` is signed in.");
        };
        let quota_note = (!list.note.is_empty()).then(|| {
            let text = SharedString::from(list.note.clone());
            note(move || text.clone())
        });
        let now_ms = host.now_ms();
        let names: Vec<(ProjectId, String)> =
            untracked(|| on_github(host)).into_iter().map(|p| (p.id, p.name)).collect();
        let shown = untracked(browsed).and_then(|b| b.project);
        let where_of = move |listed: &Option<ProjectId>| listed.clone().or_else(|| shown.clone());
        let named = move |project: &Option<ProjectId>| {
            let project = project.as_ref()?;
            all.then(|| names.iter().find(|(id, _)| id == project).map(|(_, name)| name.clone()))?
        };
        let is_picked = move |project: Option<ProjectId>, number: u64| {
            let picked = computed(move || {
                browsed()
                    .and_then(|b| b.picked)
                    .is_some_and(|p| p.kind == kind && p.number == number && Some(&p.project) == project.as_ref())
            });
            move || picked.get()
        };
        let rows: Vec<AnyElement> = if kind == GitHubKind::Issue {
            list.issues
                .into_iter()
                .map(|issue| {
                    let number = issue.number;
                    let project = where_of(&issue.project);
                    let age =
                        if issue.updated_ms > 0 { timeline::brief(now_ms, issue.updated_ms) } else { String::new() };
                    let mut parts: Vec<String> = named(&project).into_iter().collect();
                    if !issue.author.is_empty() {
                        parts.push(format!("@{}", issue.author));
                    }
                    if issue.comment_count > 0 {
                        parts.push(format!("{} comments", issue.comment_count));
                    }
                    let mut pills: Vec<View> =
                        issue.linked_sessions.iter().map(|s| gh_meta_pill(s.0.clone())).collect();
                    pills.extend(issue.labels.iter().take(2).cloned().map(gh_meta_pill));
                    let spoken = SharedString::from(format!("Issue #{}: {}", issue.number, issue.title));
                    let selected = is_picked(project.clone(), number);
                    gh_item_row(
                        Icon::Issue,
                        issue_tone(&issue.state),
                        number,
                        issue.title.into(),
                        age.into(),
                        parts.join(" \u{b7} ").into(),
                        pills,
                        spoken,
                        selected,
                        chevron,
                        move || picked_row(host, open, project.clone(), GitHubKind::Issue, number),
                    )
                    .into_element()
                })
                .collect()
        } else {
            list.pulls
                .into_iter()
                .map(|pull| {
                    let number = pull.number;
                    let project = where_of(&pull.project);
                    let (glyph, tone) = pr_glyph_tone(&pull.state, pull.draft);
                    let age =
                        if pull.updated_ms > 0 { timeline::brief(now_ms, pull.updated_ms) } else { String::new() };
                    let mut parts: Vec<String> = named(&project).into_iter().collect();
                    if !pull.author.is_empty() {
                        parts.push(format!("@{}", pull.author));
                    }
                    if !pull.head_branch.is_empty() {
                        parts.push(pull.head_branch.clone());
                    }
                    let spoken = SharedString::from(format!("Pull request #{}: {}", pull.number, pull.title));
                    let pills = pull_pills(&pull);
                    let selected = is_picked(project.clone(), number);
                    gh_item_row(
                        glyph,
                        tone,
                        number,
                        pull.title.into(),
                        age.into(),
                        parts.join(" \u{b7} ").into(),
                        pills,
                        spoken,
                        selected,
                        chevron,
                        move || picked_row(host, open, project.clone(), GitHubKind::PullRequest, number),
                    )
                    .into_element()
                })
                .collect()
        };
        if rows.is_empty() {
            let none = if kind == GitHubKind::Issue { "No matching issues." } else { "No matching pull requests." };
            return view().w_full().min_w(px(0.0)).gap_3().child(quota_note).child(quiet(none)).into_element();
        }
        view().w_full().min_w(px(0.0)).gap_1().child(quota_note).children(rows).into_element()
    });

    let rows = scroll()
        .flex_1()
        .min_h(px(0.0))
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .child(view().w_full().max_w(px(READING)).self_center().px_2().py_2().child(items));
    view().flex_1().min_h(px(0.0)).child(controls).child(rows)
}

/// A row pressed: the pull request or issue it is, in its project, picked; one listed by a host
/// that does not say which project it is in cannot be.
fn picked_row(host: Host, open: Open, project: Option<ProjectId>, kind: GitHubKind, number: u64) {
    if let Some(project) = project {
        pick(host, open, Some(Picked { project, kind, number }));
    }
}

/// What a listed pull request is besides its title: its sessions, a draft or a fork, whether it
/// conflicts, how its checks and reviews stand.
fn pull_pills(pull: &PullSummary) -> Vec<View> {
    let mut pills: Vec<View> = pull.linked_sessions.iter().map(|s| gh_meta_pill(s.0.clone())).collect();
    if pull.draft {
        pills.push(gh_meta_pill("Draft"));
    }
    if pull.fork {
        pills.push(gh_meta_pill("Fork"));
    }
    if pull.mergeable == Mergeability::Conflicting && pull.state.eq_ignore_ascii_case("open") {
        pills.push(gh_badge(Icon::Conflict, "Conflicts", GitHubTone::Danger));
    }
    match pull.checks {
        CheckRollup::Failed => pills.push(gh_badge(Icon::Conflict, "Checks failed", GitHubTone::Danger)),
        CheckRollup::Pending => pills.push(gh_badge(Icon::Arc, "Running", GitHubTone::Warning)),
        CheckRollup::AwaitingApproval => pills.push(gh_badge(Icon::Eye, "Needs approval", GitHubTone::Warning)),
        CheckRollup::Passed => pills.push(gh_badge(Icon::Check, "Checks passed", GitHubTone::Success)),
        CheckRollup::None | CheckRollup::Unknown => {}
    }
    match pull.review_decision {
        ReviewDecision::Approved => pills.push(gh_badge(Icon::Check, "Approved", GitHubTone::Success)),
        ReviewDecision::ChangesRequested => {
            pills.push(gh_badge(Icon::Comment, "Changes requested", GitHubTone::Danger))
        }
        _ => {}
    }
    if let Some(ref rev_sha) = pull.reviewed_head_sha {
        if rev_sha == &pull.head_sha {
            pills.push(gh_meta_pill("Reviewed"));
        } else {
            pills.push(gh_badge(Icon::Refresh, "New commits", GitHubTone::Accent));
        }
    }
    pills
}

/// Whether the project and kind listed sit in the full-width top bar: only on a computer with
/// room for the list beside the one picked (inside the window's title bar). On a phone, tablet,
/// or narrow desktop window they sit in the list header directly above the filter row.
fn heads_in_bar() -> bool {
    is_desktop() && panes()
}

/// Which project is listed and whether pull requests or issues. When `fill` is true (stacked
/// above the filter row in the list header), the kind segmented control stays on the same row and
/// expands to the trailing edge so it aligns with the Open / All control below, letting long
/// project names truncate inside the picker.
fn heads(host: Host, open: Open, fill: bool) -> View {
    let kind = computed(move || browsed(open)().map_or(GitHubKind::PullRequest, |b| b.kind));
    let ways = vec![("pr", Icon::PullRequest, "Pull requests"), ("issue", Icon::Issue, "Issues")];
    let chosen = move || if kind.get() == GitHubKind::Issue { "issue" } else { "pr" };
    let on_choose = move |picked: &'static str| {
        let next = if picked == "issue" { GitHubKind::Issue } else { GitHubKind::PullRequest };
        browse_with(host, open, |b| b.kind = next);
    };
    let tabs = if fill {
        segmented_fill("GitHub kind", ways, chosen, on_choose)
    } else {
        segmented("GitHub kind", ways, chosen, on_choose)
    };
    view()
        .flex_row()
        .when(!fill, |v| v.flex_wrap())
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(project_pick(host, open))
        .child(view().flex_shrink_0().when(fill, |v| v.flex_grow(1.0)).child(tabs))
}

/// Which of the host's projects on GitHub is listed, all of them first; none while there is
/// only one.
fn project_pick(host: Host, open: Open) -> impl IntoElement {
    let projects = computed(move || {
        let each =
            on_github(host).into_iter().map(|p| Pick { key: p.id.0.into(), name: p.name.into(), about: "".into() });
        let all = Pick { key: "".into(), name: "All projects".into(), about: "".into() };
        std::iter::once(all).chain(each).collect::<Vec<_>>()
    });
    let chosen = move || browsed(open)().and_then(|b| b.project).map_or_else(SharedString::default, |p| p.0.into());
    let choose = move |key: &SharedString| {
        let project = (!key.is_empty()).then(|| ProjectId(key.to_string()));
        browse_with(host, open, |b| {
            if project.as_ref().is_some_and(|p| b.picked.as_ref().is_some_and(|picked| picked.project != *p)) {
                b.picked = None;
            }
            b.project = project;
        });
    };
    let many = computed(move || projects.with(|all| all.len() > 2));
    when(
        move || many.get(),
        move || {
            view().min_w(px(0.0)).flex_shrink(1.0).child(pick_one(
                || "Project".into(),
                move || projects.get(),
                chosen,
                choose,
            ))
        },
    )
}

/// A word where a list or a pull request would be: on its way, missing, or none.
fn quiet(says: &'static str) -> AnyElement {
    view()
        .flex_1()
        .py_6()
        .px_6()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_pretty().text_color(|| theme().muted_foreground))
        .into_element()
}

fn format_state(state: &str, draft: bool) -> String {
    if draft {
        return "Draft".to_owned();
    }
    let lower = state.to_ascii_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

fn pull_detail_view(host: Host, mode: DetailMode, project: ProjectId, detail: PullDetail) -> View {
    let s = detail.summary.clone();

    let (glyph, tone) = pr_glyph_tone(&s.state, s.draft);
    let mut badges = vec![gh_state(glyph, format_state(&s.state, s.draft), tone)];
    if s.fork {
        badges.push(gh_meta_pill("Fork PR"));
    }
    if s.mergeable == Mergeability::Conflicting && s.state.eq_ignore_ascii_case("open") {
        badges.push(gh_badge(Icon::Conflict, "Merge conflicts", GitHubTone::Danger));
    }
    match s.review_decision {
        ReviewDecision::Approved => badges.push(gh_badge(Icon::Check, "Approved", GitHubTone::Success)),
        ReviewDecision::ChangesRequested => {
            badges.push(gh_badge(Icon::Comment, "Changes requested", GitHubTone::Danger))
        }
        _ => {}
    }
    if let Some(ref rev_sha) = s.reviewed_head_sha {
        let short = rev_sha.get(..7).unwrap_or(rev_sha);
        if rev_sha == &s.head_sha {
            badges.push(gh_meta_pill(format!("Reviewed at {short}")));
        } else {
            badges.push(gh_badge(Icon::Refresh, "Updated since review", GitHubTone::Accent));
        }
    }

    let now_ms = host.now_ms();
    let active_tab = signal("conversation");
    let show_resolved = signal(false);

    let branch_line = SharedString::from(format!(
        "{} \u{2192} {} \u{b7} +{} -{} ({} files)",
        s.head_branch, s.base_branch, detail.additions, detail.deletions, detail.changed_files
    ));
    let meta_block = view()
        .gap_1p5()
        .child(label(move || branch_line.clone(), Type::Meta).text_color(|| theme().muted_foreground))
        .child(linked_sessions_bar(host, mode, &s.linked_sessions));

    let prose = gh_markdown(host, display_body(&detail.body));

    let comments_section = (!detail.comments.is_empty()).then(|| {
        let heading = SharedString::from(format!("Comments ({})", detail.comments.len()));
        let rows: Vec<View> = detail
            .comments
            .iter()
            .map(|c| {
                let age = if c.updated_ms > 0 { timeline::brief(now_ms, c.updated_ms) } else { String::new() };
                gh_comment_card(c.author.clone(), age, gh_markdown(host, c.body.trim().to_owned()))
            })
            .collect();
        view()
            .gap_2()
            .child(
                label(move || heading.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground),
            )
            .children(rows)
    });

    let build_thread_card = |t: &alton_proto::ReviewThread| {
        let entries: Vec<(String, String, View)> = t
            .entries()
            .into_iter()
            .map(|c| {
                let age = if c.updated_ms > 0 { timeline::brief(now_ms, c.updated_ms) } else { String::new() };
                (c.author, age, gh_markdown(host, c.body.trim().to_owned()))
            })
            .collect();
        gh_review_thread_card(t.path.clone(), t.line, t.resolved, entries)
    };

    let unresolved: Vec<_> = detail.threads.iter().filter(|t| !t.resolved).collect();
    let threads_section = (!unresolved.is_empty()).then(|| {
        let heading = SharedString::from(format!("Review comments ({})", unresolved.len()));
        let rows: Vec<View> = unresolved.into_iter().map(build_thread_card).collect();
        view()
            .gap_2()
            .child(
                label(move || heading.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground),
            )
            .children(rows)
    });

    let resolved: Vec<_> = detail.threads.iter().filter(|t| t.resolved).cloned().collect();
    let resolved_count = resolved.len();
    let resolved_stored = stored(resolved);
    let resolved_section = (resolved_count > 0).then(|| {
        let noun = if resolved_count == 1 { "resolved thread" } else { "resolved threads" };
        let toggle = gh_section_toggle(
            move || show_resolved.get(),
            SharedString::from(format!("Hide {resolved_count} {noun}")),
            SharedString::from(format!("Show {resolved_count} {noun}")),
            move || show_resolved.update(|open| *open = !*open),
        );
        let list = when(
            move || show_resolved.get(),
            move || {
                let rows: Vec<View> = resolved_stored.with(|threads| {
                    threads
                        .iter()
                        .map(|t| {
                            let entries: Vec<(String, String, View)> = t
                                .entries()
                                .into_iter()
                                .map(|c| {
                                    let age = if c.updated_ms > 0 {
                                        timeline::brief(now_ms, c.updated_ms)
                                    } else {
                                        String::new()
                                    };
                                    (c.author, age, gh_markdown(host, c.body.trim().to_owned()))
                                })
                                .collect();
                            gh_review_thread_card(t.path.clone(), t.line, t.resolved, entries)
                        })
                        .collect()
                });
                view().gap_2().children(rows)
            },
        );
        view().gap_2().child(toggle).child(list)
    });

    let mut sorted_checks = detail.checks.clone();
    sorted_checks.sort_by_key(check_sort_rank);
    let checks_badge = checks_tab_badge(&sorted_checks);
    let conversation_total = detail.comments.len() + detail.threads.len();
    let conversation_badge =
        (conversation_total > 0).then(|| (SharedString::from(conversation_total.to_string()), GitHubTone::Neutral));
    let files_badge =
        (detail.changed_files > 0).then(|| (SharedString::from(detail.changed_files.to_string()), GitHubTone::Neutral));

    let files_key = stored((s.repo.clone(), s.number, s.head_sha.clone()));
    let files_proj = stored(project.clone());
    let fetch_files = move || {
        let (repo, number, head) = files_key.get();
        request_pull_files(host, files_proj.get(), repo, number, head);
    };
    let ensure_files = move || {
        let needs = files_key.with(|k| {
            host.github().with_untracked(|g| !g.pull_files.contains_key(k) && g.pull_files_loading.as_ref() != Some(k))
        });
        if needs {
            fetch_files();
        }
    };

    let tab_bar = gh_detail_tabs(
        vec![
            GhDetailTab { key: "conversation", glyph: Icon::Comment, label: "Conversation", badge: conversation_badge },
            GhDetailTab { key: "checks", glyph: Icon::Check, label: "Checks", badge: checks_badge },
            GhDetailTab { key: "files", glyph: Icon::Changes, label: "Files", badge: files_badge },
        ],
        move || active_tab.get(),
        move |key| {
            active_tab.set(key);
            if key == "files" {
                ensure_files();
            }
        },
    );

    let comment_composer = comment_box(host, project.clone(), GitHubKind::PullRequest, s.number);
    let checks_project = project.clone();
    let head_sha = s.head_sha.clone();

    let title: SharedString = format!("#{} {}", s.number, s.title).into();
    let of = item_of(host, &project, &s.author);
    let head = (!mode.is_stage()).then(|| {
        let (glyph, tone) = pr_glyph_tone(&s.state, s.draft);
        gh_detail_head(glyph, tone, title.clone(), of.clone(), s.url.clone())
    });
    let stage_title = mode.is_stage().then(|| stage_detail_title(title, of));
    let offers = if s.state.eq_ignore_ascii_case("merged") {
        merged_offers(host, project, &detail)
    } else {
        pull_offers(host, mode, project, &detail)
    };
    let foot = gh_detail_foot(offers);

    let conversation_body = detail_column(
        mode,
        view()
            .gap_4()
            .child(stage_title)
            .child(view().flex_row().flex_wrap().items_center().gap_1p5().children(badges))
            .child(meta_block)
            .child(prose)
            .child(comments_section)
            .child(threads_section)
            .child(resolved_section)
            .child(comment_composer),
    );

    let checks_body = if sorted_checks.is_empty() {
        detail_column(mode, view().child(quiet("No checks reported for this pull request.")))
    } else {
        let summary = checks_summary_status(&sorted_checks);
        let rows: Vec<AnyElement> = sorted_checks
            .iter()
            .map(|c| {
                let (tone, state) = check_tone(c);
                if tone == GitHubTone::Danger {
                    let expanded = signal(false);
                    let key = stored((head_sha.clone(), c.name.clone(), c.url.clone()));
                    let proj = stored(checks_project.clone());
                    let log_state = move || {
                        key.with(|k| {
                            host.github().with(|g| {
                                if let Some(text) = g.check_logs.get(k) {
                                    GhCheckLogState::Loaded(SharedString::from(text.clone()))
                                } else if g.check_log_loading.as_ref() == Some(k) {
                                    GhCheckLogState::Loading
                                } else if let Some(err) = g.check_log_errors.get(k) {
                                    GhCheckLogState::Error(SharedString::from(err.clone()))
                                } else {
                                    GhCheckLogState::Idle
                                }
                            })
                        })
                    };
                    let fetch = move || {
                        let (commit, check, url) = key.get();
                        request_check_log(host, proj.get(), commit, check, url);
                    };
                    let on_toggle = move || {
                        let opening = !expanded.get_untracked();
                        expanded.set(opening);
                        if opening && matches!(untracked(log_state), GhCheckLogState::Idle) {
                            fetch();
                        }
                    };
                    gh_check_log_row(
                        c.name.clone(),
                        state,
                        c.url.clone(),
                        move || expanded.get(),
                        log_state,
                        on_toggle,
                        fetch,
                    )
                    .into_element()
                } else {
                    gh_check_row(c.name.clone(), state, tone, c.url.clone()).into_element()
                }
            })
            .collect();
        detail_column(mode, view().gap_3().child(summary).child(view().gap_1().children(rows)))
    };

    let all_threads = stored(detail.threads.clone());
    let total_add = detail.additions;
    let total_del = detail.deletions;
    let files_body = dynamic(move || {
        let state = files_key.with(|k| {
            host.github().with(|g| {
                if let Some(files) = g.pull_files.get(k) {
                    Ok(Some(files.clone()))
                } else if g.pull_files_loading.as_ref() == Some(k) {
                    Ok(None)
                } else if let Some(err) = g.pull_files_errors.get(k) {
                    Err(err.clone())
                } else {
                    Ok(None)
                }
            })
        });
        match state {
            Ok(None) => detail_column(mode, view().child(quiet("Loading changed files\u{2026}"))).into_element(),
            Err(why) => detail_column(
                mode,
                view()
                    .gap_3()
                    .child(
                        label(move || SharedString::from(why.clone()), Type::Meta)
                            .text_pretty()
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(button(Variant::Default, Size::Sm, "Retry").self_start().on_press(fetch_files)),
            )
            .into_element(),
            Ok(Some(files)) if files.is_empty() => {
                detail_column(mode, view().child(quiet("No changed files."))).into_element()
            }
            Ok(Some(files)) => {
                let count = files.len();
                let auto_expand_all = count <= 5;
                let expanded_map: Signal<std::collections::HashSet<String>> = signal(
                    files
                        .iter()
                        .filter(|f| {
                            auto_expand_all || all_threads.with(|ts| ts.iter().any(|t| !t.resolved && t.path == f.path))
                        })
                        .map(|f| f.path.clone())
                        .collect(),
                );
                let all_paths = stored(files.iter().map(|f| f.path.clone()).collect::<Vec<_>>());
                let all_open = move || expanded_map.with(|set| set.len() == count);
                let toggle_all = (count > 1).then(|| {
                    let says = move || if all_open() { "Collapse all" } else { "Expand all" };
                    button(Variant::Default, Size::Sm, says).on_press(move || {
                        if all_open() {
                            expanded_map.set(std::collections::HashSet::new());
                        } else {
                            expanded_map.set(all_paths.get().into_iter().collect());
                        }
                    })
                });
                let noun = if count == 1 { "file" } else { "files" };
                let summary_text =
                    SharedString::from(format!("{count} {noun} changed \u{b7} +{total_add} -{total_del}"));
                let summary_bar = view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        label(move || summary_text.clone(), Type::Meta)
                            .tabular_nums()
                            .font_weight(STRONG)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(toggle_all);
                let cards: Vec<View> = files
                    .into_iter()
                    .map(|f| {
                        let path_key = stored(f.path.clone());
                        let file_threads: Vec<alton_proto::ReviewThread> =
                            all_threads.with(|ts| ts.iter().filter(|t| t.path == f.path).cloned().collect());
                        let thread_count = file_threads.len();
                        let threads_stored = stored(file_threads);
                        let is_open = move || path_key.with(|p| expanded_map.with(|set| set.contains(p)));
                        let on_toggle = move || {
                            let p = path_key.get();
                            expanded_map.update(|set| {
                                if !set.remove(&p) {
                                    set.insert(p);
                                }
                            });
                        };
                        let build_threads = move || {
                            threads_stored.with(|ts| {
                                ts.iter()
                                    .map(|t| {
                                        let entries: Vec<(String, String, View)> = t
                                            .entries()
                                            .into_iter()
                                            .map(|c| {
                                                let age = if c.updated_ms > 0 {
                                                    timeline::brief(now_ms, c.updated_ms)
                                                } else {
                                                    String::new()
                                                };
                                                (c.author, age, gh_markdown(host, c.body.trim().to_owned()))
                                            })
                                            .collect();
                                        gh_review_thread_card(t.path.clone(), t.line, t.resolved, entries)
                                    })
                                    .collect()
                            })
                        };
                        gh_file_diff_card(
                            f.path,
                            f.status,
                            f.additions,
                            f.deletions,
                            f.patch,
                            thread_count,
                            is_open,
                            on_toggle,
                            build_threads,
                        )
                    })
                    .collect();
                detail_column(mode, view().gap_3().child(summary_bar).children(cards)).into_element()
            }
        }
    });

    let page_width = signal(360.0_f32);
    let page = view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("gh-pr-tabs-body")
        .on_layout(move |bounds: &Bounds<Points>| {
            if bounds.size.width.0 > 0.0 && (page_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
                page_width.set(bounds.size.width.0);
            }
        })
        .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(10.0)))
        .pan_enabled(move || !is_desktop() && active_tab.get() != "files")
        .on_pan_end(move |event: &PanEvent| {
            // Leave the leading edge to native back-swipe or iPad list-reveal.
            if event.origin.x.0 <= 24.0 {
                return;
            }
            let width = page_width.get_untracked().max(240.0);
            let dx = event.translation.x.0;
            let step = if dx < 0.0
                && swipe_committed(event.cancelled, -dx, -event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
            {
                Some(1_isize)
            } else if dx > 0.0
                && swipe_committed(event.cancelled, dx, event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
            {
                Some(-1_isize)
            } else {
                None
            };
            if let Some(dir) = step
                && let Some(next) = next_pr_tab(active_tab.get_untracked(), dir)
            {
                active_tab.set(next);
                if next == "files" {
                    ensure_files();
                }
            }
        })
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                .style_when(move || active_tab.get() != "conversation", |s| s.hidden())
                .child(conversation_body),
        )
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                .style_when(move || active_tab.get() != "checks", |s| s.hidden())
                .child(checks_body),
        )
        .child(
            scroll()
                .flex_1()
                .min_h(px(0.0))
                .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
                .style_when(move || active_tab.get() != "files", |s| s.hidden())
                .child(files_body),
        );
    view().flex_1().min_h(px(0.0)).child(head).child(tab_bar).child(page).child(foot)
}

/// Steps from `current` PR detail tab by `dir` (`+1` forward on swipe left, `-1` backward on swipe right).
fn next_pr_tab(current: &'static str, dir: isize) -> Option<&'static str> {
    const TABS: [&str; 3] = ["conversation", "checks", "files"];
    let at = TABS.iter().position(|&t| t == current)? as isize;
    let next = at + dir;
    (0..TABS.len() as isize).contains(&next).then(|| TABS[next as usize])
}

/// What a pull request or an issue is of, beside its title: its project and who opened it.
fn item_of(host: Host, project: &ProjectId, author: &str) -> SharedString {
    let name = untracked(|| project_name(host, project));
    match (name.is_empty(), author.is_empty()) {
        (_, true) => name,
        (true, false) => format!("@{author}").into(),
        (false, false) => format!("{name} \u{b7} @{author}").into(),
    }
}

/// What the foot of a pull request not merged offers: whether it merges without conflicts while
/// it is open, the sessions to start on it, and merging it in place without shifting the footer's
/// height or nesting another card.
fn pull_offers(host: Host, mode: DetailMode, project: ProjectId, detail: &PullDetail) -> View {
    let s = &detail.summary;
    let merging = signal(false);
    let toggled = signal(false);
    let asked = asked(host);
    let default_method = detail.allowed_merge_methods.first().copied().unwrap_or(MergeMethod::Squash);
    let chosen_method = signal(default_method);

    let allowed_methods = stored(detail.allowed_merge_methods.clone());
    let merge_proj = stored(project.clone());
    let merge_sha = stored(s.head_sha.clone());
    let merge_num = s.number;
    let merge_base = stored(s.base_branch.clone());
    let merge_session = stored(s.linked_sessions.first().cloned());

    let merge_confirm = when(
        move || merging.get(),
        move || {
            on_key_with("escape", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| {
                if asked().is_none() {
                    merging.set(false);
                }
            });
            let short = SharedString::from(merge_sha.with(|sha| sha.get(..7).unwrap_or(sha).to_owned()));
            let summary_says = move || {
                let verb = match chosen_method.get() {
                    MergeMethod::Squash => "Squash into",
                    MergeMethod::Merge => "Merge into",
                    MergeMethod::Rebase => "Rebase onto",
                };
                SharedString::from(format!("{verb} {}", merge_base.get()))
            };
            let method_picks = move || {
                allowed_methods
                    .get()
                    .into_iter()
                    .map(|m| match m {
                        MergeMethod::Squash => Pick {
                            key: "squash".into(),
                            name: "Squash".into(),
                            about: "Combine commits into one".into(),
                        },
                        MergeMethod::Merge => {
                            Pick { key: "merge".into(), name: "Merge".into(), about: "Create a merge commit".into() }
                        }
                        MergeMethod::Rebase => Pick {
                            key: "rebase".into(),
                            name: "Rebase".into(),
                            about: "Replay commits onto base".into(),
                        },
                    })
                    .collect::<Vec<_>>()
            };
            let chosen_key = move || -> SharedString {
                match chosen_method.get() {
                    MergeMethod::Squash => "squash".into(),
                    MergeMethod::Merge => "merge".into(),
                    MergeMethod::Rebase => "rebase".into(),
                }
            };
            let pick_method = move |picked: &SharedString| {
                chosen_method.set(match picked.as_str() {
                    "merge" => MergeMethod::Merge,
                    "rebase" => MergeMethod::Rebase,
                    _ => MergeMethod::Squash,
                });
            };
            let method_control = allowed_methods.with(|m| m.len() > 1).then(|| {
                pick_sm(|| "Merge method".into(), method_picks, chosen_key, move || asked().is_some(), pick_method)
            });
            let says = move || if asked() == Some(GitHubAct::Merge) { "Merging\u{2026}" } else { "Confirm merge" };
            let confirm =
                button(Variant::Primary, Size::Sm, says).disabled(move || asked().is_some()).on_press(move || {
                    let call = Call::GitHubMerge {
                        project: merge_proj.get(),
                        number: merge_num,
                        expected_head_sha: merge_sha.get(),
                        method: chosen_method.get(),
                        session: merge_session.get(),
                    };
                    act(host, GitHubAct::Merge, call);
                });
            let cancel = button(Variant::Default, Size::Sm, "Cancel")
                .disabled(move || asked().is_some())
                .on_press(move || merging.set(false));
            let block = view().gap_2p5().child(gh_merge_summary(summary_says, short)).child(
                view().flex_row().flex_wrap().items_center().gap_2().child(confirm).child(method_control).child(cancel),
            );
            if reduce_motion() {
                block
            } else {
                let enters = motion().entering(words_rise());
                block.bind_motion(&enters)
            }
        },
    );

    let is_open = s.state.eq_ignore_ascii_case("open");
    let summary_for_rest = stored(s.clone());
    let link_for_review = stored(pr_link(s));
    let link_for_carry = stored(pr_link(s));
    let link_for_conflict = stored(pr_link(s));
    let branching_pr = Branching::PullRequest { number: s.number, branch: s.head_branch.clone(), fork: s.fork };
    let review_prompt = stored(pr_review_prompt(detail));
    let carry_prompt = stored(pr_carry_on_prompt(detail));
    let conflict_prompt = stored(pr_conflict_prompt(detail));

    let proj_rev = stored(project.clone());
    let proj_carry = stored(project.clone());
    let proj_conf = stored(project);
    let b_rev = stored(branching_pr.clone());
    let b_carry = stored(branching_pr.clone());
    let b_conf = stored(branching_pr);

    let can_merge = is_open && s.mergeable != Mergeability::Conflicting && !s.head_sha.is_empty();
    let has_conflicts = is_open && s.mergeable == Mergeability::Conflicting;
    let review_variant = if can_merge || has_conflicts { Variant::Default } else { Variant::Primary };

    let resting = when(
        move || !merging.get(),
        move || {
            let review_btn = button(review_variant, Size::Sm, "Review PR").on_press(move || {
                start_session(host, mode, proj_rev.get(), link_for_review.get(), b_rev.get(), review_prompt.get());
            });
            let carry_btn = button(Variant::Default, Size::Sm, "Carry on / Fix").on_press(move || {
                start_session(host, mode, proj_carry.get(), link_for_carry.get(), b_carry.get(), carry_prompt.get());
            });
            let conflict_btn = has_conflicts.then(|| {
                button(Variant::Primary, Size::Sm, "Resolve conflicts").on_press(move || {
                    start_session(
                        host,
                        mode,
                        proj_conf.get(),
                        link_for_conflict.get(),
                        b_conf.get(),
                        conflict_prompt.get(),
                    );
                })
            });
            let merge_btn = can_merge.then(|| {
                button(Variant::Primary, Size::Sm, "Merge PR").on_press(move || {
                    toggled.set(true);
                    merging.set(true);
                })
            });
            let status = is_open.then(|| summary_for_rest.with(|s| conflicts(s)));
            let actions = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(merge_btn)
                .child(conflict_btn)
                .child(carry_btn)
                .child(review_btn);
            let block = view().gap_2p5().child(status).child(actions);
            if toggled.get_untracked() && !reduce_motion() {
                let enters = motion().entering(words_rise());
                block.bind_motion(&enters)
            } else {
                block
            }
        },
    );

    view().child(resting).child(merge_confirm)
}

/// Whether an open pull request merges into its base without conflicts, as GitHub's merge box
/// says it.
fn conflicts(s: &PullSummary) -> View {
    let base = &s.base_branch;
    match s.mergeable {
        Mergeability::Mergeable => {
            gh_status(Icon::Check, GitHubTone::Success, format!("No conflicts with {base}"), None)
        }
        Mergeability::Conflicting => gh_status(
            Icon::Conflict,
            GitHubTone::Danger,
            format!("Conflicts with {base}"),
            Some("They must be resolved before it can be merged.".into()),
        ),
        Mergeability::Unknown => gh_status(
            Icon::Arc,
            GitHubTone::Warning,
            format!("Conflicts with {base} not known yet"),
            Some("GitHub is still checking. Open it again in a moment.".into()),
        ),
    }
}

/// What the foot of a merged pull request says and offers, as GitHub's does: where it merged and
/// what is left of its branch, deleting that branch while some is left, and reverting it.
fn merged_offers(host: Host, project: ProjectId, detail: &PullDetail) -> View {
    let s = &detail.summary;
    let (number, branch) = (s.number, &s.head_branch);
    let then = match detail.branch {
        BranchLeft::Deletable => Some(format!("Its branch, {branch}, can be deleted.")),
        BranchLeft::Deleted => Some(format!("Its branch, {branch}, is deleted.")),
        BranchLeft::Kept => None,
    };
    let merged = gh_status(
        Icon::Merged,
        GitHubTone::Done,
        format!("Merged into {}", s.base_branch),
        then.map(SharedString::from),
    );
    let asked = asked(host);
    let deleting = project.clone();
    let delete = (detail.branch == BranchLeft::Deletable).then(|| {
        let says =
            move || if asked() == Some(GitHubAct::DeleteBranch) { "Deleting branch\u{2026}" } else { "Delete branch" };
        button(Variant::Default, Size::Sm, says).disabled(move || asked().is_some()).on_press(move || {
            act(host, GitHubAct::DeleteBranch, Call::GitHubDeleteBranch { project: deleting.clone(), number })
        })
    });
    let says = move || if asked() == Some(GitHubAct::Revert) { "Reverting\u{2026}" } else { "Revert" };
    let revert = button(Variant::Default, Size::Sm, says)
        .disabled(move || asked().is_some())
        .on_press(move || act(host, GitHubAct::Revert, Call::GitHubRevert { project: project.clone(), number }));
    view().gap_2p5().child(merged).child(view().flex_row().flex_wrap().gap_2().child(delete).child(revert))
}

/// Inline links for the sessions linked to a pull request or issue.
fn linked_sessions_bar(host: Host, mode: DetailMode, sessions: &[SessionId]) -> Option<View> {
    if sessions.is_empty() {
        return None;
    }
    let heading = if sessions.len() == 1 { "Session:" } else { "Sessions:" };
    let mut row = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_1()
        .child(label(heading, Type::Meta).text_color(|| theme().muted_foreground));
    for (i, sid) in sessions.iter().cloned().enumerate() {
        if i > 0 {
            row = row.child(label("\u{b7}", Type::Meta).text_color(|| theme().muted_foreground));
        }
        let link = gh_session_link(sid.0.clone()).on_press(move || {
            mode.after_session_open(host);
            host.open(&sid);
        });
        row = row.child(link);
    }
    Some(row)
}

/// The project GitHub overlay: lists PRs & Issues, of one project or all of them, and shows the
/// one picked in-app with Action Intents, beside the list where there is room, else instead of it.
/// Its frame is made once, as it opens, and what it shows changes inside it: a frame made again
/// would open again, fading in over the sessions under it.
pub(super) fn screen(host: Host, open: Open) -> impl IntoElement {
    when(
        move || open.with(Option::is_some),
        move || {
            let empty = computed(move || matches!(open.get(), Some(GitHubPage::Empty)));
            if !is_desktop() {
                return touch_sheet(host, open, empty).into_element();
            }
            let middle =
                dynamic(move || (heads_in_bar() && !empty.get()).then(|| untracked(|| heads(host, open, false))));
            let tools = move || {
                (!empty.get()).then(|| {
                    small_icon_button(Icon::Refresh, || "Refresh GitHub".into()).on_press(move || refresh(host, open))
                })
            };
            let tools = dynamic(tools);
            let body =
                dynamic(move || {
                    if empty.get() {
                        return untracked(no_repositories).into_element();
                    }
                    untracked(|| {
                        for_form(move || {
                            if panes() { side_by_side(host, open).into_element() } else { one_at_a_time(host, open) }
                        })
                        .into_element()
                    })
                });
            let of = SharedString::default();
            result_frame_with(
                Icon::PullRequest,
                "GitHub",
                of,
                Some(middle),
                move || back(host, open),
                tools,
                Vec::new(),
                body,
            )
        },
    )
}

/// Touch GitHub sheet: on tablets (`panes()`), shows list beside detail with swipe-left collapse
/// and leading-edge swipe-right reveal; on phones (`!panes()`), pushes detail onto a native
/// [`nav_stack`] so iOS/Android swipe-back returns to the list while pull-down dismisses the sheet.
fn touch_sheet(host: Host, open: Open, empty: Memo<bool>) -> impl IntoElement {
    let list_hidden = signal(false);
    let has_picked = computed(move || !empty.get() && browsed(open)().is_some_and(|b| b.picked.is_some()));
    effect(move || {
        if !has_picked.get() && list_hidden.get_untracked() {
            list_hidden.set(false);
        }
    });
    let close_all = move || close(host, open);
    let make_trail = move || {
        vec![
            BarButton::new(
                "refresh-github",
                Icon::Refresh,
                "arrow.clockwise",
                || "Refresh GitHub".into(),
                move || refresh(host, open),
            )
            .shown_when(move || !empty.get()),
            BarButton::new("close-result", Icon::Close, "xmark", || "Back to sessions".into(), close_all),
        ]
    };

    for_form(move || {
        if panes() {
            let toggle = BarButton::new(
                "toggle-github-list",
                Icon::Sidebar,
                "sidebar.left",
                move || SharedString::from(if list_hidden.get() { "Show GitHub list" } else { "Hide GitHub list" }),
                move || {
                    glides();
                    list_hidden.update(|h| *h = !*h);
                },
            )
            .shown_when(move || has_picked.get());
            let body = dynamic(move || {
                if empty.get() {
                    return untracked(no_repositories).into_element();
                }
                untracked(|| side_by_side_touch(host, open, list_hidden, has_picked)).into_element()
            });
            let bar = PageBar::new(|| "GitHub".into()).lead(toggle).trail(make_trail());
            let root = stacked("github-split", Some(bar), close_all, sheet_page_body(body));
            return result_sheet_stack(root, None::<View>, close_all).into_element();
        }
        let picked = computed(move || (!empty.get()).then(|| browsed(open)().and_then(|b| b.picked)).flatten());
        let list_body = dynamic(move || {
            if empty.get() {
                untracked(no_repositories).into_element()
            } else {
                untracked(|| list_pane(host, open, true)).into_element()
            }
        });
        let root = stacked(
            "github-list",
            Some(PageBar::new(|| "GitHub".into()).trail(make_trail())),
            close_all,
            sheet_page_body(list_body),
        );
        let detail = dynamic(move || {
            let target = picked.get()?;
            let key =
                format!("github-{}-{}", if target.kind == GitHubKind::Issue { "issue" } else { "pr" }, target.number);
            let title = SharedString::from(format!("#{}", target.number));
            let bar = PageBar::new(move || title.clone()).trail(make_trail());
            Some(untracked(|| {
                stacked(key, Some(bar), move || pick(host, open, None), sheet_page_body(detail_pane(host, open)))
            }))
        });
        result_sheet_stack(root, detail, close_all).into_element()
    })
}

/// Tablet side-by-side GitHub view: swipe left across the list pane to collapse it for wider PR
/// reading, and swipe right from the leading edge of the detail pane to reveal it again.
fn side_by_side_touch(host: Host, open: Open, list_hidden: Signal<bool>, has_picked: Memo<bool>) -> View {
    let drag_x = animated_value(0.0);
    let slide_left = drag_x.node().interpolate(&[-LIST, 0.0], &[-LIST, 0.0]);
    let list = view()
        .w(px(LIST))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .border_r_1()
        .border_color(|| theme().border)
        .test_id("github-list-pane")
        .style_when(move || list_hidden.get(), |s| s.hidden())
        .bind_translate_x(&slide_left)
        .pan_values(Some(&drag_x), None)
        .pan_activation(
            PanActivation::default().direction(PanDirection::Left).active_offset_x(px(14.0)).fail_offset_y(px(10.0)),
        )
        .pan_enabled(move || !list_hidden.get() && has_picked.get())
        .on_pan_end(move |event: &PanEvent| {
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            if swipe_committed(event.cancelled, -dx, -event.velocity_x, LIST, SwipeRule::HORIZONTAL_PANE) {
                drag_x.set(0.0);
                glides();
                list_hidden.set(true);
            } else if dx >= 0.0 || reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, swipe_spring(event.velocity_x));
            }
        })
        .child(list_pane(host, open, false));

    let reveal_edge = when(
        move || list_hidden.get(),
        move || {
            view()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(24.0))
                .test_id("github-list-edge")
                .pan_activation(
                    PanActivation::default()
                        .direction(PanDirection::Right)
                        .active_offset_x(px(12.0))
                        .fail_offset_y(px(10.0)),
                )
                .on_pan_end(move |event: &PanEvent| {
                    let dx = event.translation.x.0;
                    if swipe_committed(event.cancelled, dx, event.velocity_x, LIST, SwipeRule::HORIZONTAL_PANE) {
                        glides();
                        list_hidden.set(false);
                    }
                })
        },
    );

    let detail = view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .relative()
        .overflow_hidden()
        .child(detail_pane(host, open))
        .child(reveal_edge);

    view().flex_1().min_h(px(0.0)).flex_row().child(list).child(detail)
}

/// The list, and beside it the one picked from it.
fn side_by_side(host: Host, open: Open) -> View {
    let list = view()
        .w(px(LIST))
        .flex_shrink_0()
        .min_h(px(0.0))
        .overflow_hidden()
        .border_r_1()
        .border_color(|| theme().border)
        .child(list_pane(host, open, false));
    view()
        .flex_1()
        .min_h(px(0.0))
        .flex_row()
        .child(list)
        .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).overflow_hidden().child(detail_pane(host, open)))
}

/// The list, or the one picked from it instead.
fn one_at_a_time(host: Host, open: Open) -> AnyElement {
    let shows_one = computed(move || browsed(open)().is_some_and(|b| b.picked.is_some()));
    dynamic(move || {
        if shows_one.get() {
            untracked(|| detail_pane(host, open)).into_element()
        } else {
            untracked(|| list_pane(host, open, true)).into_element()
        }
    })
    .into_element()
}

/// The pull request or issue picked, as it comes from GitHub, or what to pick while none is.
fn detail_pane(host: Host, open: Open) -> impl IntoElement {
    let picked = computed(move || browsed(open)().map(|b| (b.picked, b.kind)));
    let detail = computed(move || host.github().with(|g| g.detail.clone()));
    let loading = computed(move || host.github().with(|g| g.detail_loading));
    dynamic(move || {
        let Some((picked, kind)) = picked.get() else { return quiet("") };
        let Some(Picked { project, kind: picked_kind, number }) = picked else {
            let says = if kind == GitHubKind::Issue {
                "Pick an issue to see it here."
            } else {
                "Pick a pull request to see it here."
            };
            return quiet(says);
        };
        let mode = DetailMode::Browser(open);
        match detail.get() {
            Some(GitHubDetail::Pull(p)) => untracked(|| pull_detail_view(host, mode, project, *p)).into_element(),
            Some(GitHubDetail::Issue(i)) => untracked(|| issue_detail_view(host, mode, project, *i)).into_element(),
            None => untracked(|| awaited_item(host, &project, picked_kind, number, loading, true)).into_element(),
        }
    })
}

/// Asks GitHub again for the list shown, and the one picked from it.
fn refresh(host: Host, open: Open) {
    let Some(now) = untracked(browsed(open)) else { return };
    browse(host, open, now.clone());
    if let Some(Picked { project, kind, number }) = now.picked {
        fetch_detail(host, project, kind, number);
    }
}

/// From a pull request or an issue shown instead of the list back to the list; else the overlay
/// closes.
fn back(host: Host, open: Open) {
    match untracked(browsed(open)) {
        Some(Browse { picked: Some(_), .. }) if !panes() => pick(host, open, None),
        _ => close(host, open),
    }
}

#[cfg(test)]
mod tests;
