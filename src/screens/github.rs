//! Project GitHub browser and in-app Pull Request / Issue detail view with built-in Action Intents
//! (*Work on issue*, *Brainstorm / Plan*, *Review PR*, *Carry on / Fix*, *Resolve conflicts*,
//! `expectedHeadSha`-verified *Merge PR*, and, once merged, *Delete branch* and *Revert*).

use gannet_proto::{
    Base, BranchLeft, Branching, Call, CheckItem, CheckRollup, GitHubDetail, GitHubKind, GitHubLink, IssueDetail,
    IssueSummary, MergeMethod, Mergeability, PrOffer, Project, ProjectId, PullDetail, PullSummary, ReviewDecision,
    Saying, SessionId, SessionSummary,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    host::{GitHubAct, GitHubCache, Host},
    timeline,
    ui::{
        BarButton, Corner, GH_READING, GitHubTone, Icon, Pick, STRONG, Size, Type, Variant, button, corner, for_form,
        gh_badge, gh_check_row, gh_detail_head, gh_item_row, gh_merge_button, gh_meta_pill, gh_search_input, gh_state,
        gh_status, gh_thread_row, label, note, offer_card, panes, pick as pick_one, reading, result_frame_with,
        segmented, segmented_words, small_icon_button,
    },
};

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

pub(super) type Open = Signal<Option<GitHubPage>>;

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
    host.github().set(GitHubCache::default());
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
    host.github().update(|g| {
        if fresh {
            g.list = None;
        }
        g.list_loading = true;
    });
    let call = Call::GitHubList {
        project: next.project.clone(),
        kind: next.kind,
        state: next.state.clone(),
        query: next.query.clone(),
    };
    open.set(Some(GitHubPage::Browse(next)));
    if !host.ask(call) {
        host.github().update(|g| g.list_loading = false);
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
    let Some(Picked { project, kind, number }) = picked else { return };
    host.github().update(|g| {
        g.detail = None;
        g.detail_loading = true;
        g.asked = None;
    });
    if !host.ask(Call::GitHubDetail { project, kind, number }) {
        host.github().update(|g| g.detail_loading = false);
    }
}

/// Opens the GitHub view on one pull request or issue, beside the list of its project.
fn open_item(host: Host, open: Open, project: ProjectId, kind: GitHubKind, number: u64) {
    host.github().set(GitHubCache::default());
    browse(host, open, Browse::of(Some(project.clone()), kind));
    pick(host, open, Some(Picked { project, kind, number }));
}

pub(super) fn open_link(host: Host, open: Open, session: &SessionSummary, link: &GitHubLink) {
    let projects: Vec<Project> = untracked(|| host.projects()).into_iter().map(|(p, _)| p).collect();
    let matched = session
        .projects
        .iter()
        .find_map(|name| projects.iter().find(|p| p.name == *name && p.github))
        .or_else(|| projects.iter().find(|p| p.github));
    if let Some(project) = matched {
        open_item(host, open, project.id.clone(), link.kind, link.number);
    } else if !link.url.is_empty() {
        drop(open_url(link.url.clone()));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedGitHubUrl {
    owner: String,
    repo: String,
    kind: GitHubKind,
    number: u64,
}

fn parse_github_url(url: &str) -> Option<ParsedGitHubUrl> {
    let trimmed = url.trim();
    let rest = if let Some(prefix) = trimmed.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")) {
        &trimmed[prefix.len()..]
    } else if let Some(prefix) = trimmed.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")) {
        &trimmed[prefix.len()..]
    } else {
        return None;
    };
    let (host, path_and_more) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let path = path_and_more.split(['#', '?']).next().unwrap_or("").trim_end_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next().filter(|s| !s.is_empty())?;
    let repo = parts.next().filter(|s| !s.is_empty())?;
    let kind = match parts.next()? {
        "pull" => GitHubKind::PullRequest,
        "issues" => GitHubKind::Issue,
        _ => return None,
    };
    let number = parts.next()?.parse::<u64>().ok().filter(|&n| n > 0)?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedGitHubUrl { owner: owner.to_owned(), repo: repo.to_owned(), kind, number })
}

fn session_github_project(projects: &[Project], session: &SessionSummary, repo: &str) -> Option<ProjectId> {
    session
        .projects
        .iter()
        .find_map(|name| projects.iter().find(|p| p.github && p.name == *name && p.name.eq_ignore_ascii_case(repo)))
        .or_else(|| session.projects.iter().find_map(|name| projects.iter().find(|p| p.github && p.name == *name)))
        .map(|p| p.id.clone())
}

