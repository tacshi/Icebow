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
    host::{GitHubAct, GitHubCache, Host},
    timeline,
    ui::{
        BarButton, GH_READING, GhCheckLogState, GhDetailTab, GitHubTone, Icon, PageBar, Pick, STRONG, Size, SwipeRule,
        Type, Variant, button, for_form, gh_badge, gh_check_log_row, gh_check_row, gh_comment_card,
        gh_comment_composer, gh_detail_foot, gh_detail_head, gh_detail_tabs, gh_file_diff_card, gh_item_row,
        gh_merge_summary, gh_meta_pill, gh_review_thread_card, gh_search_input, gh_section_toggle, gh_session_link,
        gh_state, gh_status, glides, label, note, offer_card, panes, pick as pick_one, pick_sm, reading_document,
        result_frame_with, result_sheet_stack, segmented, segmented_fill, segmented_words, sheet_page_body,
        small_icon_button, stacked, swipe_committed, swipe_spring, words_rise,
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
    let Some(Picked { project, kind, number }) = picked else {
        host.github().update(|g| {
            g.detail = None;
            g.detail_target = None;
            g.detail_loading = false;
            g.asked = None;
        });
        return;
    };
    let repo = untracked(|| host.projects())
        .into_iter()
        .find(|(p, _)| p.id == project)
        .and_then(|(p, _)| p.github_repo)
        .unwrap_or_default()
        .to_lowercase();
    host.github().update(|g| {
        let key = (repo.clone(), kind, number);
        let cached = g.details.get(&key).cloned().or_else(|| {
            if repo.is_empty() {
                g.details.iter().find(|((_, k, n), _)| *k == kind && *n == number).map(|(_, d)| d.clone())
            } else {
                None
            }
        });
        g.detail_target = Some(key);
        g.detail = cached;
        g.detail_loading = true;
        g.asked = None;
    });
    if !host.ask(Call::GitHubDetail { project, kind, number }) {
        host.github().update(|g| g.detail_loading = false);
    }
}

/// Opens the GitHub view on one pull request or issue, beside the list of its project.
fn open_item(host: Host, open: Open, project: ProjectId, kind: GitHubKind, number: u64) {
    browse(host, open, Browse::of(Some(project.clone()), kind));
    pick(host, open, Some(Picked { project, kind, number }));
}