fn resolve_project(
    projects: &[Project],
    open_session: Option<&SessionSummary>,
    sessions: &[SessionSummary],
    parsed: &ParsedGitHubUrl,
    url: &str,
) -> Option<ProjectId> {
    let slug = format!("{}/{}", parsed.owner, parsed.repo);
    let link_matches = |link: &GitHubLink| {
        (!link.repo.is_empty() && link.repo.eq_ignore_ascii_case(&slug))
            || (link.kind == parsed.kind && link.number == parsed.number && link.url.eq_ignore_ascii_case(url))
    };

    if let Some(session) = open_session {
        if session.links.iter().any(link_matches)
            && let Some(project) = session_github_project(projects, session, &parsed.repo)
        {
            return Some(project);
        }
        if let Some(project) = session.projects.iter().find_map(|name| {
            projects.iter().find(|p| p.github && p.name == *name && p.name.eq_ignore_ascii_case(&parsed.repo))
        }) {
            return Some(project.id.clone());
        }
    }

    if let Some(project) = sessions.iter().find_map(|session| {
        session.links.iter().any(link_matches).then(|| session_github_project(projects, session, &parsed.repo))?
    }) {
        return Some(project);
    }

    projects.iter().find(|p| p.github && p.name.eq_ignore_ascii_case(&parsed.repo)).map(|p| p.id.clone())
}

/// Opens a GitHub pull request or issue URL in the built-in GitHub detail view when its repository
/// matches a GitHub project on `host`. Returns `false` so callers can fall back to the browser.
pub(super) fn open_url_in_app(host: Host, open: Open, url: &str) -> bool {
    let Some(parsed) = parse_github_url(url) else {
        return false;
    };
    let (projects, open_session, sessions) = untracked(|| {
        let projects: Vec<Project> = host.projects().into_iter().map(|(p, _)| p).collect();
        (projects, host.open_session(), host.sessions())
    });
    let Some(project) = resolve_project(&projects, open_session.as_ref(), &sessions, &parsed, url) else {
        return false;
    };
    open_item(host, open, project, parsed.kind, parsed.number);
    true
}

pub(super) fn close(host: Host, open: Open) {
    open.set(None);
    host.github().update(|g| {
        g.list_loading = false;
        g.detail_loading = false;
        g.asked = None;
    });
}