pub(super) fn open_link(host: Host, open: Open, link: &GitHubLink) {
    let slug = parse_github_repo_slug(&link.url).unwrap_or_else(|| link.repo.clone());
    let projects: Vec<_> = untracked(|| host.projects()).into_iter().map(|(p, _)| p).collect();
    if let Some(project) = resolve_project(&projects, &slug) {
        open_item(host, open, project, link.kind, link.number);
    } else if !link.url.is_empty() {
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
    projects.iter().find(|p| p.github_repo.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(slug))).map(|p| p.id.clone())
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
                open_link(host, open, link);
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

fn gh_markdown(host: Host, text: String) -> View {
    let words = stored(SharedString::from(text));
    reading_document(move || words.get(), |_| {}, |_| {}, move |all, first| host.show_pictures(all, first, None))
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
        .child(linked_sessions_bar(host, open, &s.linked_sessions));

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
    let foot = gh_detail_foot(offers);

    let conversation_body = view()
        .w_full()
        .max_w(px(READING))
        .self_center()
        .px_5()
        .py_5()
        .gap_4()
        .child(view().flex_row().flex_wrap().items_center().gap_1p5().children(badges))
        .child(meta_block)
        .child(prose)
        .child(comments_section)
        .child(threads_section)
        .child(resolved_section)
        .child(comment_composer);

    let checks_body = if sorted_checks.is_empty() {
        view()
            .w_full()
            .max_w(px(READING))
            .self_center()
            .px_5()
            .py_6()
            .child(quiet("No checks reported for this pull request."))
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
        view()
            .w_full()
            .max_w(px(READING))
            .self_center()
            .px_5()
            .py_5()
            .gap_3()
            .child(summary)
            .child(view().gap_1().children(rows))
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
            Ok(None) => view()
                .w_full()
                .max_w(px(READING))
                .self_center()
                .px_5()
                .py_6()
                .child(quiet("Loading changed files\u{2026}"))
                .into_element(),
            Err(why) => view()
                .w_full()
                .max_w(px(READING))
                .self_center()
                .px_5()
                .py_5()
                .gap_3()
                .child(
                    label(move || SharedString::from(why.clone()), Type::Meta)
                        .text_pretty()
                        .text_color(|| theme().muted_foreground),
                )
                .child(button(Variant::Default, Size::Sm, "Retry").self_start().on_press(fetch_files))
                .into_element(),
            Ok(Some(files)) if files.is_empty() => view()
                .w_full()
                .max_w(px(READING))
                .self_center()
                .px_5()
                .py_6()
                .child(quiet("No changed files."))
                .into_element(),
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
                view()
                    .w_full()
                    .max_w(px(READING))
                    .self_center()
                    .px_5()
                    .py_5()
                    .gap_3()
                    .child(summary_bar)
                    .children(cards)
                    .into_element()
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
fn pull_offers(host: Host, open: Open, project: ProjectId, detail: &PullDetail) -> View {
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
                start_session(host, open, proj_rev.get(), link_for_review.get(), b_rev.get(), review_prompt.get());
            });
            let carry_btn = button(Variant::Default, Size::Sm, "Carry on / Fix").on_press(move || {
                start_session(host, open, proj_carry.get(), link_for_carry.get(), b_carry.get(), carry_prompt.get());
            });
            let conflict_btn = has_conflicts.then(|| {
                button(Variant::Primary, Size::Sm, "Resolve conflicts").on_press(move || {
                    start_session(
                        host,
                        open,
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
fn linked_sessions_bar(host: Host, open: Open, sessions: &[SessionId]) -> Option<View> {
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
            close(host, open);
            host.open(&sid);
        });
        row = row.child(link);
    }
    Some(row)
}

fn issue_detail_view(host: Host, open: Open, project: ProjectId, detail: IssueDetail) -> View {
    let s = detail.summary.clone();
    let mut badges = vec![gh_state(Icon::Issue, format_state(&s.state, false), issue_tone(&s.state))];
    badges.extend(s.labels.iter().cloned().map(gh_meta_pill));

    let linked_bar = linked_sessions_bar(host, open, &s.linked_sessions);

    let now_ms = host.now_ms();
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

    let comment_composer = comment_box(host, project.clone(), GitHubKind::Issue, s.number);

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

    let foot = gh_detail_foot(view().flex_row().flex_wrap().items_center().gap_2().child(work_btn).child(plan_btn));

    let title = format!("#{} {}", s.number, s.title).into();
    let head =
        gh_detail_head(Icon::Issue, issue_tone(&s.state), title, item_of(host, &project_of, &s.author), s.url.clone());
    let page = scroll().flex_1().min_h(px(0.0)).keyboard_dismiss_mode(KeyboardDismissMode::Interactive).child(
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
            .child(comments_section)
            .child(comment_composer),
    );
    view().flex_1().min_h(px(0.0)).child(head).child(page).child(foot)
}

pub(super) fn offer_banner(host: Host, gh: Open, of: impl Fn() -> SessionSummary + Copy + 'static) -> impl IntoElement {
    let watch_offer = computed(move || {
        of().pr_watch.and_then(|w| {
            w.pending_offer
                .filter(|offer| !matches!(offer, PrOffer::ResolveConflicts { .. }))
                .map(|offer| (w.number, offer))
        })
    });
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
                PrOffer::ResolveConflicts { .. } | PrOffer::Unknown => return view().into_element(),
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
        match detail.get() {
            Some(GitHubDetail::Pull(p)) => untracked(|| pull_detail_view(host, open, project, *p)).into_element(),
            Some(GitHubDetail::Issue(i)) => untracked(|| issue_detail_view(host, open, project, *i)).into_element(),
            None => untracked(|| awaited_item(host, &project, picked_kind, number, loading)).into_element(),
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

/// A pull request or an issue on its way, or that could not be loaded. When the list already
/// carries a summary for it, shows its header right away above the loading line.
fn awaited_item(host: Host, project: &ProjectId, kind: GitHubKind, number: u64, loading: Memo<bool>) -> View {
    let head = host.github().with_untracked(|g| {
        let list = g.list.as_ref()?;
        match kind {
            GitHubKind::Issue => {
                let s = list
                    .issues
                    .iter()
                    .find(|i| i.number == number && i.project.as_ref().is_none_or(|p| p == project))?;
                let title = format!("#{} {}", s.number, s.title).into();
                Some(gh_detail_head(
                    Icon::Issue,
                    issue_tone(&s.state),
                    title,
                    item_of(host, project, &s.author),
                    s.url.clone(),
                ))
            }
            _ => {
                let s = list
                    .pulls
                    .iter()
                    .find(|p| p.number == number && p.project.as_ref().is_none_or(|id| id == project))?;
                let (glyph, tone) = pr_glyph_tone(&s.state, s.draft);
                let title = format!("#{} {}", s.number, s.title).into();
                Some(gh_detail_head(glyph, tone, title, item_of(host, project, &s.author), s.url.clone()))
            }
        }
    });
    match head {
        Some(head) => view().flex_1().min_h(px(0.0)).child(head).child(awaited(loading)),
        None => awaited(loading),
    }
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
                url: "https://github.com/ada/alton/issues/18".into(),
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
                url: "https://github.com/ada/alton/pull/42".into(),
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
        assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/pull/44").as_deref(), Some("ada/Alton"));
        assert_eq!(
            parse_github_repo_slug("https://www.GitHub.com/ada/Alton/pull/44/#issuecomment-99").as_deref(),
            Some("ada/Alton")
        );
        assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/issues/18?w=1").as_deref(), Some("ada/Alton"));
        assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/pull/44/files"), None);
        assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/pull/0"), None);
        assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/issues/new"), None);
        assert_eq!(parse_github_repo_slug("https://example.com/ada/Alton/pull/44"), None);
    }

    #[test]
    fn resolves_project_for_github_url_and_ignores_foreign_repos() {
        let project = |id: &str, slug: &str| Project {
            id: ProjectId(id.into()),
            name: "checkout".into(),
            path: format!("/tmp/{id}"),
            repository: true,
            branch: None,
            github: true,
            github_repo: Some(slug.into()),
            added_ms: 0,
        };
        let projects = [project("p1", "ada/alton"), project("p2", "studio/alton")];
        assert_eq!(resolve_project(&projects, "Studio/Alton"), Some(ProjectId("p2".into())));
        assert_eq!(resolve_project(&projects, "other/alton"), None);
    }

    #[test]
    fn display_body_preserves_long_markdown_and_checks_badge_prioritizes_failures() {
        let long = "x".repeat(4000);
        assert_eq!(display_body(&long).len(), 4000);
        assert_eq!(display_body("   "), "(No description provided.)");

        let pass = CheckItem { name: "build".into(), conclusion: "success".into(), ..CheckItem::default() };
        let run = CheckItem { name: "lint".into(), status: "in_progress".into(), ..CheckItem::default() };
        let fail = CheckItem { name: "test".into(), conclusion: "failure".into(), ..CheckItem::default() };

        assert_eq!(checks_tab_badge(&[]), None);
        assert_eq!(checks_tab_badge(std::slice::from_ref(&pass)), Some(("1".into(), GitHubTone::Success)));
        assert_eq!(checks_tab_badge(&[pass.clone(), run.clone()]), Some(("1 running".into(), GitHubTone::Warning)));
        assert_eq!(
            checks_tab_badge(&[pass.clone(), run.clone(), fail.clone()]),
            Some(("1 failed".into(), GitHubTone::Danger))
        );
        assert!(check_sort_rank(&fail) < check_sort_rank(&run));
        assert!(check_sort_rank(&run) < check_sort_rank(&pass));
    }
}