fn start_session(host: Host, open: Open, project: ProjectId, link: GitHubLink, branching: Branching, prompt: String) {
    let (agent, preferred) = untracked(|| (host.next_agent(), host.preferred()));
    close(host, open);
    let worktree = branching != Branching::Here;
    let saying = Saying {
        text: prompt,
        projects: vec![project],
        chosen: preferred,
        agent,
        worktree,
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
    let _ = host.ask(Call::GitHubDismissOffer { session: session.clone() });
}

/// Acts on what PR Watch offers: work it hands to the session's agent leaves the offer behind,
/// while the pull request or its checks opened to look at keep it until it is done.
pub(super) fn act_on_offer(host: Host, open: Open, session: &SessionSummary, offer: &PrOffer) {
    let send_text = |text: String| {
        let saying = Saying { text, session: Some(session.id.clone()), ..Saying::default() };
        if host.ask(Call::Send(saying)) {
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
            if !url.is_empty() {
                drop(open_url(url.clone()));
            }
        }
        PrOffer::ReadyToMerge { pr, .. } => {
            if let Some(link) = session.links.iter().find(|l| l.kind == GitHubKind::PullRequest && l.number == *pr) {
                open_link(host, open, session, link);
            } else if let Some(url) = session.pr_watch.as_ref().map(|w| &w.url).filter(|u| !u.is_empty()) {
                drop(open_url(url.clone()));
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
         the PR's intent and newer trunk changes, run the relevant build/tests, and push.",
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
        .child((!heads_in_bar()).then(|| heads(host, open)))
        .child(
            view().flex_row().items_center().gap_2().child(search).child(view().flex_shrink_0().child(state_toggle)),
        );

    let listed = computed(move || host.github().with(|g| (g.list.clone(), g.list_loading)));
    let items = dynamic(move || {
        let (list, loading) = listed.get();
        let kind = kind.get();
        let all = all.get();
        if loading && list.is_none() {
            return quiet("Loading from GitHub\u{2026}");
        }
        let Some(list) = list else {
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

/// Whether the project and kind listed sit in the full-width top bar: whenever there is room for
/// the list beside the one picked (desktop or tablet); on a phone or narrow window they sit above
/// the list so they go away when an item opens in its place.
fn heads_in_bar() -> bool {
    panes()
}

/// Which project is listed and whether pull requests or issues.
fn heads(host: Host, open: Open) -> View {
    let kind = computed(move || browsed(open)().map_or(GitHubKind::PullRequest, |b| b.kind));
    let tabs = segmented(
        "GitHub kind",
        vec![("pr", Icon::PullRequest, "Pull requests"), ("issue", Icon::Issue, "Issues")],
        move || if kind.get() == GitHubKind::Issue { "issue" } else { "pr" },
        move |picked| {
            let next = if picked == "issue" { GitHubKind::Issue } else { GitHubKind::PullRequest };
            browse_with(host, open, |b| b.kind = next);
        },
    );
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .min_w(px(0.0))
        .child(view().min_w(px(0.0)).flex_shrink(1.0).child(project_pick(host, open)))
        .child(view().flex_shrink_0().child(tabs))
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
    when(move || many.get(), move || pick_one(|| "Project".into(), move || projects.get(), chosen, choose))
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

fn pull_detail_view(host: Host, open: Open, project: ProjectId, detail: PullDetail) -> View {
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

    let branch_line = SharedString::from(format!(
        "{} \u{2192} {} \u{b7} +{} -{} ({} files)",
        s.head_branch, s.base_branch, detail.additions, detail.deletions, detail.changed_files
    ));
    let linked_buttons: Vec<AnyElement> = s
        .linked_sessions
        .iter()
        .cloned()
        .map(|sid| {
            let label_text = format!("Open {}", sid.0);
            button(Variant::Default, Size::Sm, label_text)
                .on_press(move || {
                    close(host, open);
                    host.toggle(&sid);
                })
                .into_element()
        })
        .collect();
    let linked_bar = (!linked_buttons.is_empty()).then(|| {
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(label("Sessions:", Type::Meta).text_color(|| theme().muted_foreground))
            .children(linked_buttons)
    });

    let body_text = stored(trimmed_body(&detail.body));
    let prose = reading(move || SharedString::from(body_text.get()), |_| {}, |_| {});

    let checks_section = (!detail.checks.is_empty()).then(|| {
        let rows: Vec<AnyElement> = detail
            .checks
            .iter()
            .map(|c| {
                let (tone, state) = check_tone(c);
                gh_check_row(c.name.clone(), state, tone, c.url.clone()).into_element()
            })
            .collect();
        view()
            .gap_1p5()
            .child(label("Checks", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
            .children(rows)
    });

    let unresolved: Vec<_> = detail.threads.iter().filter(|t| !t.resolved).collect();
    let threads_section = (!unresolved.is_empty()).then(|| {
        let heading = SharedString::from(format!("Unresolved review comments ({})", unresolved.len()));
        let rows: Vec<View> = unresolved
            .into_iter()
            .map(|t| gh_thread_row(t.path.clone(), t.line, t.author.clone(), t.body.clone()))
            .collect();
        view()
            .gap_1p5()
            .child(
                label(move || heading.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground),
            )
            .children(rows)
    });

    let head = {
        let (glyph, tone) = pr_glyph_tone(&s.state, s.draft);
        let title = format!("#{} {}", s.number, s.title).into();
        gh_detail_head(glyph, tone, title, item_of(host, &project, &s.author), s.url.clone())
    };
    let offers = if s.state.eq_ignore_ascii_case("merged") {
        merged_offers(host, project, &detail)
    } else {
        pull_offers(host, open, project, &detail)
    };
    let foot = view()
        .border_t_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .child(view().w_full().max_w(px(READING)).self_center().px_5().py_3().child(offers));

    let page = scroll().flex_1().min_h(px(0.0)).child(
        view()
            .w_full()
            .max_w(px(READING))
            .self_center()
            .px_5()
            .py_5()
            .gap_4()
            .child(view().flex_row().flex_wrap().items_center().gap_1p5().children(badges))
            .child(label(move || branch_line.clone(), Type::Meta).text_color(|| theme().muted_foreground))
            .child(linked_bar)
            .child(prose)
            .child(checks_section)
            .child(threads_section),
    );
    view().flex_1().min_h(px(0.0)).child(head).child(page).child(foot)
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
/// it is open, the sessions to start on it, and merging it, confirmed with the way to merge.
fn pull_offers(host: Host, open: Open, project: ProjectId, detail: &PullDetail) -> View {
    let s = &detail.summary;
    let merging = signal(false);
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
            let short = merge_sha.with(|sha| sha.get(..7).unwrap_or(sha).to_owned());
            let info = SharedString::from(format!(
                "Merging PR #{merge_num} into {} at commit {short}. Refuses if a newer commit lands first.",
                merge_base.get()
            ));
            let ways: Vec<(&'static str, Icon, &'static str)> = allowed_methods
                .get()
                .into_iter()
                .map(|m| match m {
                    MergeMethod::Squash => ("squash", Icon::Merged, "Squash"),
                    MergeMethod::Merge => ("merge", Icon::Branch, "Merge"),
                    MergeMethod::Rebase => ("rebase", Icon::Refresh, "Rebase"),
                })
                .collect();
            let methods = segmented(
                "Merge method",
                ways,
                move || match chosen_method.get() {
                    MergeMethod::Squash => "squash",
                    MergeMethod::Merge => "merge",
                    MergeMethod::Rebase => "rebase",
                },
                move |picked| {
                    chosen_method.set(match picked {
                        "merge" => MergeMethod::Merge,
                        "rebase" => MergeMethod::Rebase,
                        _ => MergeMethod::Squash,
                    });
                },
            );
            let says = move || if asked() == Some(GitHubAct::Merge) { "Merging\u{2026}" } else { "Confirm merge" };
            let confirm = gh_merge_button(says).disabled(move || asked().is_some()).on_press(move || {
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
            view()
                .p_3()
                .gap_2p5()
                .rounded(|| corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .child(label(move || info.clone(), Type::Meta).text_pretty().text_color(|| theme().muted_foreground))
                .child(methods)
                .child(view().flex_row().gap_2().child(confirm).child(cancel))
        },
    );

    let is_open = s.state.eq_ignore_ascii_case("open");
    let link_for_review = pr_link(s);
    let link_for_carry = pr_link(s);
    let link_for_conflict = pr_link(s);
    let branching_pr = Branching::PullRequest { number: s.number, branch: s.head_branch.clone(), fork: s.fork };
    let review_prompt = pr_review_prompt(detail);
    let carry_prompt = pr_carry_on_prompt(detail);
    let conflict_prompt = pr_conflict_prompt(detail);

    let proj_rev = project.clone();
    let proj_carry = project.clone();
    let proj_conf = project;
    let b_rev = branching_pr.clone();
    let b_carry = branching_pr.clone();
    let b_conf = branching_pr;

    let can_merge = is_open && s.mergeable != Mergeability::Conflicting && !s.head_sha.is_empty();
    let has_conflicts = is_open && s.mergeable == Mergeability::Conflicting;
    let review_variant = if can_merge || has_conflicts { Variant::Default } else { Variant::Primary };

    let review_btn = button(review_variant, Size::Sm, "Review PR").on_press(move || {
        start_session(host, open, proj_rev.clone(), link_for_review.clone(), b_rev.clone(), review_prompt.clone());
    });
    let carry_btn = button(Variant::Default, Size::Sm, "Carry on / Fix").on_press(move || {
        start_session(host, open, proj_carry.clone(), link_for_carry.clone(), b_carry.clone(), carry_prompt.clone());
    });
    let conflict_btn = has_conflicts.then(|| {
        button(Variant::Primary, Size::Sm, "Resolve conflicts").on_press(move || {
            start_session(
                host,
                open,
                proj_conf.clone(),
                link_for_conflict.clone(),
                b_conf.clone(),
                conflict_prompt.clone(),
            );
        })
    });
    let merge_btn = can_merge.then(|| {
        button(Variant::Primary, Size::Sm, "Merge PR").on_press(move || merging.update(|open| *open = !*open))
    });

    let actions = view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .style_when(move || merging.get(), |s| s.hidden())
        .child(merge_btn)
        .child(conflict_btn)
        .child(carry_btn)
        .child(review_btn);
    view().gap_2p5().child(is_open.then(|| conflicts(s))).child(merge_confirm).child(actions)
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

fn issue_detail_view(host: Host, open: Open, project: ProjectId, detail: IssueDetail) -> View {
    let s = detail.summary.clone();
    let mut badges = vec![gh_state(Icon::Issue, format_state(&s.state, false), issue_tone(&s.state))];
    badges.extend(s.labels.iter().cloned().map(gh_meta_pill));

    let linked_buttons: Vec<AnyElement> = s
        .linked_sessions
        .iter()
        .cloned()
        .map(|sid| {
            let text = format!("Open {}", sid.0);
            button(Variant::Default, Size::Sm, text)
                .on_press(move || {
                    close(host, open);
                    host.toggle(&sid);
                })
                .into_element()
        })
        .collect();
    let linked_bar = (!linked_buttons.is_empty()).then(|| {
        view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1p5()
            .child(label("Sessions:", Type::Meta).text_color(|| theme().muted_foreground))
            .children(linked_buttons)
    });

    let body_text = stored(trimmed_body(&detail.body));
    let prose = reading(move || SharedString::from(body_text.get()), |_| {}, |_| {});

    let comments_section = (!detail.comments.is_empty()).then(|| {
        let heading = SharedString::from(format!("Comments ({})", detail.comments.len()));
        let rows: Vec<View> = detail
            .comments
            .iter()
            .rev()
            .take(10)
            .map(|c| gh_thread_row(String::new(), None, c.author.clone(), c.body.clone()))
            .collect();
        view()
            .gap_1p5()
            .child(
                label(move || heading.clone(), Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground),
            )
            .children(rows)
    });

    let link_work = issue_link(&s);
    let link_plan = issue_link(&s);
    let work_prompt = issue_work_prompt(&detail);
    let plan_prompt = issue_brainstorm_prompt(&detail);
    let proj_work = project.clone();
    let project_of = project.clone();
    let proj_plan = project;

    let work_btn = button(Variant::Primary, Size::Sm, "Work on issue").on_press(move || {
        start_session(
            host,
            open,
            proj_work.clone(),
            link_work.clone(),
            Branching::New { from: Base::Trunk },
            work_prompt.clone(),
        );
    });
    let plan_btn = button(Variant::Default, Size::Sm, "Brainstorm / Plan").on_press(move || {
        start_session(host, open, proj_plan.clone(), link_plan.clone(), Branching::Here, plan_prompt.clone());
    });

    let foot = view().border_t_1().border_color(|| theme().border).bg(|| theme().background).child(
        view()
            .w_full()
            .max_w(px(READING))
            .self_center()
            .px_5()
            .py_3()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .child(work_btn)
            .child(plan_btn),
    );

    let title = format!("#{} {}", s.number, s.title).into();
    let head =
        gh_detail_head(Icon::Issue, issue_tone(&s.state), title, item_of(host, &project_of, &s.author), s.url.clone());
    let page = scroll().flex_1().min_h(px(0.0)).child(
        view()
            .w_full()
            .max_w(px(READING))
            .self_center()
            .px_5()
            .py_5()
            .gap_4()
            .child(view().flex_row().flex_wrap().gap_1p5().children(badges))
            .child(linked_bar)
            .child(prose)
            .child(comments_section),
    );
    view().flex_1().min_h(px(0.0)).child(head).child(page).child(foot)
}

pub(super) fn offer_banner(host: Host, gh: Open, of: impl Fn() -> SessionSummary + Copy + 'static) -> impl IntoElement {
    let watch_offer = computed(move || of().pr_watch.and_then(|w| w.pending_offer.map(|offer| (w.number, offer))));
    when(
        move || watch_offer.with(Option::is_some),
        move || {
            let Some((pr_num, offer)) = watch_offer.get_untracked() else { return view().into_element() };
            let (title, detail, what, primary_label) = match &offer {
                PrOffer::FixCi { failed, .. } => (
                    format!("CI failed on PR #{pr_num}"),
                    if failed.is_empty() { "Checks failed".to_owned() } else { failed.join(", ") },
                    "Ask the agent to inspect the failing logs, fix the issue, and push.".to_owned(),
                    "Fix CI",
                ),
                PrOffer::ResolveConflicts { base } => (
                    format!("PR #{pr_num} has merge conflicts"),
                    format!("Conflicting with {base}"),
                    "Ask the agent to merge the base branch, resolve conflicts, test, and push.".to_owned(),
                    "Resolve conflicts",
                ),
                PrOffer::AddressComments { count, preview } => (
                    if *count == 1 {
                        format!("New review comment on PR #{pr_num}")
                    } else {
                        format!("{count} new review comments on PR #{pr_num}")
                    },
                    if preview.is_empty() { format!("PR #{pr_num}") } else { preview.clone() },
                    "Ask the agent to review and address the new feedback.".to_owned(),
                    "Address comments",
                ),
                PrOffer::ChecksAwaitingApproval { checks, .. } => (
                    format!("Checks on PR #{pr_num} await approval"),
                    if checks.is_empty() { "GitHub Actions".to_owned() } else { checks.join(", ") },
                    "A maintainer needs to approve workflow runs on GitHub.".to_owned(),
                    "Open on GitHub",
                ),
                PrOffer::ReadyToMerge { pr, head_sha } => (
                    format!("PR #{pr} is ready to merge"),
                    format!("Approved \u{b7} checks passed \u{b7} {}", head_sha.get(..7).unwrap_or(head_sha)),
                    "Review and confirm merge with head-commit safety check.".to_owned(),
                    "Review & Merge",
                ),
                PrOffer::Unknown => return view().into_element(),
            };
            let act_offer = offer.clone();
            let act = button(Variant::Primary, Size::Sm, primary_label).on_press(move || {
                let session = untracked(of);
                act_on_offer(host, gh, &session, &act_offer);
            });
            offer_card(title, detail, what, act, move || {
                let session = untracked(of);
                dismiss_offer(host, &session.id);
            })
            .into_element()
        },
    )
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
            let middle = Some(dynamic(move || {
                (heads_in_bar() && !empty.get()).then(|| {
                    untracked(|| {
                        let bar = heads(host, open);
                        if is_desktop() {
                            bar
                        } else {
                            view().flex_shrink_0().px_3().py_2().border_b_1().border_color(|| theme().border).child(bar)
                        }
                    })
                })
            }));
            let tools = move || {
                (!empty.get()).then(|| {
                    small_icon_button(Icon::Refresh, || "Refresh GitHub".into()).on_press(move || refresh(host, open))
                })
            };
            let tools = dynamic(tools);
            let bar_tools = vec![
                BarButton::new(
                    "refresh-github",
                    Icon::Refresh,
                    "arrow.clockwise",
                    || "Refresh GitHub".into(),
                    move || refresh(host, open),
                )
                .shown_when(move || !empty.get()),
            ];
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
            result_frame_with(Icon::PullRequest, "GitHub", of, middle, move || back(host, open), tools, bar_tools, body)
        },
    )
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
        let Some(Picked { project, .. }) = picked else {
            let says = if kind == GitHubKind::Issue {
                "Pick an issue to see it here."
            } else {
                "Pick a pull request to see it here."
            };
            return quiet(says);
        };
        match detail.get() {
            Some(GitHubDetail::Pull(p)) => untracked(|| pull_detail_view(host, open, project, *p)).into_element(),
            Some(GitHubDetail::Issue(i)) => untracked(|| issue_detail_view(host, open, project, *i)).into_element(),
            None => untracked(|| awaited(loading)).into_element(),
        }
    })
}

/// Asks GitHub again for the list shown, and the one picked from it.
fn refresh(host: Host, open: Open) {
    let Some(now) = untracked(browsed(open)) else { return };
    browse(host, open, now.clone());
    if let Some(Picked { project, kind, number }) = now.picked {
        host.github().update(|g| g.detail_loading = true);
        if !host.ask(Call::GitHubDetail { project, kind, number }) {
            host.github().update(|g| g.detail_loading = false);
        }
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

fn no_repositories() -> View {
    view().flex_1().items_center().justify_center().px_6().child(
        label(
            "No GitHub repositories in this host\u{2019}s projects yet. Add a folder with a GitHub remote in Settings.",
            Type::Meta,
        )
        .text_pretty()
        .text_color(|| theme().muted_foreground),
    )
}

/// A pull request or an issue on its way, or that could not be loaded.
fn awaited(loading: Memo<bool>) -> View {
    let says = move || if loading.get() { "Loading details\u{2026}" } else { "Could not load details." };
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .child(label(says, Type::Meta).text_color(|| theme().muted_foreground))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_intent_prompts_carry_context_and_expected_head_sha_guard() {
        let issue = IssueDetail {
            summary: IssueSummary {
                number: 18,
                title: "Support dark theme".into(),
                url: "https://github.com/ada/gannet/issues/18".into(),
                ..IssueSummary::default()
            },
            body: "Add dark tokens.".into(),
            comments: Vec::new(),
        };
        let work = issue_work_prompt(&issue);
        assert!(work.contains("#18: Support dark theme") && work.contains("Add dark tokens."));
        let plan = issue_brainstorm_prompt(&issue);
        assert!(plan.contains("Do not edit files yet"));

        let pr = PullDetail {
            summary: PullSummary {
                number: 42,
                title: "Add GitHub browser".into(),
                url: "https://github.com/ada/gannet/pull/42".into(),
                head_branch: "gh-ui".into(),
                base_branch: "main".into(),
                head_sha: "abc123456789".into(),
                ..PullSummary::default()
            },
            body: "Implements PR browsing.".into(),
            ..PullDetail::default()
        };
        let review = pr_review_prompt(&pr);
        assert!(review.contains("request_github_approval") && review.contains("abc123456789"));
        let conflict = pr_conflict_prompt(&pr);
        assert!(conflict.contains("origin/main") && conflict.contains("do not rebase"));
    }

    #[test]
    fn parses_github_pr_and_issue_urls() {
        assert_eq!(
            parse_github_url("https://github.com/ada/Gannet/pull/44"),
            Some(ParsedGitHubUrl {
                owner: "ada".into(),
                repo: "Gannet".into(),
                kind: GitHubKind::PullRequest,
                number: 44,
            })
        );
        assert_eq!(
            parse_github_url("https://www.GitHub.com/ada/Gannet/pull/44/#issuecomment-99"),
            Some(ParsedGitHubUrl {
                owner: "ada".into(),
                repo: "Gannet".into(),
                kind: GitHubKind::PullRequest,
                number: 44,
            })
        );
        assert_eq!(
            parse_github_url("https://github.com/ada/Gannet/issues/18?w=1"),
            Some(ParsedGitHubUrl { owner: "ada".into(), repo: "Gannet".into(), kind: GitHubKind::Issue, number: 18 })
        );
        assert_eq!(parse_github_url("https://github.com/ada/Gannet/pull/44/files"), None);
        assert_eq!(parse_github_url("https://github.com/ada/Gannet/pull/0"), None);
        assert_eq!(parse_github_url("https://github.com/ada/Gannet/issues/new"), None);
        assert_eq!(parse_github_url("https://example.com/ada/Gannet/pull/44"), None);
    }

    #[test]
    fn resolves_project_for_github_url_and_ignores_foreign_repos() {
        let project = |id: &str, name: &str, github: bool| Project {
            id: ProjectId(id.to_owned()),
            name: name.to_owned(),
            path: format!("/tmp/{name}"),
            repository: github,
            branch: None,
            github,
            added_ms: 0,
        };
        let projects = vec![project("p1", "Gannet", true), project("p2", "my-checkout", true)];
        let linked = SessionSummary {
            id: SessionId("w1".into()),
            title: "Renamed checkout".into(),
            asked: None,
            projects: vec!["my-checkout".into()],
            state: gannet_proto::SessionState::Done,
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
            since_ms: 0,
            turns: 0,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: vec![GitHubLink {
                kind: GitHubKind::PullRequest,
                number: 7,
                title: "Renamed checkout".into(),
                url: "https://github.com/org/actual-repo/pull/7".into(),
                state: "open".into(),
                repo: "org/actual-repo".into(),
                head_sha: None,
                draft: false,
            }],
            pr_watch: None,
            paused: None,
        };

        let gannet_pr = parse_github_url("https://github.com/ada/gannet/pull/44").unwrap();
        assert_eq!(
            resolve_project(&projects, None, &[], &gannet_pr, "https://github.com/ada/gannet/pull/44"),
            Some(ProjectId("p1".to_owned()))
        );

        let renamed_pr = parse_github_url("https://github.com/org/actual-repo/pull/9").unwrap();
        assert_eq!(
            resolve_project(
                &projects,
                None,
                std::slice::from_ref(&linked),
                &renamed_pr,
                "https://github.com/org/actual-repo/pull/9",
            ),
            Some(ProjectId("p2".to_owned()))
        );

        let foreign_pr = parse_github_url("https://github.com/rust-lang/rust/pull/12345").unwrap();
        assert_eq!(
            resolve_project(
                &projects,
                Some(&linked),
                std::slice::from_ref(&linked),
                &foreign_pr,
                "https://github.com/rust-lang/rust/pull/12345",
            ),
            None
        );
    }
}
